//! Harness configuration, read from the environment.
//!
//! The defaults match the repository's uv environment (`uv sync` creates `<repo>/.venv`) and
//! what `scripts/setup-test-env.sh` creates under `<repo>/.test-env/`, so after those two
//! `cargo test` just works.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Config {
    /// Python interpreter with etesync-dav installed.
    pub dav_python: PathBuf,
    /// The `etesync-dav` entry-point script.
    pub dav_script: PathBuf,
    /// URL of an already running etebase server (e.g. the `etesync/test-server` Docker image).
    /// When unset, the harness starts one from `server_dir` with `server_python`.
    pub etebase_url: Option<String>,
    /// Python interpreter with the etebase server's dependencies installed.
    pub server_python: PathBuf,
    /// Checkout of https://github.com/etesync/server (put first on PYTHONPATH).
    pub server_dir: PathBuf,
}

/// The `dav-tests` crate directory.
pub fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn path_var(name: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or(default)
}

impl Config {
    pub fn from_env() -> Self {
        let repo = crate_dir().join("..");
        let env_dir = repo.join(".test-env");
        let venv_bin = repo
            .join(".venv")
            .join(if cfg!(windows) { "Scripts" } else { "bin" });
        Config {
            dav_python: path_var("ETESYNC_DAV_PYTHON", venv_bin.join("python")),
            dav_script: path_var("ETESYNC_DAV_SCRIPT", venv_bin.join("etesync-dav")),
            etebase_url: std::env::var("ETEBASE_TEST_URL")
                .ok()
                .filter(|s| !s.is_empty())
                .map(|s| s.trim_end_matches('/').to_owned()),
            server_python: path_var("ETEBASE_SERVER_PYTHON", env_dir.join("server/bin/python")),
            server_dir: path_var("ETEBASE_SERVER_DIR", env_dir.join("server-src")),
        }
    }
}
