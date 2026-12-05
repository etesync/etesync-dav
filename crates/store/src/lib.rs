//! etesync-dav's storage: accounts, the local cache, syncing with the etebase server, and the
//! [`etesync_dav_protocol::Store`] implementation the DAV layer uses.

pub mod accounts;
pub mod config;
pub mod db;
pub mod engine;
pub mod http;
pub mod migrate;
pub mod sync;
pub mod worker;

pub use accounts::Accounts;
pub use config::{DataPaths, SyncTiming};
pub use engine::EtebaseStore;
