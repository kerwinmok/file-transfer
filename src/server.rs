use std::io::{self, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::{Arc, RwLock};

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
    store: RwLock<Arc<Store>>,
    pub transfers: Transfers,
}

impl App {
    pub fn new(store: Store) -> Self {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).expect("system random numbers are available");
        Self {
            key: hex(&bytes),
            store: RwLock::new(Arc::new(store)),
            transfers: Transfers::default(),
        }
    }

    /// Where new uploads are saved.
    pub fn store(&self) -> Arc<Store> {
        self.store.read().unwrap().clone()
    }

    pub fn set_store(&self, store: Store) {
        *self.store.write().unwrap() = Arc::new(store);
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
        .route("/uploads", post(start))
        .route("/uploads/{id}", put(receive).get(progress).delete(cancel))
        .route_layer(middleware::from_fn_with_state(app.clone(), require_key));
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

#[derive(Deserialize)]
struct NewUpload {
    /// Random id the phone keeps, so two phones never share an upload.
    device: String,
    name: String,
    size: u64,
    modified: u64,
}

impl NewUpload {
    /// The same file from the same phone always gets the same id, which is
    /// what lets it resume after the page or the app was closed.
    fn id(&self) -> String {
        let text = serde_json::json!([self.device, self.name, self.size, self.modified]);
        hex(&Sha256::digest(text.to_string().as_bytes())[..16])
    }
}

#[derive(Serialize)]
struct Progress {
    id: String,
    received: u64,
    done: bool,
}

impl Progress {
    fn of(transfer: &Transfer) -> Json<Self> {
        Json(Self {
            id: transfer.id.clone(),
            received: transfer.received(),
            done: matches!(transfer.status(), Status::Done(_)),
        })
    }
}

async fn start(
    State(app): State<Arc<App>>,
    Json(new): Json<NewUpload>,
) -> Result<Json<Progress>, Failure> {
    let transfer = app.transfers.resume_or_add(Transfer::new(
        new.id(),
        new.name,
        new.size,
        new.modified,
        app.store(),
    ));
    transfer.take_turn();
    let _writing = transfer.writing.lock().await;
    if transfer.status() != Status::Receiving {
        // it finished or was cancelled while waiting for the lock
        return Ok(Progress::of(&transfer));
    }
    let result = block_in_place(|| {
        let (_, len) = transfer.store.open_partial(&transfer.id)?;
        transfer.set_received(len);
        let needed = transfer.size.saturating_sub(len);
        if needed > 0 && transfer.store.free_space()? < needed.saturating_add(SPARE_SPACE) {
            return Err(disk_full());
        }
        finish_if_complete(&transfer)
    });
    note_failure(&transfer, result)?;
    Ok(Progress::of(&transfer))
}

async fn progress(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<Json<Progress>, Failure> {
    let transfer = app.transfers.find(&id).ok_or_else(not_found)?;
    match transfer.status() {
        Status::Receiving | Status::Done(_) => Ok(Progress::of(&transfer)),
        Status::Cancelled | Status::Failed(_) => Err(not_found()),
    }
}

#[derive(Deserialize)]
struct Offset {
    offset: u64,
}

/// Adds one piece to the file. Whatever arrives before a dropped connection
/// is kept, and a newer request for the same file takes over from this one.
async fn receive(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    Query(Offset { offset }): Query<Offset>,
    body: Body,
) -> Result<Response, Failure> {
    let transfer = app.transfers.find(&id).ok_or_else(not_found)?;
    let mine = transfer.take_turn();
    let mut turn = transfer.turn.subscribe();
    let _writing = transfer.writing.lock().await;
    match transfer.status() {
        Status::Receiving => {}
        Status::Done(_) => return Ok(Progress::of(&transfer).into_response()),
        Status::Cancelled | Status::Failed(_) => return Err(not_found()),
    }

    let opened = block_in_place(|| transfer.store.open_partial(&id)).map_err(Failure::from);
    let (mut file, mut len) = note_failure(&transfer, opened)?;
    transfer.set_received(len);
    if offset != len {
        return Ok((StatusCode::CONFLICT, Progress::of(&transfer)).into_response());
    }

    let mut pieces = body.into_data_stream();
    loop {
        let piece = tokio::select! {
            _ = turn.wait_for(|turn| *turn != mine) => {
                return Ok((StatusCode::CONFLICT, Progress::of(&transfer)).into_response());
            }
            piece = pieces.next() => piece,
        };
        let Some(piece) = piece else { break };
        let piece = piece.map_err(|e| Failure(StatusCode::BAD_REQUEST, e.to_string()))?;
        if len + piece.len() as u64 > transfer.size {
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
    let finished = block_in_place(|| finish_if_complete(&transfer));
    note_failure(&transfer, finished)?;
    Ok(Progress::of(&transfer).into_response())
}

async fn cancel(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
) -> Result<StatusCode, Failure> {
    let transfer = app.transfers.find(&id).ok_or_else(not_found)?;
    transfer.take_turn();
    let _writing = transfer.writing.lock().await;
    if !matches!(transfer.status(), Status::Done(_)) {
        transfer.set_status(Status::Cancelled);
        block_in_place(|| transfer.store.discard(&id))?;
    }
    Ok(StatusCode::NO_CONTENT)
}

fn finish_if_complete(transfer: &Transfer) -> Result<(), Failure> {
    if transfer.received() == transfer.size {
        let path = transfer
            .store
            .finish(&transfer.id, &transfer.name, transfer.modified_ms)?;
        transfer.set_status(Status::Done(path));
    }
    Ok(())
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
