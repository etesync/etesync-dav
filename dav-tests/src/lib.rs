//! Black-box CalDAV/CardDAV test suite for etesync-dav.
//!
//! See README.md for how to run it and how it is organised.

pub mod config;
pub mod dav;
pub mod env;
pub mod etebase_ops;
pub mod expect;
pub mod fixtures;
pub mod process;
pub mod proxy;
pub mod snapshot;

pub use config::Target;
pub use dav::{Dav, Multistatus, NS_CALDAV, NS_CARDDAV, NS_CS, NS_DAV, NS_ICAL, Resp};
pub use env::{DavInstance, TestEnv, TestUser, env, target};
pub use etebase_ops::NewCollection;
pub use expect::{SYNC_TIMEOUT, eventually, known_bug, legacy_bug, legacy_flaky, skip_on};
pub use snapshot::Snap;
