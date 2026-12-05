//! Locations and settings, compatible with the Python implementation's environment variables and
//! default directories (appdirs), so existing installs are picked up as they are.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Default etebase server for new accounts.
pub const DEFAULT_ETEBASE_URL: &str = "https://api.etebase.com/partner/etesync/";

/// Paths of the files etesync-dav keeps.
#[derive(Clone, Debug)]
pub struct DataPaths {
    pub data_dir: PathBuf,
    /// `user:password` lines with the generated DAV passwords (same format as before).
    pub htpasswd: PathBuf,
    /// JSON with the stored etebase sessions (same format as before).
    pub creds: PathBuf,
    /// The Rust implementation's cache database.
    pub cache_db: PathBuf,
    /// The Python implementation's cache, imported on first start.
    pub legacy_cache_db: PathBuf,
    pub ssl_key: PathBuf,
    pub ssl_cert: PathBuf,
}

impl DataPaths {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        let data_dir = data_dir.into();
        let legacy_cache_db = std::env::var_os("ETEBASE_DATABASE_FILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| data_dir.join("etebase_data.db"));
        DataPaths {
            htpasswd: data_dir.join("htpaswd"),
            creds: data_dir.join("etesync_creds"),
            cache_db: data_dir.join("etesync_dav_cache.sqlite3"),
            legacy_cache_db,
            ssl_key: data_dir.join("etesync.key"),
            ssl_cert: data_dir.join("etesync.crt"),
            data_dir,
        }
    }

    /// From `ETESYNC_DATA_DIR`, else the platform default.
    pub fn from_env() -> Self {
        DataPaths::new(data_dir_from_env())
    }

    /// Create the data directory (owner-only), moving the pre-2020 config directory into place if
    /// that's where an old install keeps its data.
    pub fn ensure_dir(&self) -> std::io::Result<()> {
        if !self.data_dir.exists() {
            if let Some(legacy) = legacy_config_dir()
                && legacy.exists()
                && legacy != self.data_dir
            {
                if let Some(parent) = self.data_dir.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                if std::fs::rename(&legacy, &self.data_dir).is_ok() {
                    restrict_dir(&self.data_dir);
                    return Ok(());
                }
            }
            create_private_dir(&self.data_dir)?;
        }
        Ok(())
    }
}

/// `ETESYNC_DATA_DIR`, else the platform's user data directory (as Python's appdirs computes it):
/// `~/.local/share/etesync-dav` (`$XDG_DATA_HOME`), `~/Library/Application Support/etesync-dav`,
/// `%LOCALAPPDATA%\etesync\etesync-dav`.
pub fn data_dir_from_env() -> PathBuf {
    if let Some(d) = std::env::var_os("ETESYNC_DATA_DIR") {
        return PathBuf::from(d);
    }
    default_data_dir()
}

pub fn default_data_dir() -> PathBuf {
    let base = directories::BaseDirs::new();
    if cfg!(windows) {
        base.map(|b| b.data_local_dir().join("etesync").join("etesync-dav"))
            .unwrap_or_else(|| PathBuf::from("etesync-dav"))
    } else {
        base.map(|b| b.data_dir().join("etesync-dav"))
            .unwrap_or_else(|| PathBuf::from("etesync-dav"))
    }
}

/// The pre-0.15 location (appdirs `user_config_dir`), or `ETESYNC_CONFIG_DIR`.
fn legacy_config_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("ETESYNC_CONFIG_DIR") {
        return Some(PathBuf::from(d));
    }
    if cfg!(target_os = "linux") || cfg!(target_os = "freebsd") {
        directories::BaseDirs::new().map(|b| b.config_dir().join("etesync-dav"))
    } else {
        None
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(path)
    }
}

fn restrict_dir(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Make an existing private file owner-only (0600). Best effort.
pub fn restrict_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if path.exists() {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Write a private file atomically (temp file + rename), owner-only.
pub fn write_private(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp-write");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        std::io::Write::write_all(&mut f, contents)?;
        f.sync_all()?;
    }
    restrict_file(&tmp);
    std::fs::rename(&tmp, path)
}

/// Background sync timing.
#[derive(Clone, Copy, Debug)]
pub struct SyncTiming {
    /// Sync at least this often.
    pub interval: Duration,
    /// Don't sync on client requests more often than this.
    pub minimum: Duration,
    /// How long a request waits for a sync before serving cached data.
    pub request_wait: Duration,
    /// How long a request waits for an account's first collection list (right after it was
    /// added) before answering 503.
    pub initial_wait: Duration,
}

impl Default for SyncTiming {
    fn default() -> Self {
        SyncTiming {
            interval: Duration::from_secs(15 * 60),
            minimum: Duration::from_secs(30),
            request_wait: Duration::from_secs(5),
            initial_wait: Duration::from_secs(30),
        }
    }
}

impl SyncTiming {
    /// Defaults, with `ETESYNC_SYNC_MINIMUM` / `ETESYNC_TEST_SYNC_MINIMUM` (seconds) overriding the
    /// minimum.
    pub fn from_env() -> Self {
        let mut t = SyncTiming::default();
        for var in ["ETESYNC_SYNC_MINIMUM", "ETESYNC_TEST_SYNC_MINIMUM"] {
            if let Some(secs) = std::env::var(var).ok().and_then(|v| v.parse::<f64>().ok()) {
                t.minimum = Duration::from_secs_f64(secs.max(0.0));
            }
        }
        // For the test suite only.
        if let Some(secs) = std::env::var("ETESYNC_TEST_INITIAL_WAIT")
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
        {
            t.initial_wait = Duration::from_secs_f64(secs.max(0.0));
        }
        t
    }
}
