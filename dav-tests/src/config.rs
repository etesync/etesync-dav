//! Harness configuration, read from the environment.
//!
//! Every path has a default that matches what `scripts/setup-test-env.sh` creates under
//! `<repo>/.test-env/`, so after running the setup script `cargo test` just works.

use std::path::{Path, PathBuf};

/// Which etesync-dav implementation is under test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The Python implementation (etesync-dav v0.37.0, the last Python release, on Radicale),
    /// the regression baseline.
    Legacy,
    /// The Rust implementation.
    Rust,
}

impl Target {
    pub fn name(self) -> &'static str {
        match self {
            Target::Legacy => "legacy",
            Target::Rust => "rust",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub target: Target,
    /// Python interpreter with the etebase server's dependencies installed.
    pub server_python: PathBuf,
    /// Checkout of https://github.com/etesync/server (put first on PYTHONPATH).
    pub server_dir: PathBuf,
    /// Python interpreter with legacy etesync-dav installed.
    pub legacy_python: PathBuf,
    /// The legacy `etesync-dav` entry-point script.
    pub legacy_script: PathBuf,
    /// The Rust `etesync-dav` binary.
    pub rust_bin: PathBuf,
}

/// The `dav-tests` crate directory.
pub fn crate_dir() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn test_env_dir() -> PathBuf {
    crate_dir().join("..").join(".test-env")
}

fn path_var(name: &str, default: PathBuf) -> PathBuf {
    std::env::var_os(name).map(PathBuf::from).unwrap_or(default)
}

impl Config {
    pub fn from_env() -> Self {
        let target = match std::env::var("DAV_TARGET").as_deref() {
            Ok("rust") => Target::Rust,
            Ok("legacy") | Err(_) => Target::Legacy,
            Ok(other) => panic!("DAV_TARGET must be 'legacy' or 'rust', got {other:?}"),
        };
        let env_dir = test_env_dir();
        Config {
            target,
            server_python: path_var("ETEBASE_SERVER_PYTHON", env_dir.join("server/bin/python")),
            server_dir: path_var("ETEBASE_SERVER_DIR", env_dir.join("server-src")),
            legacy_python: path_var("LEGACY_DAV_PYTHON", env_dir.join("legacy/bin/python")),
            legacy_script: path_var("LEGACY_DAV_SCRIPT", env_dir.join("legacy/bin/etesync-dav")),
            rust_bin: path_var(
                "ETESYNC_DAV_BIN",
                crate_dir().join("..").join("target/debug/etesync-dav"),
            ),
        }
    }
}
