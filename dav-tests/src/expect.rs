//! Marking known behaviour differences between implementations.
//!
//! The suite is the specification. Where an implementation is known not to meet it, the test
//! says so explicitly with [`known_bug`] instead of being skipped, so:
//! * the suite stays green on that implementation (the failure is expected), and
//! * if the bug gets fixed (or the test stops reproducing it) the test fails with "XPASS",
//!   forcing the marker to be removed. No silent drift in either direction.

use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::time::{Duration, Instant};

use futures::FutureExt;

use crate::config::Target;
use crate::env::target;

/// Run `body`, which is expected to FAIL (panic) on the listed targets and pass elsewhere.
pub async fn known_bug<F: Future<Output = ()>>(on: &[Target], reason: &str, body: F) {
    let t = target();
    if !on.contains(&t) {
        body.await;
        return;
    }
    match AssertUnwindSafe(body).catch_unwind().await {
        Err(_) => eprintln!("[dav-tests] XFAIL on {} (known bug): {reason}", t.name()),
        Ok(()) => panic!(
            "XPASS: expected this test to fail on {} because: {reason}\n\
             It passed. If the bug was fixed, remove the known_bug marker.",
            t.name()
        ),
    }
}

/// Shorthand for a bug present only in the legacy (Python) implementation.
pub async fn legacy_bug<F: Future<Output = ()>>(reason: &str, body: F) {
    known_bug(&[Target::Legacy], reason, body).await
}

/// For intermittent legacy bugs (races in the legacy implementation's shared SQLite cache and
/// global state). On legacy a failure is tolerated and logged; the test must still pass on every
/// other target. Use only with a concrete explanation of the race.
pub async fn legacy_flaky<F: Future<Output = ()>>(reason: &str, body: F) {
    if target() != Target::Legacy {
        body.await;
        return;
    }
    if AssertUnwindSafe(body).catch_unwind().await.is_err() {
        eprintln!("[dav-tests] FLAKY on legacy (tolerated): {reason}");
    }
}

/// Skip on a target where the test does not apply (e.g. a feature legacy never had and that is
/// not a bug, like a new CLI flag). Prefer `known_bug` whenever "fails" is the honest description.
pub fn skip_on(on: Target, reason: &str) -> bool {
    if target() == on {
        eprintln!("[dav-tests] SKIP on {}: {reason}", on.name());
        true
    } else {
        false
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
