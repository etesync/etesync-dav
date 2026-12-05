//! Startup warnings for people upgrading from the Python version: data it served that is now
//! ignored must not be dropped silently.

use etesync_dav_store::Accounts;

/// Warn about accounts that can't be served: legacy EteSync 1.0 accounts left in
/// `etesync_creds` (they have no EteSync 2.0 session).
pub fn warn_about_ignored_accounts(accounts: &Accounts) {
    for user in accounts.list().unwrap_or_default() {
        if matches!(accounts.stored_session(&user), Ok(None)) {
            tracing::warn!(
                "the account {user} can't be served: it has no EteSync 2.0 session (legacy EteSync 1.0 accounts are no longer supported). Remove it (`etesync-dav manage del {user}`) and add it again."
            );
        }
    }
}
