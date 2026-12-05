//! Running the server: listeners (HTTP or HTTPS), the DAV application and the web UI.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use async_trait::async_trait;
use axum::Router;
use axum::extract::Request;
use etesync_dav_protocol::store::Store as _;
use etesync_dav_protocol::{Dav, DavConfig};
use etesync_dav_store::{Accounts, DataPaths, EtebaseStore, SyncTiming};
use tokio::sync::Notify;

use crate::tls;

const DEFAULT_PORT: &str = "37358";

/// `ETESYNC_LISTEN_ADDRESS` (default `localhost`).
fn listen_address() -> String {
    std::env::var("ETESYNC_LISTEN_ADDRESS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

/// `ETESYNC_SERVER_HOSTS` (default `{ETESYNC_LISTEN_ADDRESS}:{ETESYNC_LISTEN_PORT}`): a comma
/// separated list of `host:port` (`[::]:37358` for IPv6).
fn server_hosts() -> Vec<String> {
    let port = std::env::var("ETESYNC_LISTEN_PORT")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_PORT.into());
    let default = format!("{}:{port}", listen_address());
    std::env::var("ETESYNC_SERVER_HOSTS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or(default)
        .split(',')
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Resolve every configured host (all addresses of names like `localhost`).
async fn resolve(hosts: &[String]) -> Result<Vec<SocketAddr>> {
    let mut out = Vec::new();
    for h in hosts {
        let addrs = tokio::net::lookup_host(h.as_str())
            .await
            .with_context(|| format!("resolving {h}"))?;
        for a in addrs {
            if !out.contains(&a) {
                out.push(a);
            }
        }
    }
    if out.is_empty() {
        bail!("no addresses to listen on");
    }
    Ok(out)
}

struct Control {
    /// Rebind listeners (after enabling TLS).
    restart: Notify,
}

/// The web UI backend.
struct WebBackend {
    accounts: Arc<Accounts>,
    store: Arc<EtebaseStore>,
    paths: DataPaths,
    control: Arc<Control>,
}

#[async_trait]
impl etesync_dav_webui::Backend for WebBackend {
    async fn users(&self) -> Vec<String> {
        let a = self.accounts.clone();
        tokio::task::spawn_blocking(move || a.list().unwrap_or_default())
            .await
            .unwrap_or_default()
    }
    async fn dav_password(&self, user: &str) -> Option<String> {
        let (a, u) = (self.accounts.clone(), user.to_owned());
        tokio::task::spawn_blocking(move || a.get(&u).ok())
            .await
            .ok()
            .flatten()
    }
    async fn check_login(&self, user: &str, password: &str) -> Result<(), String> {
        let (a, u, p) = (self.accounts.clone(), user.to_owned(), password.to_owned());
        tokio::task::spawn_blocking(move || a.check_login(&u, &p).map_err(|e| e.to_string()))
            .await
            .map_err(|e| e.to_string())?
    }
    async fn add_user(
        &self,
        user: &str,
        password: &str,
        server_url: Option<String>,
    ) -> Result<String, String> {
        let (a, u, p) = (self.accounts.clone(), user.to_owned(), password.to_owned());
        let dav_password = tokio::task::spawn_blocking(move || {
            a.add(&u, &p, server_url.as_deref())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        // Fetch the account's data right away, before clients ask for it.
        self.store.start(user);
        Ok(dav_password)
    }
    async fn remove_user(&self, user: &str) -> Result<(), String> {
        self.store.stop(user);
        let (a, u) = (self.accounts.clone(), user.to_owned());
        tokio::task::spawn_blocking(move || a.delete(&u).map_err(|e| e.to_string()))
            .await
            .map_err(|e| e.to_string())?
    }
    async fn sync_status(&self, user: &str) -> etesync_dav_webui::SyncStatus {
        match self.store.sync_status(user) {
            Ok((synced_once, pending, error)) => etesync_dav_webui::SyncStatus {
                synced_once,
                syncing_collections: pending.len(),
                error,
            },
            Err(e) => etesync_dav_webui::SyncStatus {
                synced_once: true,
                syncing_collections: 0,
                error: Some(e.to_string()),
            },
        }
    }
    async fn collections(&self, user: &str) -> Vec<etesync_dav_webui::CollectionEntry> {
        let _ = self.store.sync_now(user).await;
        // Don't make the page wait for the first sync: it shows that it's in progress.
        if !self.store.has_collection_list(user) {
            return Vec::new();
        }
        let syncing = self.store.syncing_collections(user).unwrap_or_default();
        let mut cols = self.store.collections(user).await.unwrap_or_default();
        let order = |k: etesync_dav_protocol::store::CollectionKind| match k {
            etesync_dav_protocol::store::CollectionKind::Calendar => 0,
            etesync_dav_protocol::store::CollectionKind::Tasks => 1,
            etesync_dav_protocol::store::CollectionKind::AddressBook => 2,
        };
        cols.sort_by_key(|c| (order(c.kind), c.displayname.clone()));
        cols.into_iter()
            .map(|c| {
                let label = match c.kind {
                    etesync_dav_protocol::store::CollectionKind::Calendar => "Calendars",
                    etesync_dav_protocol::store::CollectionKind::Tasks => "Tasks",
                    etesync_dav_protocol::store::CollectionKind::AddressBook => "Address Books",
                };
                etesync_dav_webui::CollectionEntry {
                    label: label.to_owned(),
                    name: c.displayname.unwrap_or_else(|| c.id.clone()),
                    syncing: syncing.contains(&c.id),
                    id: c.id,
                }
            })
            .collect()
    }
    fn has_ssl(&self) -> bool {
        tls::has_ssl(&self.paths.ssl_key, &self.paths.ssl_cert)
    }
    fn needs_ssl(&self) -> bool {
        tls::needs_ssl(&self.paths.ssl_key, &self.paths.ssl_cert)
    }
    async fn certgen(&self) -> Result<(), String> {
        let paths = self.paths.clone();
        tokio::task::spawn_blocking(move || {
            tls::generate(&paths.ssl_key, &paths.ssl_cert, false)?;
            tls::trust(&paths.ssl_cert)
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
        // Switch to HTTPS right away (no restart needed).
        let control = self.control.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            control.restart.notify_one();
        });
        Ok(())
    }
    fn shutdown(&self) {
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            std::process::exit(0);
        });
    }
}

pub fn run() -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(serve())
}

async fn serve() -> Result<()> {
    let paths = DataPaths::from_env();
    let first_run = !paths.data_dir.exists();
    let accounts = Arc::new(Accounts::open(paths.clone())?);
    let store = Arc::new(EtebaseStore::new(accounts.clone(), SyncTiming::from_env())?);
    crate::checks::warn_about_ignored_accounts(&accounts);
    for user in accounts.list().unwrap_or_default() {
        store.start(&user);
    }
    let dav = Arc::new(Dav::new(store.clone(), DavConfig::default()));
    let control = Arc::new(Control {
        restart: Notify::new(),
    });
    let webui_enabled = std::env::var_os("ETESYNC_NO_WEBUI").is_none_or(|v| v.is_empty());

    let mut app = Router::new();
    if webui_enabled {
        let backend = Arc::new(WebBackend {
            accounts: accounts.clone(),
            store: store.clone(),
            paths: paths.clone(),
            control: control.clone(),
        });
        let mut allowed_hosts = vec![listen_address()];
        for h in server_hosts() {
            let name = h
                .rsplit_once(':')
                .map(|(n, _)| n)
                .unwrap_or(&h)
                .trim_matches(['[', ']'])
                .to_owned();
            if !allowed_hosts.contains(&name) {
                allowed_hosts.push(name);
            }
        }
        let config = etesync_dav_webui::WebConfig {
            allowed_hosts,
            dav_base_url: std::env::var("ETESYNC_DAV_URL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/".into()),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        };
        app = app.merge(etesync_dav_webui::router(backend, config));
    }
    let dav_for_fallback = dav.clone();
    let app = app
        .fallback(move |req: Request| {
            let dav = dav_for_fallback.clone();
            async move { etesync_dav_protocol::serve(dav, req).await }
        })
        .layer(tower_http::compression::CompressionLayer::new().gzip(true))
        .layer(axum::middleware::from_fn(log_requests));

    let addrs = resolve(&server_hosts()).await?;
    if first_run && webui_enabled {
        let scheme = if tls::has_ssl(&paths.ssl_key, &paths.ssl_cert) {
            "https"
        } else {
            "http"
        };
        let port = addrs.first().map(|a| a.port()).unwrap_or(37358);
        let _ = webbrowser::open(&format!("{scheme}://localhost:{port}/"));
    }

    loop {
        let handle = axum_server::Handle::new();
        let tls_config = if tls::has_ssl(&paths.ssl_key, &paths.ssl_cert) {
            Some(
                axum_server::tls_rustls::RustlsConfig::from_pem_file(
                    &paths.ssl_cert,
                    &paths.ssl_key,
                )
                .await
                .context("loading the TLS certificate")?,
            )
        } else {
            None
        };
        let mut tasks = Vec::new();
        let mut bound = 0;
        for addr in &addrs {
            let listener = match std::net::TcpListener::bind(addr) {
                Ok(l) => l,
                Err(e) => {
                    // e.g. IPv6 unavailable for "localhost"; fine as long as one address works.
                    tracing::warn!("can't listen on {addr}: {e}");
                    continue;
                }
            };
            listener.set_nonblocking(true)?;
            bound += 1;
            tracing::info!(
                "listening on {}://{addr}",
                if tls_config.is_some() {
                    "https"
                } else {
                    "http"
                }
            );
            let app = app.clone();
            let handle = handle.clone();
            let tls_config = tls_config.clone();
            tasks.push(tokio::spawn(async move {
                let service = app.into_make_service();

                match tls_config {
                    Some(cfg) => {
                        axum_server::from_tcp_rustls(listener, cfg)?
                            .handle(handle)
                            .serve(service)
                            .await
                    }
                    None => {
                        axum_server::from_tcp(listener)?
                            .handle(handle)
                            .serve(service)
                            .await
                    }
                }
            }));
        }
        if bound == 0 {
            bail!("couldn't listen on any of {addrs:?}");
        }
        tokio::select! {
            _ = control.restart.notified() => {
                tracing::info!("restarting listeners");
                handle.graceful_shutdown(Some(Duration::from_secs(5)));
                for t in tasks {
                    let _ = t.await;
                }
            }
            _ = shutdown_signal() => {
                handle.graceful_shutdown(Some(Duration::from_secs(5)));
                return Ok(());
            }
        }
    }
}

/// Log every request (as Radicale did): method, path, depth, status and duration at INFO, the
/// request headers at DEBUG (Authorization and cookies masked).
async fn log_requests(req: Request, next: axum::middleware::Next) -> axum::response::Response {
    let start = std::time::Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let depth = req
        .headers()
        .get("Depth")
        .and_then(|d| d.to_str().ok())
        .map(|d| format!(" with depth {d:?}"))
        .unwrap_or_default();
    if tracing::enabled!(tracing::Level::DEBUG) {
        let headers: Vec<String> = req
            .headers()
            .iter()
            .map(|(k, v)| {
                let value = if k == "authorization" || k == "cookie" {
                    "**masked**"
                } else {
                    v.to_str().unwrap_or("<binary>")
                };
                format!("{k}: {value}")
            })
            .collect();
        tracing::debug!(
            "{method} request for {path:?}{depth}, headers:\n  {}",
            headers.join("\n  ")
        );
    }
    let resp = next.run(req).await;
    tracing::info!(
        "{method} {path:?}{depth} -> {} in {:.3}s",
        resp.status(),
        start.elapsed().as_secs_f64()
    );
    resp
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("signal handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
