use std::collections::HashMap;
use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::task::block_in_place;

use crate::app::{App, DISK_FULL, Refused, same};
use crate::security;
use crate::storage::clean_name;
use crate::transfers::{Offer, Status, Transfer};

/// Tried first so a phone can pick up where it left off after a restart.
const PREFERRED_PORT: u16 = 8765;
/// Keeps someone with the key from filling the memory with offers.
const MAX_LISTED: usize = 20_000;
const MAX_NAME_BYTES: usize = 2_000;
/// Listens on every address, on another port if the usual one is taken.
pub fn listen() -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, PREFERRED_PORT))
        .or_else(|_| TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)))
}

/// Listens where only programs on this pc can connect, such as the tunnel.
pub fn listen_for_tunnel() -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
}

/// Which way requests come in. Each has its own key.
#[derive(Clone, Copy, PartialEq)]
pub enum Door {
    LocalNetwork,
    Tunnel,
}

pub async fn serve(app: Arc<App>, listener: TcpListener, door: Door) -> io::Result<()> {
    listener.set_nonblocking(true)?;
    let listener = tokio::net::TcpListener::from_std(listener)?;
    axum::serve(listener, router(app, door)).await
}

fn router(app: Arc<App>, door: Door) -> Router {
    let api = Router::new()
        .route("/hello", get(hello))
        .route("/uploads", post(offer).get(list))
        .route("/uploads/{id}", put(receive).get(progress).delete(cancel))
        .route_layer(middleware::from_fn_with_state(
            (app.clone(), door),
            require_key,
        ));
    Router::new()
        .route(
            "/",
            get(|| page("text/html", include_str!("../web/index.html"))),
        )
        .route(
            "/style.css",
            get(|| page("text/css", include_str!("../web/style.css"))),
        )
        .route(
            "/app.js",
            get(|| page("text/javascript", include_str!("../web/app.js"))),
        )
        .nest("/api", api)
        .with_state(app)
}

/// The page itself is no secret, so it loads without the key.
async fn page(kind: &str, content: &'static str) -> impl IntoResponse {
    let headers = [
        (header::CONTENT_TYPE, format!("{kind}; charset=utf-8")),
        (header::CACHE_CONTROL, "no-store".into()),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".into()),
        (header::REFERRER_POLICY, "no-referrer".into()),
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'self'; img-src data:; frame-ancestors 'none'".into(),
        ),
    ];
    (headers, content)
}

/// The phone a request came from.
#[derive(Clone)]
struct Device(String);

/// Turns away anyone who didn't scan the code.
async fn require_key(
    State((app, door)): State<(Arc<App>, Door)>,
    mut request: Request,
    next: Next,
) -> Response {
    let key = header_text(&request, "x-key");
    let device = header_text(&request, "x-device");
    let sending = request.method() == Method::POST || request.method() == Method::PUT;
    let allowed = match door {
        Door::LocalNetwork if same(&key, &app.key) => Ok(()),
        Door::LocalNetwork => Err(Refused::WrongKey),
        Door::Tunnel => app.check_remote(&key, &device, sending),
    };
    match allowed {
        Ok(()) if device.is_empty() || device.len() > 64 => {
            return Failure(StatusCode::BAD_REQUEST, "missing device".into()).into_response();
        }
        Ok(()) => {}
        Err(Refused::WrongKey) => return StatusCode::UNAUTHORIZED.into_response(),
        Err(Refused::OtherPhone) => {
            let message = "Another phone already used this code. Turn Send from anywhere off and on again for a new one.";
            return Failure(StatusCode::FORBIDDEN, message.into()).into_response();
        }
    }
    app.transfers.phone_seen();
    request.extensions_mut().insert(Device(device));
    let mut response = next.run(request).await;
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}

fn header_text(request: &Request, name: &str) -> String {
    let value = request.headers().get(name);
    let text = value.and_then(|value| value.to_str().ok());
    text.unwrap_or_default().into()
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
            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {
                Failure(StatusCode::INSUFFICIENT_STORAGE, DISK_FULL.into())
            }
            _ => Failure(StatusCode::INTERNAL_SERVER_ERROR, security::explain(&error)),
        }
    }
}

fn not_found() -> Failure {
    Failure(StatusCode::NOT_FOUND, "unknown upload".into())
}

async fn hello() -> StatusCode {
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct NewUpload {
    name: String,
    size: u64,
    modified: u64,
}

impl NewUpload {
    /// The same file from the same phone always gets the same id, which is
    /// what lets it resume after the page or the app was closed.
    fn id(&self, device: &str) -> String {
        let text = serde_json::json!([device, self.name, self.size, self.modified]);
        let hash = Sha256::digest(text.to_string().as_bytes());
        hash[..16].iter().map(|b| format!("{b:02x}")).collect()
    }
}

#[derive(Serialize)]
struct Progress {
    id: String,
    received: u64,
    state: &'static str,
    error: Option<String>,
}

impl Progress {
    fn of(transfer: &Transfer) -> Self {
        let (state, error) = match transfer.status() {
            Status::Waiting => ("waiting", None),
            Status::Receiving => ("accepted", None),
            Status::Checking => ("checking", None),
            Status::Done(_) => ("done", None),
            Status::Declined => ("declined", None),
            Status::Cancelled => ("cancelled", None),
            Status::Failed(problem) => ("failed", Some(problem)),
        };
        Self {
            id: transfer.offer.id.clone(),
            received: transfer.received(),
            state,
            error,
        }
    }
}

/// Puts a file up for approval in the window. None of it is received yet.
async fn offer(
    State(app): State<Arc<App>>,
    Extension(Device(device)): Extension<Device>,
    Json(new): Json<NewUpload>,
) -> Result<Json<Progress>, Failure> {
    if new.name.len() > MAX_NAME_BYTES {
        return Err(Failure(StatusCode::BAD_REQUEST, "name too long".into()));
    }
    if app.transfers.len() >= MAX_LISTED {
        let message = "The list on your PC is full. Press Clear finished there first.";
        return Err(Failure(StatusCode::TOO_MANY_REQUESTS, message.into()));
    }
    let transfer = app.transfers.resume_or_add(Offer {
        id: new.id(&device),
        device,
        name: clean_name(&new.name),
        size: new.size,
        modified_ms: new.modified,
    });
    if transfer.status() == Status::Waiting && app.is_welcome(&transfer) {
        block_in_place(|| app.accept(&transfer));
    }
    Ok(Json(Progress::of(&transfer)))
}

/// How every file from this phone is doing.
async fn list(
    State(app): State<Arc<App>>,
    Extension(Device(device)): Extension<Device>,
) -> Json<Vec<Progress>> {
    let mut latest = HashMap::new();
    for transfer in app.transfers.all() {
        if transfer.offer.device == device {
            latest.insert(transfer.offer.id.clone(), transfer);
        }
    }
    Json(latest.values().map(|t| Progress::of(t)).collect())
}

async fn progress(
    State(app): State<Arc<App>>,
    Extension(Device(device)): Extension<Device>,
    Path(id): Path<String>,
) -> Result<Json<Progress>, Failure> {
    let transfer = app.transfers.find(&id, &device).ok_or_else(not_found)?;
    Ok(Json(Progress::of(&transfer)))
}

#[derive(Deserialize)]
struct Offset {
    offset: u64,
}

/// Adds one piece to the file. Whatever arrives before a dropped connection
/// is kept, and a newer request for the same file takes over from this one.
async fn receive(
    State(app): State<Arc<App>>,
    Extension(Device(device)): Extension<Device>,
    Path(id): Path<String>,
    Query(Offset { offset }): Query<Offset>,
    body: Body,
) -> Result<Response, Failure> {
    let transfer = app.transfers.find(&id, &device).ok_or_else(not_found)?;
    let mine = transfer.take_turn();
    let mut turn = transfer.turn.subscribe();
    let _writing = transfer.writing.lock().await;
    let now = || Json(Progress::of(&transfer));
    // there's no store until the file is accepted
    let (Status::Receiving, Some(store)) = (transfer.status(), transfer.store.get()) else {
        return Ok(now().into_response());
    };

    let opened = block_in_place(|| store.open_partial(&id)).map_err(Failure::from);
    let (mut file, mut len) = note_failure(&transfer, opened)?;
    transfer.set_received(len);
    if offset != len {
        return Ok((StatusCode::CONFLICT, now()).into_response());
    }

    let mut pieces = body.into_data_stream();
    loop {
        let piece = tokio::select! {
            _ = turn.wait_for(|turn| *turn != mine) => {
                return Ok((StatusCode::CONFLICT, now()).into_response());
            }
            piece = pieces.next() => piece,
        };
        let Some(piece) = piece else { break };
        let piece = piece.map_err(|e| Failure(StatusCode::BAD_REQUEST, e.to_string()))?;
        if len + piece.len() as u64 > transfer.offer.size {
            return Err(Failure(
                StatusCode::BAD_REQUEST,
                "more data than the file's size".into(),
            ));
        }
        let written = block_in_place(|| file.write_all(&piece)).map_err(Failure::from);
        note_failure(&transfer, written)?;
        len += piece.len() as u64;
        transfer.set_received(len);
        app.transfers.phone_seen();
    }
    drop(file);
    app.finish_if_complete(&transfer);
    Ok(now().into_response())
}

async fn cancel(
    State(app): State<Arc<App>>,
    Extension(Device(device)): Extension<Device>,
    Path(id): Path<String>,
) -> Result<StatusCode, Failure> {
    let transfer = app.transfers.find(&id, &device).ok_or_else(not_found)?;
    transfer.take_turn();
    let _writing = transfer.writing.lock().await;
    // too late once it's being checked
    if transfer.advance(Status::Waiting, Status::Cancelled)
        || transfer.advance(Status::Receiving, Status::Cancelled)
    {
        let store = transfer.store.get().cloned();
        block_in_place(|| store.unwrap_or_else(|| app.store()).discard(&id))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Shows a failure in the window too, not just on the phone.
fn note_failure<T>(transfer: &Transfer, result: Result<T, Failure>) -> Result<T, Failure> {
    if let Err(Failure(_, message)) = &result {
        transfer.set_status(Status::Failed(message.clone()));
    }
    result
}

#[cfg(test)]
mod tests;
