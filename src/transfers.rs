use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;

/// The phone checks in every few seconds, so this long without a word means it left.
const PHONE_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Receiving,
    Done(PathBuf),
    Cancelled,
    Failed(String),
}

/// One file on its way from the phone.
pub struct Transfer {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub modified_ms: u64,
    received: AtomicU64,
    status: Mutex<Status>,
    /// Held while writing, so two requests never write to the same file.
    pub writing: tokio::sync::Mutex<()>,
    /// Goes up with every request, telling older ones to give up.
    pub turn: watch::Sender<u64>,
}

impl Transfer {
    pub fn new(id: String, name: String, size: u64, modified_ms: u64) -> Self {
        Self {
            id,
            name,
            size,
            modified_ms,
            received: AtomicU64::new(0),
            status: Mutex::new(Status::Receiving),
            writing: tokio::sync::Mutex::new(()),
            turn: watch::Sender::new(0),
        }
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub fn set_received(&self, received: u64) {
        self.received.store(received, Ordering::Relaxed);
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn set_status(&self, status: Status) {
        *self.status.lock().unwrap() = status;
    }

    /// Makes the caller the only request allowed to write from now on.
    pub fn take_turn(&self) -> u64 {
        let mut mine = 0;
        self.turn.send_modify(|turn| {
            *turn += 1;
            mine = *turn;
        });
        mine
    }
}

/// Everything the window shows, shared with the server.
#[derive(Default)]
pub struct Transfers {
    list: Mutex<Vec<Arc<Transfer>>>,
    last_seen: Mutex<Option<Instant>>,
}

impl Transfers {
    pub fn all(&self) -> Vec<Arc<Transfer>> {
        self.list.lock().unwrap().clone()
    }

    /// The latest transfer with this id, since a file can be sent twice.
    pub fn find(&self, id: &str) -> Option<Arc<Transfer>> {
        let list = self.list.lock().unwrap();
        list.iter().rev().find(|t| t.id == id).cloned()
    }

    /// Returns the unfinished transfer with this id, or adds a new one.
    pub fn resume_or_add(&self, new: Transfer) -> Arc<Transfer> {
        let mut list = self.list.lock().unwrap();
        let latest = list.iter().rev().find(|t| t.id == new.id);
        if let Some(existing) = latest
            && existing.status() == Status::Receiving
        {
            return existing.clone();
        }
        let added = Arc::new(new);
        list.push(added.clone());
        added
    }

    pub fn clear_finished(&self) {
        let mut list = self.list.lock().unwrap();
        list.retain(|t| t.status() == Status::Receiving);
    }

    pub fn phone_seen(&self) {
        *self.last_seen.lock().unwrap() = Some(Instant::now());
    }

    pub fn phone_connected(&self) -> bool {
        let last_seen = *self.last_seen.lock().unwrap();
        last_seen.is_some_and(|seen| seen.elapsed() < PHONE_TIMEOUT)
    }
}
