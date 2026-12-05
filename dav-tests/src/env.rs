//! The test environment: one shared etebase server per test binary; a fresh etesync-dav
//! instance (own process, data dir and port) and a fresh etebase account per test.
//!
//! Per-test instances keep tests independent (as real deployments are: usually one user per
//! instance) and let tests restart the server or inspect its data directory.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use tokio::sync::Mutex;

use crate::config::{Config, Target, crate_dir};
use crate::dav::Dav;
use crate::etebase_ops::{
    COL_TYPE_CALENDAR, COL_TYPE_CONTACTS, COL_TYPE_TASKS, NewCollection, RemoteCollection, Session,
};
use crate::process::{free_port, log_tail, spawn_daemon, wait_for_http};

pub struct TestEnv {
    pub config: Config,
    pub work_dir: PathBuf,
    pub etebase_url: String,
    pub etebase_log: PathBuf,
    counter: AtomicU64,
    run_id: String,
}

static ENV: OnceLock<TestEnv> = OnceLock::new();

/// Get (starting on first use) the shared environment.
pub async fn env() -> &'static TestEnv {
    if let Some(env) = ENV.get() {
        return env;
    }
    tokio::task::spawn_blocking(|| {
        ENV.get_or_init(|| {
            TestEnv::start().unwrap_or_else(|e| panic!("starting test environment: {e:#}"))
        })
    })
    .await
    .expect("environment start panicked")
}

/// The implementation under test.
pub fn target() -> Target {
    match ENV.get() {
        Some(env) => env.config.target,
        None => Config::from_env().target,
    }
}

impl TestEnv {
    fn start() -> Result<Self> {
        let config = Config::from_env();
        let run_id = format!(
            "{}-{}-{}",
            config.target.name(),
            std::process::id(),
            chrono::Utc::now().format("%Y%m%d%H%M%S")
        );
        let work_dir = std::env::temp_dir().join("etesync-dav-tests").join(&run_id);
        std::fs::create_dir_all(&work_dir)?;
        eprintln!(
            "[dav-tests] target={} work dir: {}",
            config.target.name(),
            work_dir.display()
        );
        let (etebase_url, etebase_log) = start_etebase(&config, &work_dir)?;
        Ok(TestEnv {
            config,
            work_dir,
            etebase_url,
            etebase_log,
            counter: AtomicU64::new(0),
            run_id,
        })
    }

    fn next_id(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::SeqCst)
    }

    /// A unique, valid etebase username.
    pub fn unique_username(&self) -> String {
        let n = self.next_id();
        // The server's test endpoints require the `test_user` prefix; keep it for clarity.
        let tag: String = self
            .run_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        format!("test_user_{n}_{}", &tag[tag.len().saturating_sub(10)..])
    }

    /// Start a fresh etesync-dav instance (own data dir, own port) against the shared etebase
    /// server. Most tests get one implicitly via [`TestEnv::new_user`]; ask for one explicitly
    /// to put several users on the same instance.
    pub async fn instance(&'static self) -> Arc<DavInstance> {
        let id = self.next_id();
        let target = self.config.target;
        tokio::task::spawn_blocking(move || DavInstance::start(self, id, target))
            .await
            .expect("instance start panicked")
            .unwrap_or_else(|e| panic!("starting etesync-dav: {e:#}"))
    }

    /// Start an instance of a specific implementation (for upgrade tests). Panics if that
    /// implementation isn't available; check with [`TestEnv::has_target`] first.
    pub async fn instance_of(&'static self, target: Target) -> Arc<DavInstance> {
        let id = self.next_id();
        tokio::task::spawn_blocking(move || DavInstance::start(self, id, target))
            .await
            .expect("instance start panicked")
            .unwrap_or_else(|e| panic!("starting etesync-dav ({}): {e:#}", target.name()))
    }

    /// Whether an implementation is available to run.
    pub fn has_target(&self, target: Target) -> bool {
        match target {
            Target::Legacy => {
                self.config.legacy_python.exists() && self.config.legacy_script.exists()
            }
            Target::Rust => self.config.rust_bin.exists(),
        }
    }

    /// Build a user on a new instance of its own.
    pub async fn user(&'static self) -> UserBuilder {
        UserBuilder::new(self.instance().await)
    }

    /// A user (on a new instance of its own) with the default collections `manage add` creates
    /// for a new account (My Calendar, My Tasks, My Contacts).
    pub async fn new_user(&'static self) -> TestUser {
        self.user().await.build().await
    }

    /// A second etebase server (same data) serving HTTPS with a self-signed certificate for
    /// `localhost`. Returns (url, path of the certificate PEM).
    pub async fn tls_etebase(&'static self) -> (String, PathBuf) {
        static TLS: OnceLock<(String, PathBuf)> = OnceLock::new();
        if let Some(v) = TLS.get() {
            return v.clone();
        }
        let env = self;
        tokio::task::spawn_blocking(move || {
            TLS.get_or_init(|| {
                start_tls_etebase(env)
                    .unwrap_or_else(|e| panic!("starting TLS etebase server: {e:#}"))
            })
            .clone()
        })
        .await
        .unwrap()
    }

    /// Sign up an etebase account without adding it to any etesync-dav instance.
    pub async fn etebase_user(&'static self) -> (String, String, Session) {
        let username = self.unique_username();
        let password = format!("pw-{}", uuid::Uuid::new_v4());
        let session =
            crate::etebase_ops::signup(&format!("{}/", self.etebase_url), &username, &password)
                .await
                .expect("signing up");
        (username, password, session)
    }
}

/// One running etesync-dav process with its own data directory.
pub struct DavInstance {
    pub env: &'static TestEnv,
    pub url: String,
    pub port: u16,
    pub data_dir: PathBuf,
    pub log: PathBuf,
    pid: std::sync::Mutex<Option<u32>>,
    /// `manage add` rewrites the htpasswd/creds files; serialise those invocations.
    manage_lock: Mutex<()>,
    /// Which implementation this instance runs (normally the configured target; upgrade tests
    /// switch an instance from legacy to rust).
    target: std::sync::Mutex<Target>,
    /// Extra environment for the server process (applied on (re)start and to `manage`).
    extra_env: std::sync::Mutex<Vec<(String, String)>>,
    /// Extra command line arguments for the server process.
    extra_args: std::sync::Mutex<Vec<String>>,
}

impl Drop for DavInstance {
    fn drop(&mut self) {
        if let Some(pid) = self.pid.lock().unwrap().take() {
            crate::process::kill(pid);
        }
    }
}

impl DavInstance {
    fn start(env: &'static TestEnv, id: u64, target: Target) -> Result<Arc<Self>> {
        let dir = env.work_dir.join(format!("dav-{id}"));
        let inst = Arc::new(DavInstance {
            env,
            url: String::new(),
            port: 0,
            data_dir: dir.join("data"),
            log: dir.join("dav.log"),
            pid: std::sync::Mutex::new(None),
            manage_lock: Mutex::new(()),
            target: std::sync::Mutex::new(target),
            extra_env: std::sync::Mutex::new(Vec::new()),
            extra_args: std::sync::Mutex::new(Vec::new()),
        });
        std::fs::create_dir_all(&dir)?;
        // Initialise the data dir (htpasswd etc.) before the server starts, so the legacy server
        // doesn't try to open a browser on "first run".
        let out = inst.manage_command(&["list"]).output()?;
        if !out.status.success() {
            bail!(
                "`manage list` failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let mut inst = Arc::into_inner(inst).expect("sole owner");
        let mut last_err = None;
        for _ in 0..3 {
            let port = free_port();
            inst.port = port;
            inst.url = format!("http://127.0.0.1:{port}");
            match inst.spawn_server() {
                Ok(()) => return Ok(Arc::new(inst)),
                Err(e) => last_err = Some(e),
            }
        }
        Err(last_err.unwrap())
    }

    fn spawn_server(&self) -> Result<()> {
        // DAV_TESTS_SERVER_DEBUG=1 runs the server with --debug (full tracebacks in dav.log).
        let serve_args: &[&str] = if std::env::var_os("DAV_TESTS_SERVER_DEBUG").is_some() {
            &["--debug"]
        } else {
            &[]
        };
        let mut args: Vec<String> = serve_args.iter().map(|s| s.to_string()).collect();
        args.extend(self.extra_args.lock().unwrap().iter().cloned());
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut cmd = self.dav_command(&arg_refs);
        cmd.env("ETESYNC_SERVER_HOSTS", format!("127.0.0.1:{}", self.port));
        for (k, v) in self.extra_env.lock().unwrap().iter() {
            cmd.env(k, v);
        }
        let log = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)?;
        cmd.stdout(log.try_clone()?).stderr(log);
        let pid = spawn_daemon(cmd)?;
        *self.pid.lock().unwrap() = Some(pid);
        crate::process::wait_for_port(self.port, Duration::from_secs(30)).with_context(|| {
            crate::process::kill(pid);
            format!(
                "etesync-dav did not start; log:\n{}",
                log_tail(&self.log, 40)
            )
        })
    }

    /// The server's process id (for resource measurements).
    pub fn pid(&self) -> Option<u32> {
        *self.pid.lock().unwrap()
    }

    /// The implementation this instance currently runs.
    pub fn target(&self) -> Target {
        *self.target.lock().unwrap()
    }

    /// Set (or with `None` remove) an environment variable for the server; takes effect on the
    /// next (re)start.
    pub fn set_env(&self, key: &str, value: Option<&str>) {
        let mut env = self.extra_env.lock().unwrap();
        env.retain(|(k, _)| k != key);
        if let Some(v) = value {
            env.push((key.to_owned(), v.to_owned()));
        }
    }

    /// Extra server command line arguments; take effect on the next (re)start.
    pub fn set_args(&self, args: &[&str]) {
        *self.extra_args.lock().unwrap() = args.iter().map(|s| s.to_string()).collect();
    }

    /// Stop this instance and start the other implementation on the same data directory and
    /// port: an upgrade (legacy → rust).
    pub async fn switch_to(self: &Arc<Self>, target: Target) {
        *self.target.lock().unwrap() = target;
        self.restart().await;
    }

    /// Stop and start the server again on the same port and data directory.
    pub async fn restart(self: &Arc<Self>) {
        let this = self.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(pid) = this.pid.lock().unwrap().take() {
                crate::process::kill(pid);
            }
            // Wait for the port to be released.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while std::net::TcpStream::connect(("127.0.0.1", this.port)).is_ok() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "old server still listening"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            this.spawn_server().expect("restarting etesync-dav");
        })
        .await
        .expect("restart panicked")
    }

    /// A command running the implementation under test with this instance's environment.
    pub fn dav_command(&self, args: &[&str]) -> Command {
        let config = &self.env.config;
        let target = *self.target.lock().unwrap();
        let mut cmd = match target {
            Target::Legacy => {
                let mut cmd = Command::new(&config.legacy_python);
                cmd.arg("-I")
                    .arg(crate_dir().join("harness/legacy_launcher.py"))
                    .arg(&config.legacy_script);
                cmd
            }
            Target::Rust => Command::new(&config.rust_bin),
        };
        cmd.args(args)
            .env("ETESYNC_URL", format!("{}/", self.env.etebase_url))
            .env("ETESYNC_DATA_DIR", &self.data_dir)
            .env("ETESYNC_LISTEN_ADDRESS", "127.0.0.1")
            // Pick up changes made directly on the etebase server immediately (legacy waits at
            // least 30s between syncs otherwise).
            .env("ETESYNC_TEST_SYNC_MINIMUM", "0")
            .env_remove("ETESYNC_DATABASE_FILE")
            .env_remove("ETEBASE_DATABASE_FILE")
            .env_remove("ETESYNC_SERVER_HOSTS");
        cmd
    }

    fn manage_command(&self, args: &[&str]) -> Command {
        let mut full = vec!["manage"];
        full.extend_from_slice(args);
        let mut cmd = self.dav_command(&full);
        for (k, v) in self.extra_env.lock().unwrap().iter() {
            cmd.env(k, v);
        }
        cmd
    }

    /// Run `etesync-dav manage <args>`; returns (success, stdout, stderr).
    pub async fn manage_raw(&self, args: &[&str]) -> (bool, String, String) {
        let _guard = self.manage_lock.lock().await;
        let out = tokio::process::Command::from(self.manage_command(args))
            .output()
            .await
            .expect("running manage");
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// Run `etesync-dav manage <args>`, returning stdout (error on failure).
    pub async fn manage(&self, args: &[&str]) -> Result<String> {
        let (ok, stdout, stderr) = self.manage_raw(args).await;
        if !ok {
            bail!("`manage {}` failed:\n{stdout}\n{stderr}", args.join(" "));
        }
        Ok(stdout)
    }

    /// An unauthenticated client (keeps the instance alive).
    pub fn anonymous(self: &Arc<Self>) -> Dav {
        Dav::new(&self.url, None).keeping_alive(self.clone())
    }

    pub fn log_tail(&self, n: usize) -> String {
        log_tail(&self.log, n)
    }

    /// Build a user on this instance.
    pub fn user(self: &Arc<Self>) -> UserBuilder {
        UserBuilder::new(self.clone())
    }

    pub async fn new_user(self: &Arc<Self>) -> TestUser {
        self.user().build().await
    }
}

fn start_etebase(config: &Config, work_dir: &Path) -> Result<(String, PathBuf)> {
    let data_dir = work_dir.join("etebase");
    for sub in ["static", "media"] {
        std::fs::create_dir_all(data_dir.join(sub))?;
    }
    let pythonpath =
        std::env::join_paths([config.server_dir.clone(), crate_dir().join("harness")])?;
    let base = |cmd: &mut Command| {
        cmd.env("ETEBASE_TEST_DATA_DIR", &data_dir)
            .env("DJANGO_SETTINGS_MODULE", "etebase_test_settings")
            .env("PYTHONPATH", &pythonpath)
            .current_dir(&data_dir);
    };
    if !config.server_dir.join("etebase_server").is_dir() {
        bail!(
            "etebase server checkout not found at {} (set ETEBASE_SERVER_DIR or run scripts/setup-test-env.sh)",
            config.server_dir.display()
        );
    }
    let mut migrate = Command::new(&config.server_python);
    migrate.args(["-m", "django", "migrate", "-v0"]);
    base(&mut migrate);
    let out = migrate
        .output()
        .context("running etebase server migrations")?;
    if !out.status.success() {
        bail!(
            "etebase migrate failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let port = free_port();
    let log_path = work_dir.join("etebase.log");
    let log = std::fs::File::create(&log_path)?;
    let mut cmd = Command::new(&config.server_python);
    cmd.args([
        "-m",
        "uvicorn",
        "etebase_server.asgi:application",
        "--host",
        "127.0.0.1",
        "--port",
    ])
    .arg(port.to_string())
    .stdout(log.try_clone()?)
    .stderr(log);
    base(&mut cmd);
    spawn_daemon(cmd)?;
    let url = format!("http://127.0.0.1:{port}");
    wait_for_http(
        &format!("{url}/api/v1/authentication/is_etebase/"),
        Some(200),
        Duration::from_secs(30),
    )
    .with_context(|| {
        format!(
            "etebase server did not start; log:\n{}",
            log_tail(&log_path, 40)
        )
    })?;
    Ok((url, log_path))
}

fn start_tls_etebase(env: &TestEnv) -> Result<(String, PathBuf)> {
    let dir = env.work_dir.join("etebase-tls");
    std::fs::create_dir_all(&dir)?;
    let key = rcgen::KeyPair::generate()?;
    let mut params = rcgen::CertificateParams::new(vec!["localhost".to_owned()])?;
    params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "localhost");
    let cert = params.self_signed(&key)?;
    let (cert_path, key_path) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert_path, cert.pem())?;
    std::fs::write(&key_path, key.serialize_pem())?;
    let config = &env.config;
    let data_dir = env.work_dir.join("etebase");
    let pythonpath =
        std::env::join_paths([config.server_dir.clone(), crate_dir().join("harness")])?;
    let port = free_port();
    let log = std::fs::File::create(dir.join("etebase-tls.log"))?;
    let mut cmd = Command::new(&config.server_python);
    cmd.args([
        "-m",
        "uvicorn",
        "etebase_server.asgi:application",
        "--host",
        "127.0.0.1",
        "--port",
    ])
    .arg(port.to_string())
    .arg("--ssl-keyfile")
    .arg(&key_path)
    .arg("--ssl-certfile")
    .arg(&cert_path)
    .env("ETEBASE_TEST_DATA_DIR", &data_dir)
    .env("DJANGO_SETTINGS_MODULE", "etebase_test_settings")
    .env("PYTHONPATH", &pythonpath)
    .current_dir(&data_dir)
    .stdout(log.try_clone()?)
    .stderr(log);
    spawn_daemon(cmd)?;
    // Wait until the port accepts connections.
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        if std::time::Instant::now() > deadline {
            bail!("TLS etebase server did not start");
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok((format!("https://localhost:{port}/"), cert_path))
}

pub struct UserBuilder {
    instance: Arc<DavInstance>,
    collections: Vec<NewCollection>,
    add_to_dav: bool,
    wait_for_sync: bool,
}

impl UserBuilder {
    fn new(instance: Arc<DavInstance>) -> Self {
        UserBuilder {
            instance,
            collections: Vec::new(),
            add_to_dav: true,
            wait_for_sync: true,
        }
    }
    /// Create this collection on the server before the user is added to etesync-dav. Giving any
    /// collection suppresses the defaults `manage add` creates for empty accounts.
    pub fn collection(mut self, spec: NewCollection) -> Self {
        self.collections.push(spec);
        self
    }
    /// Only sign up on the etebase server; don't add the user to etesync-dav.
    pub fn etebase_only(mut self) -> Self {
        self.add_to_dav = false;
        self
    }
    /// Don't wait for etesync-dav's initial sync before returning (see `TestUser::wait_synced`).
    pub fn no_wait(mut self) -> Self {
        self.wait_for_sync = false;
        self
    }
    pub async fn build(self) -> TestUser {
        self.try_build()
            .await
            .unwrap_or_else(|e| panic!("creating test user: {e:#}"))
    }
    async fn try_build(self) -> Result<TestUser> {
        let instance = self.instance;
        let env = instance.env;
        let username = env.unique_username();
        let password = format!("pw-{}", uuid::Uuid::new_v4());
        let session =
            crate::etebase_ops::signup(&format!("{}/", env.etebase_url), &username, &password)
                .await?;
        for spec in self.collections {
            session.create_collection(spec).await?;
        }
        let dav_password = if self.add_to_dav {
            let out = instance
                .manage(&["add", &username, "--password", &password])
                .await?;
            parse_password(&out)
                .with_context(|| format!("no password in `manage add` output:\n{out}"))?
        } else {
            String::new()
        };
        let collections = session.list_collections().await?;
        let dav = Dav::new(&instance.url, Some((&username, &dav_password)));
        let user = TestUser {
            env,
            instance,
            username,
            password,
            dav_password,
            session,
            dav,
            collections,
        };
        if self.add_to_dav && self.wait_for_sync {
            user.wait_synced().await;
        }
        Ok(user)
    }
}

/// Extract the password from `manage add`/`manage get` output ("Password: ...").
pub fn parse_password(out: &str) -> Option<String> {
    out.lines()
        .find_map(|l| l.strip_prefix("Password: "))
        .map(|s| s.trim().to_owned())
}

/// A test account: signed up on etebase and (normally) added to etesync-dav.
pub struct TestUser {
    pub env: &'static TestEnv,
    /// The etesync-dav instance this user was added to.
    pub instance: Arc<DavInstance>,
    pub username: String,
    /// The etebase account password.
    pub password: String,
    /// The generated DAV password.
    pub dav_password: String,
    /// Direct etebase access, acting as another device.
    pub session: Session,
    /// Authenticated DAV client.
    pub dav: Dav,
    /// Collections on the server at creation time.
    pub collections: Vec<RemoteCollection>,
}

impl TestUser {
    /// `/<username>/`
    pub fn home(&self) -> String {
        format!("/{}/", self.username)
    }
    /// `/<username>/<collection uid>/`
    pub fn col_path(&self, col_uid: &str) -> String {
        format!("/{}/{}/", self.username, col_uid)
    }
    /// `/<username>/<collection uid>/<name>`
    pub fn item_path(&self, col_uid: &str, name: &str) -> String {
        format!("/{}/{}/{}", self.username, col_uid, name)
    }

    fn first_of_type(&self, col_type: &str) -> &RemoteCollection {
        self.collections
            .iter()
            .find(|c| c.col_type == col_type && !c.deleted)
            .unwrap_or_else(|| panic!("user has no {col_type} collection"))
    }
    /// UID of the user's first calendar (VEVENT) collection.
    pub fn calendar(&self) -> String {
        self.first_of_type(COL_TYPE_CALENDAR).uid.clone()
    }
    /// UID of the user's first task (VTODO) collection.
    pub fn tasks(&self) -> String {
        self.first_of_type(COL_TYPE_TASKS).uid.clone()
    }
    /// UID of the user's first address book.
    pub fn contacts(&self) -> String {
        self.first_of_type(COL_TYPE_CONTACTS).uid.clone()
    }
    /// UID of the collection with this display name.
    #[track_caller]
    pub fn collection_named(&self, name: &str) -> String {
        self.collections
            .iter()
            .find(|c| c.name.as_deref() == Some(name))
            .unwrap_or_else(|| panic!("no collection named {name}"))
            .uid
            .clone()
    }
    /// A snapshot transcript with this user's identifiers redacted.
    pub fn snap(&self, name: &str) -> crate::snapshot::Snap {
        let mut red = crate::snapshot::Redactions::default();
        red.add(self.instance.url.clone(), "<dav-url>")
            .add(self.env.etebase_url.clone(), "<etebase-url>")
            .add(self.username.clone(), "<user>");
        for c in &self.collections {
            red.add(
                c.uid.clone(),
                format!("<col:{}>", c.name.as_deref().unwrap_or("?")),
            );
        }
        crate::snapshot::Snap::new(name, red)
    }

    /// Wait until etesync-dav lists every (non-deleted) collection the server has for this user.
    ///
    /// etesync-dav syncs in the background; the legacy implementation serves whatever it has
    /// after waiting at most 5s, so a brand-new user's first requests can race the initial sync.
    /// Tests about that race opt out with `UserBuilder::no_wait`.
    pub async fn wait_synced(&self) {
        let want: Vec<String> = self
            .collections
            .iter()
            .filter(|c| !c.deleted)
            .map(|c| self.col_path(&c.uid))
            .collect();
        crate::expect::eventually(
            "etesync-dav to list all collections",
            crate::expect::SYNC_TIMEOUT,
            || async {
                let resp = self
                    .dav
                    .propfind_props(&self.home(), "1", &[(crate::dav::NS_DAV, "resourcetype")])
                    .await;
                if resp.status != 207 {
                    return None;
                }
                let ms = crate::dav::Multistatus::parse(&resp.body).ok()?;
                want.iter().all(|p| ms.response(p).is_some()).then_some(())
            },
        )
        .await
    }

    /// Re-read the collection list from the server.
    pub async fn refresh_collections(&mut self) {
        self.collections = self
            .session
            .list_collections()
            .await
            .expect("listing collections");
    }
}
