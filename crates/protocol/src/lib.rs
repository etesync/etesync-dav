//! The CalDAV/CardDAV protocol layer of etesync-dav.
//!
//! It implements DAV semantics (a port of Radicale's, which clients were tuned against) on top of
//! the [`store::Store`] trait and knows nothing about etebase.

pub mod handler;
pub mod paths;
pub mod store;
pub mod xml;

use std::sync::Arc;

use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
pub use handler::{DAV_HEADER, Dav, DavConfig};
pub use store::Store;

/// Serve a request with the DAV application (use as an axum fallback service).
pub async fn serve<S: Store>(dav: Arc<Dav<S>>, req: Request) -> Response<Body> {
    let (parts, body) = req.into_parts();
    let raw_path = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_owned())
        .unwrap_or_else(|| parts.uri.path().to_owned());
    let bytes = match axum::body::to_bytes(body, dav.config.max_body).await {
        Ok(b) => b,
        Err(_) => {
            return Response::builder()
                .status(413)
                .header("Content-Type", "text/plain; charset=utf-8")
                .body(Body::from("Request body too large."))
                .unwrap();
        }
    };
    dav.handle(&parts.method, &raw_path, &parts.headers, bytes)
        .await
}
