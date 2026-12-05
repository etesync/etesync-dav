//! Accounts: the DAV password file (`htpaswd`) and the stored etebase sessions
//! (`etesync_creds`), in exactly the Python implementation's formats so data directories can be
//! shared both ways.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow, bail};
use etebase::{Account, FetchOptions, ItemMetadata};
use serde_json::{Map, Value, json};
use subtle::ConstantTimeEq;

use crate::config::{self, DEFAULT_ETEBASE_URL, DataPaths};
use crate::http::etebase_client;

/// Collection types exposed over DAV.
pub const COL_TYPES: [&str; 3] = ["etebase.vcard", "etebase.vevent", "etebase.vtodo"];

/// The etebase server for new accounts: `ETESYNC_URL`, else the official server.
pub fn default_server_url() -> String {
    std::env::var("ETESYNC_URL")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| DEFAULT_ETEBASE_URL.to_owned())
}

/// `htpaswd`: `user:password` lines (plain text: the web UI shows the password to its owner).
#[derive(Debug, Default)]
struct Htpasswd {
    entries: Vec<(String, String)>,
}

impl Htpasswd {
    fn load(path: &Path) -> Result<Self> {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Ok(Htpasswd::default());
        };
        let entries = text
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| {
                l.split_once(':')
                    .map(|(u, p)| (u.trim().to_owned(), p.trim().to_owned()))
            })
            .collect();
        Ok(Htpasswd { entries })
    }
    fn save(&self, path: &Path) -> Result<()> {
        let mut out = String::new();
        for (u, p) in &self.entries {
            out.push_str(&format!("{u}:{p}\n"));
        }
        config::write_private(path, out.as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
    fn get(&self, user: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(u, _)| u == user)
            .map(|(_, p)| p.as_str())
    }
    fn set(&mut self, user: &str, password: &str) {
        match self.entries.iter_mut().find(|(u, _)| u == user) {
            Some(e) => e.1 = password.to_owned(),
            None => self.entries.push((user.to_owned(), password.to_owned())),
        }
    }
    fn remove(&mut self, user: &str) {
        self.entries.retain(|(u, _)| u != user);
    }
}

/// `etesync_creds`: `{"users": {name: {"storedSession": …, "serverUrl": …}}}`. Unknown entries
/// (e.g. legacy EteSync v1 accounts) are preserved.
#[derive(Debug)]
struct Credentials {
    doc: Value,
}

impl Credentials {
    fn load(path: &Path) -> Result<Self> {
        let doc = match std::fs::read_to_string(path) {
            Ok(t) if !t.trim().is_empty() => {
                serde_json::from_str(&t).with_context(|| format!("parsing {}", path.display()))?
            }
            _ => json!({"users": {}}),
        };
        Ok(Credentials { doc })
    }
    fn save(&self, path: &Path) -> Result<()> {
        config::write_private(path, serde_json::to_string(&self.doc)?.as_bytes())
            .with_context(|| format!("writing {}", path.display()))
    }
    fn users_mut(&mut self) -> &mut Map<String, Value> {
        if !self.doc.get("users").is_some_and(Value::is_object) {
            self.doc["users"] = json!({});
        }
        self.doc["users"].as_object_mut().unwrap()
    }
    fn get(&self, user: &str) -> Option<&Value> {
        self.doc.get("users")?.get(user)
    }
}

/// A user's etebase session.
#[derive(Clone, Debug)]
pub struct StoredSession {
    pub session: String,
    pub server_url: String,
}

/// Account management (used by the CLI, the web UI and the DAV server).
pub struct Accounts {
    paths: DataPaths,
    /// Cached htpasswd, reloaded when the file changes (users added by `manage add` while the
    /// server runs are picked up immediately).
    htpasswd_cache: Mutex<(Option<SystemTime>, Htpasswd)>,
}

impl Accounts {
    pub fn open(paths: DataPaths) -> Result<Self> {
        paths
            .ensure_dir()
            .with_context(|| format!("creating {}", paths.data_dir.display()))?;
        if !paths.htpasswd.exists() {
            Htpasswd::default().save(&paths.htpasswd)?;
        }
        // Files written by older versions were created with the default umask.
        for f in [
            &paths.htpasswd,
            &paths.creds,
            &paths.cache_db,
            &paths.legacy_cache_db,
            &paths.ssl_key,
        ] {
            config::restrict_file(f);
        }
        Ok(Accounts {
            paths,
            htpasswd_cache: Mutex::new((None, Htpasswd::default())),
        })
    }

    pub fn paths(&self) -> &DataPaths {
        &self.paths
    }

    fn htpasswd(&self) -> Result<Htpasswd> {
        Htpasswd::load(&self.paths.htpasswd)
    }

    fn with_fresh_htpasswd<R>(&self, f: impl FnOnce(&Htpasswd) -> R) -> R {
        let mtime = std::fs::metadata(&self.paths.htpasswd)
            .and_then(|m| m.modified())
            .ok();
        let mut cache = self.htpasswd_cache.lock().unwrap();
        if (cache.0.is_none() || cache.0 != mtime)
            && let Ok(h) = Htpasswd::load(&self.paths.htpasswd)
        {
            *cache = (mtime, h);
        }
        f(&cache.1)
    }

    /// Check a DAV password (constant-time).
    pub fn check_dav_password(&self, user: &str, password: &str) -> bool {
        if user.is_empty() || password.is_empty() {
            return false;
        }
        self.with_fresh_htpasswd(|h| match h.get(user) {
            Some(expected) if !expected.is_empty() => {
                expected.as_bytes().ct_eq(password.as_bytes()).into()
            }
            _ => false,
        })
    }

    /// Reject usernames that can't work with Basic auth / htpasswd or as a URL path component.
    pub fn validate_username(username: &str) -> Result<()> {
        if username.is_empty() {
            bail!("Username is required");
        }
        if username.contains(':') {
            bail!("Username can't include a colon.");
        }
        if username
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
            || username == "."
            || username == ".."
        {
            bail!("Username contains invalid characters.");
        }
        Ok(())
    }

    pub fn exists(&self, username: &str) -> Result<bool> {
        Ok(self.htpasswd()?.get(username).is_some())
    }

    pub fn list(&self) -> Result<Vec<String>> {
        Ok(self
            .htpasswd()?
            .entries
            .into_iter()
            .map(|(u, _)| u)
            .collect())
    }

    /// The DAV password of a user.
    pub fn get(&self, username: &str) -> Result<String> {
        self.htpasswd()?
            .get(username)
            .map(str::to_owned)
            .ok_or_else(|| anyhow!("User not found"))
    }

    pub fn stored_session(&self, username: &str) -> Result<Option<StoredSession>> {
        let creds = Credentials::load(&self.paths.creds)?;
        let Some(entry) = creds.get(username) else {
            return Ok(None);
        };
        let Some(session) = entry.get("storedSession").and_then(Value::as_str) else {
            return Ok(None);
        };
        let server_url = entry
            .get("serverUrl")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(default_server_url);
        Ok(Some(StoredSession {
            session: session.to_owned(),
            server_url,
        }))
    }

    /// Replace a user's stored session (e.g. after refreshing the auth token).
    pub fn update_session(&self, username: &str, session: &str) -> Result<()> {
        let mut creds = Credentials::load(&self.paths.creds)?;
        if let Some(entry) = creds
            .users_mut()
            .get_mut(username)
            .and_then(Value::as_object_mut)
        {
            entry.insert("storedSession".into(), Value::String(session.to_owned()));
            creds.save(&self.paths.creds)?;
        }
        Ok(())
    }

    /// Log in to etebase and add the account. Creates the default collections for new (empty)
    /// accounts. Returns the generated DAV password.
    pub fn add(&self, username: &str, password: &str, server_url: Option<&str>) -> Result<String> {
        Self::validate_username(username)?;
        if self.exists(username)? {
            bail!("User already exists. Delete first if you'd like to override settings.");
        }
        let server_url = server_url
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(default_server_url);
        let account = Account::login(etebase_client(&server_url)?, username, password)
            .map_err(|e| anyhow!("{e}"))?;
        let session = account.save(None).map_err(|e| anyhow!("{e}"))?;

        let dav_password = generate_password();
        let mut htpasswd = self.htpasswd()?;
        let mut creds = Credentials::load(&self.paths.creds)?;
        htpasswd.set(username, &dav_password);
        creds.users_mut().insert(
            username.to_owned(),
            json!({"storedSession": session, "serverUrl": server_url}),
        );
        creds.save(&self.paths.creds)?;
        htpasswd.save(&self.paths.htpasswd)?;

        if let Err(e) = create_default_collections(&account) {
            // Undo on failure to talk to the server (as before).
            let msg = e.to_string();
            if msg.contains("connect") || msg.contains("Connection") {
                let _ = self.remove_files_entry(username);
                return Err(e);
            }
            tracing::warn!("failed creating default collections (skipping): {e}");
        }
        Ok(dav_password)
    }

    fn remove_files_entry(&self, username: &str) -> Result<()> {
        let mut htpasswd = self.htpasswd()?;
        let mut creds = Credentials::load(&self.paths.creds)?;
        htpasswd.remove(username);
        creds.users_mut().remove(username);
        htpasswd.save(&self.paths.htpasswd)?;
        creds.save(&self.paths.creds)
    }

    /// Remove an account: log its session out on the server (revoking the auth token), and
    /// delete its DAV password, stored session and cached data (also from an imported Python
    /// cache). The data on the etebase server is not touched.
    pub fn delete(&self, username: &str) -> Result<()> {
        if !self.exists(username)? {
            bail!("User not found");
        }
        // Best effort: when the server is unreachable the token just expires there.
        if let Ok(Some(stored)) = self.stored_session(username) {
            let logout = etebase_client(&stored.server_url).and_then(|client| {
                Account::restore(client, &stored.session, None)
                    .and_then(|account| account.logout())
                    .map_err(|e| anyhow!("{e}"))
            });
            if let Err(e) = logout {
                tracing::warn!("couldn't log {username} out on the server: {e}");
            }
        }
        if self.paths.cache_db.exists()
            && let Err(e) =
                crate::db::Db::open(&self.paths.cache_db).and_then(|db| db.delete_user(username))
        {
            tracing::warn!("failed removing the cache of {username}: {e}");
        }
        if self.paths.legacy_cache_db.exists()
            && let Err(e) = delete_legacy_cache(&self.paths.legacy_cache_db, username)
        {
            tracing::warn!("failed removing the Python cache of {username}: {e}");
        }
        self.remove_files_entry(username)
    }

    /// Verify etebase credentials (web UI login).
    pub fn check_login(&self, username: &str, password: &str) -> Result<()> {
        if password.is_empty() {
            bail!("Password is required");
        }
        let server_url = self
            .stored_session(username)?
            .map(|s| s.server_url)
            .unwrap_or_else(default_server_url);
        let account = Account::login(etebase_client(&server_url)?, username, password)
            .map_err(|e| anyhow!("{e}"))?;
        let _ = account.logout();
        Ok(())
    }

    pub fn data_dir(&self) -> PathBuf {
        self.paths.data_dir.clone()
    }
}

/// 16 random alphanumerics from the OS CSPRNG.
pub fn generate_password() -> String {
    use rand::RngExt;
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    (0..16)
        .map(|_| CHARS[rng.random_range(0..CHARS.len())] as char)
        .collect()
}

fn create_default_collections(account: &Account) -> Result<()> {
    let col_mgr = account.collection_manager().map_err(|e| anyhow!("{e}"))?;
    let existing = col_mgr
        .list_multi(COL_TYPES, Some(&FetchOptions::new().limit(1)))
        .map_err(|e| anyhow!("{e}"))?;
    if !existing.data().is_empty() {
        return Ok(());
    }
    for (col_type, name) in [
        ("etebase.vcard", "My Contacts"),
        ("etebase.vevent", "My Calendar"),
        ("etebase.vtodo", "My Tasks"),
    ] {
        let mut meta = ItemMetadata::new();
        meta.set_name(Some(name))
            .set_mtime(Some(chrono::Utc::now().timestamp_millis()));
        let col = col_mgr
            .create(col_type, &meta, b"")
            .map_err(|e| anyhow!("{e}"))?;
        col_mgr.upload(&col, None).map_err(|e| anyhow!("{e}"))?;
    }
    Ok(())
}

/// Remove a user's rows from the Python version's cache (`etebase_data.db`), as its own account
/// removal did.
fn delete_legacy_cache(path: &std::path::Path, username: &str) -> Result<()> {
    let conn = rusqlite::Connection::open(path)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| {
        let users = "SELECT id FROM \"user\" WHERE username = ?1";
        let cols = format!("SELECT id FROM collectionentity WHERE local_user_id IN ({users})");
        let items = format!("SELECT id FROM itementity WHERE collection_id IN ({cols})");
        conn.execute(
            &format!("DELETE FROM hrefmapper WHERE content_id IN ({items})"),
            [username],
        )?;
        conn.execute(
            &format!("DELETE FROM itementity WHERE id IN ({items})"),
            [username],
        )?;
        conn.execute(
            &format!("DELETE FROM collectionentity WHERE id IN ({cols})"),
            [username],
        )?;
        conn.execute("DELETE FROM \"user\" WHERE username = ?1", [username])?;
        Ok::<_, rusqlite::Error>(())
    })();
    match result {
        Ok(()) => conn.execute_batch("COMMIT")?,
        Err(e) => {
            let _ = conn.execute_batch("ROLLBACK");
            return Err(e.into());
        }
    }
    let _ = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usernames() {
        assert!(Accounts::validate_username("alice").is_ok());
        assert!(Accounts::validate_username("alice@example.com").is_ok());
        for bad in ["", "a:b", "a\nb", "a b", "../x", "a/b", "."] {
            assert!(Accounts::validate_username(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn password_shape() {
        let p = generate_password();
        assert_eq!(p.len(), 16);
        assert!(p.chars().all(|c| c.is_ascii_alphanumeric()));
        assert_ne!(p, generate_password());
    }

    #[test]
    fn files_roundtrip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let paths = DataPaths::new(dir.path().join("data"));
        let accounts = Accounts::open(paths.clone()).unwrap();
        // Simulate an existing install with a legacy v1 entry in the creds file.
        std::fs::write(
            &paths.creds,
            r#"{"users": {"old": {"authToken": "t", "cipherKey": "k"}}}"#,
        )
        .unwrap();
        let mut h = Htpasswd::load(&paths.htpasswd).unwrap();
        h.set("bob", "secretsecret1234");
        h.save(&paths.htpasswd).unwrap();
        assert!(accounts.check_dav_password("bob", "secretsecret1234"));
        assert!(!accounts.check_dav_password("bob", "secretsecret123"));
        assert!(!accounts.check_dav_password("bob", ""));
        let mut creds = Credentials::load(&paths.creds).unwrap();
        creds.users_mut().insert(
            "bob".into(),
            json!({"storedSession": "s", "serverUrl": "http://x/"}),
        );
        creds.save(&paths.creds).unwrap();
        let reloaded = Credentials::load(&paths.creds).unwrap();
        assert!(reloaded.get("old").is_some(), "unknown entries preserved");
        assert_eq!(
            accounts.stored_session("bob").unwrap().unwrap().server_url,
            "http://x/"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for f in [&paths.htpasswd, &paths.creds] {
                assert_eq!(
                    std::fs::metadata(f).unwrap().permissions().mode() & 0o777,
                    0o600,
                    "{}",
                    f.display()
                );
            }
            assert_eq!(
                std::fs::metadata(&paths.data_dir)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o700
            );
        }
    }
}
