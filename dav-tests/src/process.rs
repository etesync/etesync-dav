//! Spawning the long-lived server processes the suite talks to.
//!
//! Children are spawned from one dedicated, never-exiting thread with `PR_SET_PDEATHSIG`, so they
//! are killed when the test binary exits, however it exits (pass, fail, panic, Ctrl-C).
//! (PDEATHSIG fires when the *spawning thread* exits, hence the dedicated thread.)

use std::net::TcpListener;
use std::process::{Child, Command};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

type SpawnRequest = (Command, mpsc::Sender<Result<u32>>);

fn spawner() -> &'static Mutex<mpsc::Sender<SpawnRequest>> {
    static SPAWNER: OnceLock<Mutex<mpsc::Sender<SpawnRequest>>> = OnceLock::new();
    SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SpawnRequest>();
        std::thread::Builder::new()
            .name("dav-tests-spawner".into())
            .spawn(move || {
                let mut children: Vec<Child> = Vec::new();
                loop {
                    match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                        Ok((mut cmd, reply)) => {
                            set_pdeathsig(&mut cmd);
                            let res = cmd.spawn().map(|child| {
                                let pid = child.id();
                                children.push(child);
                                pid
                            });
                            let _ = reply.send(res.context("spawning child process"));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        // The sender lives in a static, so this never happens.
                        Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    }
                    // Reap children that were killed (per-test instances) so they don't linger.
                    children.retain_mut(|c| matches!(c.try_wait(), Ok(None)));
                }
            })
            .expect("spawning the spawner thread");
        Mutex::new(tx)
    })
}

#[cfg(target_os = "linux")]
fn set_pdeathsig(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(target_os = "linux"))]
fn set_pdeathsig(_cmd: &mut Command) {}

/// Spawn a process that lives until the test binary exits. Returns its pid.
pub fn spawn_daemon(cmd: Command) -> Result<u32> {
    let (tx, rx) = mpsc::channel();
    spawner()
        .lock()
        .unwrap()
        .send((cmd, tx))
        .expect("spawner thread alive");
    rx.recv().expect("spawner thread replied")
}

/// Kill a process started with [`spawn_daemon`] (it is reaped by the spawner thread).
pub fn kill(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGKILL);
    }
}

/// Find a free TCP port on 127.0.0.1.
///
/// Ports are handed out from a per-process counter (starting at a pid-derived offset) instead of
/// asking the OS for an ephemeral port: two servers started concurrently by this process can then
/// never be given the same port in the window between "probe" and "server binds". The range stays
/// below Linux's ephemeral ports (32768+), which outgoing connections take at random.
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    const BASE: u32 = 20_000;
    const SPAN: u32 = 12_000;
    static NEXT: OnceLock<AtomicU32> = OnceLock::new();
    let next = NEXT.get_or_init(|| AtomicU32::new((std::process::id() * 97) % SPAN));
    loop {
        let port = (BASE + next.fetch_add(1, Ordering::SeqCst) % SPAN) as u16;
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
}

/// Poll `url` until it returns any HTTP response (or `expect_status` if given).
pub fn wait_for_http(url: &str, expect_status: Option<u16>, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let client = reqwest::Client::new();
    loop {
        let res = rt.block_on(async { client.get(url).send().await });
        match res {
            Ok(resp) if expect_status.is_none_or(|s| resp.status().as_u16() == s) => return Ok(()),
            _ if Instant::now() > deadline => bail!("timed out waiting for {url}: {res:?}"),
            _ => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Wait until the etesync-dav whose log is `log` reports listening on `port`, looking only at
/// what it wrote after byte `from`. A connection test alone can't tell whether *this* server
/// bound the port.
pub fn wait_for_listening(
    log: &std::path::Path,
    from: u64,
    port: u16,
    timeout: Duration,
) -> Result<()> {
    // Radicale has logged the address both with and without brackets.
    let listening = [
        format!("Listening on '127.0.0.1:{port}'"),
        format!("Listening on '[127.0.0.1]:{port}'"),
    ];
    let deadline = Instant::now() + timeout;
    loop {
        let content = std::fs::read(log).unwrap_or_default();
        let new = String::from_utf8_lossy(content.get(from as usize..).unwrap_or_default());
        if listening.iter().any(|l| new.contains(l.as_str())) {
            return Ok(());
        }
        if new.contains("No servers started") || new.contains("Address already in use") {
            bail!("etesync-dav could not listen on port {port}");
        }
        if Instant::now() > deadline {
            bail!("timed out waiting for etesync-dav to listen on port {port}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Last `n` lines of a log file, for failure messages.
pub fn log_tail(path: &std::path::Path, n: usize) -> String {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = content.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}
