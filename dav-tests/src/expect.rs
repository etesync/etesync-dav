//! Marking known bugs.
//!
//! The suite is the specification. Where etesync-dav is known not to meet it, the test says so
//! explicitly with [`known_bug`] instead of being skipped, so:
//! * the suite stays green (the failure is expected), and
//! * if the bug gets fixed (or the test stops reproducing it) the test fails with "XPASS",
//!   forcing the marker to be removed. No silent drift in either direction.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use futures::FutureExt;

/// Run `body`, which is expected to FAIL (panic) because of a known bug.
pub async fn known_bug<F: Future<Output = ()>>(reason: &str, body: F) {
    match AssertUnwindSafe(body).catch_unwind().await {
        Err(_) => eprintln!("[dav-tests] XFAIL (known bug): {reason}"),
        Ok(()) => panic!(
            "XPASS: expected this test to fail because: {reason}\n\
             It passed. If the bug was fixed, remove the known_bug marker."
        ),
    }
}

/// For intermittent bugs (races on the shared SQLite cache and global state). A failure is
/// tolerated and logged. Use only with a concrete explanation of the race.
pub async fn known_flaky<F: Future<Output = ()>>(reason: &str, body: F) {
    if AssertUnwindSafe(body).catch_unwind().await.is_err() {
        eprintln!("[dav-tests] FLAKY (tolerated): {reason}");
    }
}

/// Poll `f` until it returns `Some`, or panic after `timeout`. For waiting on background sync.
pub async fn eventually<T, F, Fut>(what: &str, timeout: Duration, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Option<T>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f().await {
            return v;
        }
        if Instant::now() > deadline {
            panic!("timed out after {timeout:?} waiting for: {what}");
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Default time to wait for etesync-dav to push a change to (or pull one from) the server.
pub const SYNC_TIMEOUT: Duration = Duration::from_secs(20);
