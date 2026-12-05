//! etesync-dav: a local CalDAV/CardDAV server for EteSync.

// On Windows, run in the background without a console window (as the PyInstaller build did); see
// `attach_parent_console` for output when started from a terminal.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod checks;
mod serve;
mod tls;

use std::io::{BufRead, IsTerminal};
use std::sync::Arc;

use anyhow::{Result, bail};
use clap::{Parser, Subcommand};
use etesync_dav_store::{Accounts, DataPaths};

#[derive(Parser, Debug)]
#[command(
    name = "etesync-dav",
    about = "A CalDAV and CardDAV adapter for EteSync",
    disable_version_flag = true
)]
struct Cli {
    /// Print debug information.
    #[arg(short = 'D', long = "debug", global = true)]
    debug: bool,
    /// Print the version and exit.
    #[arg(long = "version")]
    version: bool,
    #[command(subcommand)]
    command: Option<Cmd>,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Manage the EteSync accounts served by etesync-dav.
    Manage {
        #[arg(value_parser = ["add", "del", "get", "list"], help = "add a user, del(ete) a user, get the DAV credentials of a user, or list users")]
        command: String,
        /// The username used with EteSync.
        username: Option<String>,
        /// The EteSync account password (prompted for if not given).
        #[arg(long)]
        password: Option<String>,
        /// The etebase server URL (defaults to ETESYNC_URL or the official server).
        #[arg(long = "server-url")]
        server_url: Option<String>,
        /// Legacy EteSync (1.0) is no longer supported.
        #[arg(long, hide = true)]
        legacy: bool,
        #[arg(long = "login-password", hide = true)]
        login_password: Option<String>,
        #[arg(long = "encryption-password", hide = true)]
        encryption_password: Option<String>,
    },
    /// Generate (and on macOS/Windows trust) a certificate for serving over HTTPS.
    Certgen {
        /// Replace an existing certificate.
        #[arg(long)]
        force: bool,
    },
}

fn init_logging(debug: bool) {
    use tracing_subscriber::EnvFilter;
    let default = if debug {
        "debug,hyper=info,h2=info,reqwest=info,rustls=info"
    } else {
        "info"
    };
    let filter = EnvFilter::try_from_env("ETESYNC_LOG").unwrap_or_else(|_| EnvFilter::new(default));
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false);
    match std::env::var_os("ETESYNC_LOGFILE").filter(|f| !f.is_empty()) {
        Some(path) => match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            Ok(file) => builder.with_ansi(false).with_writer(Arc::new(file)).init(),
            Err(e) => {
                builder.init();
                tracing::error!("can't open ETESYNC_LOGFILE {}: {e}", path.to_string_lossy());
            }
        },
        None => builder.init(),
    }
}

fn print_credentials(user: &str, password: &str) {
    println!("User: {user}\nPassword: {password}");
}

fn prompt_password(prompt: &str) -> Result<String> {
    if std::io::stdin().is_terminal() {
        Ok(rpassword::prompt_password(prompt)?)
    } else {
        eprint!("{prompt}");
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line)?;
        Ok(line.trim_end_matches(['\r', '\n']).to_owned())
    }
}

#[allow(clippy::too_many_arguments)]
fn manage(
    command: &str,
    username: Option<String>,
    password: Option<String>,
    server_url: Option<String>,
    legacy: bool,
    login_password: Option<String>,
    encryption_password: Option<String>,
) -> Result<()> {
    if legacy || login_password.is_some() || encryption_password.is_some() {
        bail!(
            "Legacy EteSync (1.0) accounts are no longer supported. Please migrate your account to EteSync 2.0 (Etebase)."
        );
    }
    let accounts = Accounts::open(DataPaths::from_env())?;
    let need_user = || -> Result<String> {
        let u = username.clone().unwrap_or_default();
        Accounts::validate_username(&u)?;
        Ok(u)
    };
    match command {
        "add" => {
            let user = need_user()?;
            if accounts.exists(&user)? {
                bail!("User already exists. Delete first if you'd like to override settings.");
            }
            let password = match password {
                Some(p) => p,
                None => prompt_password("Please enter the EteSync account password: ")?,
            };
            println!("Logging in");
            let dav_password = accounts.add(&user, &password, server_url.as_deref())?;
            print_credentials(&user, &dav_password);
        }
        "del" => {
            let user = need_user()?;
            println!("Deleting user");
            accounts.delete(&user)?;
        }
        "get" => {
            let user = need_user()?;
            print_credentials(&user, &accounts.get(&user)?);
        }
        "list" => {
            for u in accounts.list()? {
                println!("{u}");
            }
        }
        other => bail!("unknown command {other:?}"),
    }
    Ok(())
}

/// A GUI-subsystem program has no console. When started from a terminal (e.g. `etesync-dav manage
/// add`), write to that terminal; when started by double-clicking, there's nothing to attach to and
/// it stays in the background (use `ETESYNC_LOGFILE` for a log).
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: plain Win32 call; failure (no parent console) is expected and harmless.
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    #[cfg(windows)]
    attach_parent_console();
    // Everything etesync-dav writes is private to the user.
    #[cfg(unix)]
    unsafe {
        libc::umask(0o077);
    }
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        // The Python version passed unknown options on to Radicale: say why they fail now.
        Err(e)
            if e.kind() == clap::error::ErrorKind::UnknownArgument
                && !std::env::args()
                    .nth(1)
                    .is_some_and(|a| a == "manage" || a == "certgen") =>
        {
            let _ = e.print();
            eprintln!(
                "\nNote: etesync-dav no longer runs on Radicale, so Radicale's command-line options \
                 (like --hosts or --config) aren't supported. Use the ETESYNC_* environment \
                 variables instead (see the README)."
            );
            std::process::exit(2);
        }
        Err(e) => e.exit(),
    };
    if cli.version {
        println!("EteSync DAV version: {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    init_logging(cli.debug);
    let result = match cli.command {
        Some(Cmd::Manage {
            command,
            username,
            password,
            server_url,
            legacy,
            login_password,
            encryption_password,
        }) => manage(
            &command,
            username,
            password,
            server_url,
            legacy,
            login_password,
            encryption_password,
        ),
        Some(Cmd::Certgen { force }) => certgen(force),
        None => serve::run(),
    };
    if let Err(e) = result {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

fn certgen(force: bool) -> Result<()> {
    let paths = DataPaths::from_env();
    paths.ensure_dir()?;
    tls::generate(&paths.ssl_key, &paths.ssl_cert, force)?;
    tls::trust(&paths.ssl_cert)
}
