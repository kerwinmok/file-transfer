use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::block_in_place;

use crate::storage::Store;
use crate::transfers::{Status, Transfer, Transfers};

/// Tried first so a phone can pick up where it left off after a restart.
const PREFERRED_PORT: u16 = 8765;
/// Space left alone so a big upload can't fill the disk to the last byte.
const SPARE_SPACE: u64 = 200 * 1024 * 1024;

pub struct App {
    pub key: String,
    pub store: Store,
    pub transfers: Transfers,
}

impl App {
    pub fn new(store: Store) -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("system random numbers are available");
        Self {
            key: hex(&bytes),
            store,
            transfers: Transfers::default(),
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Listens on every address, on another port if the usual one is taken.
pub fn listen() -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, PREFERRED_PORT))
        .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
}

pub async fn serve(app: Arc<App>, listener: TcpListener) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    axum::serve(listener, router(app)).await
}

fn router(app: Arc<App>) -> Router {
    let api = Router::new()
        .route("/hello", get(hello))
        .route_layer(middleware::from_fn_with_state(app.clone(), require_key));
    Router::new().nest("/api", api).with_state(app)
}

/// Turns away anyone who didn't scan the code.
async fn require_key(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    request: Request,
    next: Next,
) -> Response {
    let given = headers.get("x-key").map_or(&b""[..], |key| key.as_bytes());
    if !same(given, app.key.as_bytes()) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    app.transfers.phone_seen();
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

/// Compares without giving away how much of the key was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

struct Failure(StatusCode, String);

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        match error.kind() {
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => disk_full(),
            _ => Failure(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("the pc could not save the file: {error}"),
            ),
        }
    }
}

fn disk_full() -> Failure {
    Failure(
        StatusCode::INSUFFICIENT_STORAGE,
        "not enough free space on the pc".into(),
    )
}

fn not_found() -> Failure {
    Failure(StatusCode::NOT_FOUND, "unknown upload".into())
}

async fn hello() -> StatusCode {
    StatusCode::NO_CONTENT
}
