use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::security;
use crate::storage::Store;
use crate::transfers::{Status, Transfer, Transfers};

/// Space left alone so a big upload can't fill the disk to the last byte.
pub const SPARE_SPACE: u64 = 200 * 1024 * 1024;

pub const DISK_FULL: &str = "not enough free space on the pc";

/// Everything the window and the server share.
pub struct App {
    /// Has to come with every request from the local network.
    pub key: String,
    remote: Mutex<Option<Remote>>,
    store: RwLock<Arc<Store>>,
    pub transfers: Transfers,
    /// Phones whose files are accepted without asking, until the app closes.
    trusted: Mutex<HashSet<String>>,
    to_check: mpsc::Sender<Arc<Transfer>>,
    /// Set while photos are copied from a phone on a cable.
    pub copying: AtomicBool,
}

/// Access from outside the local network, while that's turned on.
struct Remote {
    key: String,
    /// The first phone to use the key. Nobody else gets in after that.
    phone: Option<String>,
    last_used: Instant,
}

#[derive(Debug, PartialEq)]
pub enum Refused {
    WrongKey,
    OtherPhone,
}

impl App {
    pub fn new(store: Store) -> Self {
        let (to_check, waiting) = mpsc::channel::<Arc<Transfer>>();
        thread::spawn(move || waiting.iter().for_each(|t| check_and_save(&t)));
        Self {
            key: random_key(),
            remote: Mutex::default(),
            store: RwLock::new(Arc::new(store)),
            transfers: Transfers::default(),
            trusted: Mutex::default(),
            to_check,
            copying: AtomicBool::new(false),
        }
    }

    /// Whether files are arriving, whichever way.
    pub fn is_busy(&self) -> bool {
        self.transfers.any_moving() || self.copying.load(Ordering::Relaxed)
    }

    /// Where newly accepted files are saved.
    pub fn store(&self) -> Arc<Store> {
        self.store.read().unwrap().clone()
    }

    pub fn set_store(&self, store: Store) {
        *self.store.write().unwrap() = Arc::new(store);
    }

    /// Lets the phone start sending a file it offered.
    pub fn accept(&self, transfer: &Arc<Transfer>) {
        let (id, size) = (&transfer.offer.id, transfer.offer.size);
        let store = self.store();
        let received = store.partial_len(id);
        let needed = size.saturating_sub(received);
        let full = needed > 0
            && store
                .free_space()
                .is_ok_and(|free| free < needed.saturating_add(SPARE_SPACE));
        if full {
            transfer.advance(Status::Waiting, Status::Failed(DISK_FULL.into()));
            return;
        }
        if size == 0
            && let Err(e) = store.open_partial(id)
        {
            transfer.advance(Status::Waiting, Status::Failed(security::explain(&e)));
            return;
        }
        if transfer.store.set(store).is_ok() {
            transfer.set_received(received);
            transfer.advance(Status::Waiting, Status::Receiving);
            self.finish_if_complete(transfer);
        }
    }

    pub fn decline(&self, transfer: &Transfer) {
        if transfer.advance(Status::Waiting, Status::Declined) {
            // there can be a part of it from before the app was restarted
            let _ = self.store().discard(&transfer.offer.id);
        }
    }

    pub fn trust(&self, device: &str) {
        self.trusted.lock().unwrap().insert(device.into());
    }

    /// Whether a new offer can skip the question. Programs never do.
    pub fn is_welcome(&self, transfer: &Transfer) -> bool {
        !security::is_program(&transfer.offer.name)
            && self
                .trusted
                .lock()
                .unwrap()
                .contains(&transfer.offer.device)
    }

    /// Has a file checked and saved in the background once all of it is here.
    pub fn finish_if_complete(&self, transfer: &Arc<Transfer>) {
        if transfer.received() == transfer.offer.size
            && transfer.advance(Status::Receiving, Status::Checking)
        {
            let _ = self.to_check.send(transfer.clone());
        }
    }

    /// Makes a new key for phones outside the local network.
    pub fn open_remote(&self) -> String {
        let key = random_key();
        *self.remote.lock().unwrap() = Some(Remote {
            key: key.clone(),
            phone: None,
            last_used: Instant::now(),
        });
        key
    }

    /// Stops accepting this key. A newer one stays valid.
    pub fn close_remote(&self, key: &str) {
        let mut remote = self.remote.lock().unwrap();
        if remote.as_ref().is_some_and(|remote| remote.key == key) {
            *remote = None;
        }
    }

    /// Checks a request from outside and ties the key to the first phone.
    pub fn check_remote(&self, key: &str, device: &str, sending: bool) -> Result<(), Refused> {
        let mut remote = self.remote.lock().unwrap();
        let remote = remote
            .as_mut()
            .filter(|remote| same(key, &remote.key))
            .ok_or(Refused::WrongKey)?;
        if remote.phone.get_or_insert_with(|| device.into()) != device {
            return Err(Refused::OtherPhone);
        }
        if sending {
            remote.last_used = Instant::now();
        }
        Ok(())
    }

    /// How long ago something was last sent from outside.
    pub fn remote_idle(&self) -> Duration {
        let remote = self.remote.lock().unwrap();
        remote
            .as_ref()
            .map_or(Duration::MAX, |remote| remote.last_used.elapsed())
    }
}

fn check_and_save(transfer: &Transfer) {
    let Some(store) = transfer.store.get() else {
        return;
    };
    let offer = &transfer.offer;
    let saved = security::check(&store.partial_path(&offer.id))
        .and_then(|()| store.finish(&offer.id, &offer.name, offer.modified_ms));
    transfer.set_status(match saved {
        Ok(path) => Status::Done(path),
        Err(e) => {
            // sending the same thing again wouldn't go any better
            let _ = store.discard(&offer.id);
            Status::Failed(security::explain(&e))
        }
    });
}

fn random_key() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("system random numbers are available");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Compares without giving away how much of the key was right.
pub fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_key_only_works_for_the_first_phone() {
        let dir = tempfile::tempdir().unwrap();
        let app = App::new(Store::open(dir.path().into()).unwrap());
        assert_eq!(app.check_remote("", "a", false), Err(Refused::WrongKey));
        let key = app.open_remote();
        assert_eq!(
            app.check_remote(&app.key, "a", false),
            Err(Refused::WrongKey)
        );
        assert_eq!(app.check_remote(&key, "a", false), Ok(()));
        assert_eq!(app.check_remote(&key, "b", false), Err(Refused::OtherPhone));
        assert_eq!(app.check_remote(&key, "a", true), Ok(()));

        let newer = app.open_remote();
        app.close_remote(&key);
        assert_eq!(app.check_remote(&key, "a", false), Err(Refused::WrongKey));
        assert_eq!(app.check_remote(&newer, "b", false), Ok(()));
        app.close_remote(&newer);
        assert_eq!(app.check_remote(&newer, "b", false), Err(Refused::WrongKey));
    }
}
