//! The HTTP client etebase uses to talk to the server.
//!
//! Honours what the README documents for the Python version:
//! * system proxy settings and `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY` (SOCKS
//!   included),
//! * `REQUESTS_CA_BUNDLE` / `SSL_CERT_FILE` pointing at extra trusted certificates (PEM),
//! * `REQUESTS_CA_BUNDLE=''` / `CURL_CA_BUNDLE=''` to disable certificate verification.
//!
//! The OS trust store is used in addition to any configured bundle.

use etebase::error::Error as EtebaseError;
use etebase::http_custom_client::{ClientImplementation, Response};
use reqwest::blocking::{Client, RequestBuilder};
use reqwest::header;

pub struct HttpClient {
    client: Client,
}

impl HttpClient {
    pub fn new(client_name: &str) -> anyhow::Result<Self> {
        let mut builder = Client::builder()
            .user_agent(format!(
                "{client_name} etesync-dav/{}",
                env!("CARGO_PKG_VERSION")
            ))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(std::time::Duration::from_secs(30))
            .timeout(std::time::Duration::from_secs(300));
        let disable_verify = ["REQUESTS_CA_BUNDLE", "CURL_CA_BUNDLE"]
            .iter()
            .any(|v| std::env::var_os(v).is_some_and(|x| x.is_empty()));
        if disable_verify {
            tracing::warn!(
                "TLS certificate verification for the etebase server is disabled (empty REQUESTS_CA_BUNDLE/CURL_CA_BUNDLE)"
            );
            builder = builder.danger_accept_invalid_certs(true);
        } else {
            for var in ["REQUESTS_CA_BUNDLE", "SSL_CERT_FILE"] {
                let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) else {
                    continue;
                };
                let pem = std::fs::read(&path).map_err(|e| {
                    anyhow::anyhow!("reading {var}={}: {e}", path.to_string_lossy())
                })?;
                for cert in reqwest::Certificate::from_pem_bundle(&pem)? {
                    builder = builder.add_root_certificate(cert);
                }
            }
        }
        Ok(HttpClient {
            client: builder.build()?,
        })
    }

    fn send(&self, builder: RequestBuilder, auth_token: Option<&str>) -> Response {
        let mut builder = builder
            .header(header::CONTENT_TYPE, "application/msgpack")
            .header(header::ACCEPT, "application/msgpack");
        if let Some(t) = auth_token {
            builder = builder.header(header::AUTHORIZATION, format!("Token {t}"));
        }
        match builder.send() {
            Ok(resp) => {
                let status = resp.status().as_u16();
                match resp.bytes() {
                    Ok(b) => Response::new(b.to_vec(), status),
                    Err(e) => Response::new_err(EtebaseError::Connection(e.to_string())),
                }
            }
            Err(e) => Response::new_err(EtebaseError::Connection(e.to_string())),
        }
    }
}

impl ClientImplementation for HttpClient {
    fn get(&self, url: &str, auth_token: Option<&str>) -> Response {
        self.send(self.client.get(url), auth_token)
    }
    fn post(&self, url: &str, auth_token: Option<&str>, body: Vec<u8>) -> Response {
        self.send(self.client.post(url).body(body), auth_token)
    }
    fn put(&self, url: &str, auth_token: Option<&str>, body: Vec<u8>) -> Response {
        self.send(self.client.put(url).body(body), auth_token)
    }
    fn patch(&self, url: &str, auth_token: Option<&str>, body: Vec<u8>) -> Response {
        self.send(self.client.patch(url).body(body), auth_token)
    }
    fn delete(&self, url: &str, auth_token: Option<&str>) -> Response {
        self.send(self.client.delete(url), auth_token)
    }
}

/// An etebase client for `server_url` using [`HttpClient`].
pub fn etebase_client(server_url: &str) -> anyhow::Result<etebase::Client> {
    let imp = HttpClient::new("etesync-dav")?;
    Ok(etebase::Client::new_with_impl(server_url, Box::new(imp))?)
}
