//! etebase workers: an OS thread owning a user's `etebase::Account`.
//!
//! etebase's client isn't `Send` with a custom HTTP implementation, so the account lives on one
//! thread and work is sent to it as closures that take and return plain data. Each user has two
//! workers: one for local crypto (fast) and one for network sync (slow), so a long sync never
//! blocks decrypting items for requests.

use std::sync::Arc;
use std::sync::mpsc;

use anyhow::{Result, anyhow};
use etebase::Account;

use crate::accounts::Accounts;
use crate::http::etebase_client;

/// What jobs get to work with.
pub struct EbCtx {
    pub account: Account,
    pub username: String,
    pub accounts: Arc<Accounts>,
}

impl EbCtx {
    /// Refresh the auth token after the server rejected it, and persist the new session.
    pub fn refresh_token(&mut self) -> Result<()> {
        self.account
            .fetch_token()
            .map_err(|e| anyhow!("refreshing the etebase token: {e}"))?;
        let session = self.account.save(None).map_err(|e| anyhow!("{e}"))?;
        self.accounts.update_session(&self.username, &session)
    }
}

type Job = Box<dyn FnOnce(Result<&mut EbCtx, &str>) + Send>;

pub struct Worker {
    tx: mpsc::Sender<Job>,
}

impl Worker {
    pub fn spawn(name: &str, username: &str, accounts: Arc<Accounts>) -> Result<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let username = username.to_owned();
        std::thread::Builder::new()
            .name(format!("etebase-{name}-{username}"))
            .spawn(move || {
                let mut ctx: Result<EbCtx, String> = (|| {
                    let stored = accounts
                        .stored_session(&username)?
                        .ok_or_else(|| anyhow!("no stored etebase session for {username}"))?;
                    let client = etebase_client(&stored.server_url)?;
                    let account = Account::restore(client, &stored.session, None)
                        .map_err(|e| anyhow!("restoring the etebase session: {e}"))?;
                    Ok::<_, anyhow::Error>(EbCtx {
                        account,
                        username: username.clone(),
                        accounts: accounts.clone(),
                    })
                })()
                .map_err(|e| e.to_string());
                if let Err(e) = &ctx {
                    tracing::error!("{e}");
                }
                for job in rx {
                    match &mut ctx {
                        Ok(c) => job(Ok(c)),
                        Err(e) => job(Err(e.as_str())),
                    }
                }
            })?;
        Ok(Worker { tx })
    }

    /// Run `f` on the worker thread.
    pub async fn run<R: Send + 'static>(
        &self,
        f: impl FnOnce(&mut EbCtx) -> Result<R> + Send + 'static,
    ) -> Result<R> {
        let (otx, orx) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move |ctx| {
            let r = match ctx {
                Ok(c) => f(c),
                Err(e) => Err(anyhow!("{e}")),
            };
            let _ = otx.send(r);
        });
        self.tx
            .send(job)
            .map_err(|_| anyhow!("etebase worker stopped"))?;
        orx.await
            .map_err(|_| anyhow!("etebase worker dropped the job"))?
    }
}
