use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::storage::Store;

/// The phone checks in every few seconds, so this long without a word means it left.
const PHONE_TIMEOUT: Duration = Duration::from_secs(12);
/// A transfer that hasn't grown for this long is shown as paused.
const PAUSED_AFTER: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// Offered by the phone. Nothing is received until it's accepted here.
    Waiting,
    Receiving,
    /// All of it arrived and the antivirus is looking at it.
    Checking,
    Done(PathBuf),
    Declined,
    Cancelled,
    Failed(String),
}

impl Status {
    /// Whether something still has to happen.
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Waiting | Self::Receiving | Self::Checking)
    }
}

/// What the phone says about a file it wants to send.
pub struct Offer {
    pub id: String,
    /// Random id of the phone's browser.
    pub device: String,
    pub name: String,
    pub size: u64,
    pub modified_ms: u64,
}

/// One file on its way from the phone.
pub struct Transfer {
    pub offer: Offer,
    /// Where it's saved, decided once it's accepted. Picking another folder
    /// after that doesn't affect it.
    pub store: OnceLock<Arc<Store>>,
    received: AtomicU64,
    updated: Mutex<Instant>,
    status: Mutex<Status>,
    /// Held while writing, so two requests never write to the same file.
    pub writing: tokio::sync::Mutex<()>,
    /// Goes up with every request, telling older ones to give up.
    pub turn: watch::Sender<u64>,
}

impl Transfer {
    fn new(offer: Offer) -> Self {
        Self {
            offer,
            store: OnceLock::new(),
            received: AtomicU64::new(0),
            updated: Mutex::new(Instant::now()),
            status: Mutex::new(Status::Waiting),
            writing: tokio::sync::Mutex::new(()),
            turn: watch::Sender::new(0),
        }
    }

    pub fn received(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }

    pub fn set_received(&self, received: u64) {
        self.received.store(received, Ordering::Relaxed);
        *self.updated.lock().unwrap() = Instant::now();
    }

    /// Whether data is arriving or being checked right now.
    pub fn is_moving(&self) -> bool {
        match self.status() {
            Status::Receiving => self.updated.lock().unwrap().elapsed() < PAUSED_AFTER,
            Status::Checking => true,
            _ => false,
        }
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    pub fn set_status(&self, status: Status) {
        *self.status.lock().unwrap() = status;
    }

    /// Moves on to the next status, unless something else got there first.
    pub fn advance(&self, from: Status, to: Status) -> bool {
        let mut status = self.status.lock().unwrap();
        let expected = *status == from;
        if expected {
            *status = to;
        }
        expected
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

    pub fn len(&self) -> usize {
        self.list.lock().unwrap().len()
    }

    /// The latest transfer with this id, since a file can be sent twice.
    /// Phones only get to see their own.
    pub fn find(&self, id: &str, device: &str) -> Option<Arc<Transfer>> {
        let list = self.list.lock().unwrap();
        list.iter()
            .rev()
            .find(|t| t.offer.id == id && t.offer.device == device)
            .cloned()
    }

    /// Returns the unfinished transfer for this file, or adds a new one.
    pub fn resume_or_add(&self, offer: Offer) -> Arc<Transfer> {
        let mut list = self.list.lock().unwrap();
        let latest = list.iter().rev().find(|t| t.offer.id == offer.id);
        if let Some(existing) = latest
            && existing.status().is_open()
        {
            return existing.clone();
        }
        let added = Arc::new(Transfer::new(offer));
        list.push(added.clone());
        added
    }

    pub fn any_moving(&self) -> bool {
        self.list.lock().unwrap().iter().any(|t| t.is_moving())
    }

    pub fn clear_finished(&self) {
        let mut list = self.list.lock().unwrap();
        list.retain(|t| t.status().is_open());
    }

    pub fn phone_seen(&self) {
        *self.last_seen.lock().unwrap() = Some(Instant::now());
    }

    pub fn phone_connected(&self) -> bool {
        let last_seen = *self.last_seen.lock().unwrap();
        last_seen.is_some_and(|seen| seen.elapsed() < PHONE_TIMEOUT)
    }
}
