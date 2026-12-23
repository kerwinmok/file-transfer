//! Reads photos from a phone on a cable. Everything that talks to the phone
//! happens on one thread, because phones answer one question at a time.

#[cfg(any(test, debug_assertions))]
mod folder;
#[cfg(windows)]
mod portable;

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use eframe::egui::{Color32, ColorImage};
use image::{DynamicImage, ImageDecoder, ImageReader};

use crate::app::{App, DISK_FULL, SPARE_SPACE};
use crate::photo::{Details, Photo};
use crate::saved::{SavedPhotos, fingerprint};
use crate::storage::Store;

const LOOK_AGAIN: Duration = Duration::from_secs(2);
const THUMBNAIL_SIZE: u32 = 256;
const COPY_BUFFER: usize = 1024 * 1024;
/// How deep folders are followed, in case a phone lists one inside itself.
const MAX_DEPTH: usize = 8;

/// Something with photos on it that can be plugged in.
pub trait Finder {
    /// The phone that's connected right now, if any.
    fn find(&mut self) -> Option<String>;
    fn open(&self, key: &str) -> io::Result<Box<dyn Camera>>;
}

/// A connected phone. None of this can change anything on it.
pub trait Camera {
    fn name(&self) -> String;
    fn root(&self) -> String;
    fn children(&self, folder: &str) -> io::Result<Vec<String>>;
    fn describe(&self, id: &str) -> io::Result<Entry>;
    fn thumbnail(&self, id: &str) -> io::Result<Vec<u8>>;
    fn read(&self, id: &str) -> io::Result<Box<dyn Read>>;
}

pub enum Entry {
    Folder(String),
    File(Details),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    NoPhone,
    /// Connected, but it doesn't show any photos, usually because it's locked.
    Locked,
    Reading,
    Ready,
    Problem(String),
}

/// Photos to copy to this pc.
pub struct Job {
    pub files: Vec<Arc<Photo>>,
    pub store: Arc<Store>,
    pub by_month: bool,
}

#[derive(Clone, Default)]
pub struct Progress {
    pub files_done: usize,
    pub files: usize,
    pub bytes_done: u64,
    pub bytes: u64,
}

#[derive(Clone, Debug)]
pub struct Outcome {
    pub saved: usize,
    pub total: usize,
    pub cancelled: bool,
    /// The name and what went wrong, for every file that didn't make it.
    pub failed: Vec<(String, String)>,
    pub folder: PathBuf,
}

pub struct Shared {
    pub status: Status,
    pub name: String,
    pub photos: Vec<Arc<Photo>>,
    /// Goes up when the list of photos changes.
    pub version: u64,
    /// Goes up when it's a new connection, and ids mean something else.
    pub connection: u64,
    /// Files the phone listed but didn't say anything about.
    pub unreadable: usize,
    /// What's on screen without a picture yet.
    pub wanted: Vec<Arc<Photo>>,
    /// Finished pictures by id. None if the phone doesn't have one.
    pub thumbnails: Vec<(String, Option<ColorImage>)>,
    pub progress: Option<Progress>,
    pub outcome: Option<Outcome>,
    active: bool,
    reload: bool,
    cancel: bool,
    job: Option<Job>,
}

/// The window's side of it.
#[derive(Clone)]
pub struct Phone {
    shared: Arc<(Mutex<Shared>, Condvar)>,
}

impl Phone {
    /// Starts looking for a phone once the window asks for it.
    pub fn start(app: Arc<App>, redraw: impl Fn() + Send + 'static) -> Self {
        Self::start_with(app, SavedPhotos::load(), redraw, finder)
    }

    fn start_with<F: FnOnce() -> Box<dyn Finder> + Send + 'static>(
        app: Arc<App>,
        saved: SavedPhotos,
        redraw: impl Fn() + Send + 'static,
        finder: F,
    ) -> Self {
        let phone = Self {
            shared: Arc::new((
                Mutex::new(Shared {
                    status: Status::NoPhone,
                    name: String::new(),
                    photos: Vec::new(),
                    version: 0,
                    connection: 0,
                    unreadable: 0,
                    wanted: Vec::new(),
                    thumbnails: Vec::new(),
                    progress: None,
                    outcome: None,
                    active: false,
                    reload: false,
                    cancel: false,
                    job: None,
                }),
                Condvar::new(),
            )),
        };
        let mut worker = Worker {
            phone: phone.clone(),
            app,
            saved,
            redraw: Box::new(redraw),
        };
        // the finder is made on the thread that uses it
        thread::spawn(move || worker.run(finder()));
        phone
    }

    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.0.lock().unwrap()
    }

    /// Phones are left alone until the page for them is open.
    pub fn set_active(&self, active: bool) {
        let mut shared = self.lock();
        if shared.active != active {
            shared.active = active;
            self.wake();
        }
    }

    pub fn want(&self, photos: Vec<Arc<Photo>>) {
        let waiting = !photos.is_empty();
        self.lock().wanted = photos;
        if waiting {
            self.wake();
        }
    }

    pub fn reload(&self) {
        self.lock().reload = true;
        self.wake();
    }

    pub fn save(&self, job: Job) {
        let mut shared = self.lock();
        shared.outcome = None;
        shared.cancel = false;
        shared.progress = Some(Progress {
            files: job.files.len(),
            bytes: job.files.iter().map(|file| file.size).sum(),
            ..Progress::default()
        });
        shared.job = Some(job);
        self.wake();
    }

    pub fn cancel(&self) {
        self.lock().cancel = true;
    }

    fn wake(&self) {
        self.shared.1.notify_all();
    }
}

#[cfg(any(test, debug_assertions))]
fn pretend_phone() -> Option<Box<dyn Finder>> {
    let folder = std::env::var_os("FILE_TRANSFER_PHONE")?;
    Some(Box::new(folder::PretendPhone(folder.into())))
}

#[cfg(not(any(test, debug_assertions)))]
fn pretend_phone() -> Option<Box<dyn Finder>> {
    None
}

fn finder() -> Box<dyn Finder> {
    if let Some(finder) = pretend_phone() {
        return finder;
    }
    #[cfg(windows)]
    return Box::new(portable::Phones::new());
    #[cfg(not(windows))]
    Box::new(Nothing)
}

#[cfg(not(windows))]
struct Nothing;

#[cfg(not(windows))]
impl Finder for Nothing {
    fn find(&mut self) -> Option<String> {
        None
    }

    fn open(&self, _key: &str) -> io::Result<Box<dyn Camera>> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

struct Worker {
    phone: Phone,
    app: Arc<App>,
    saved: SavedPhotos,
    redraw: Box<dyn Fn() + Send>,
}

impl Worker {
    fn run(&mut self, mut finder: Box<dyn Finder>) {
        loop {
            self.wait_until_active();
            let Some(key) = finder.find() else {
                self.disconnected();
                self.drop_job();
                self.wait(LOOK_AGAIN);
                continue;
            };
            match finder.open(&key) {
                Ok(camera) => self.visit(&*camera, &mut *finder, &key),
                Err(e) => {
                    let problem = format!("Windows couldn't open the phone: {e}");
                    self.set_status(Status::Problem(problem));
                }
            }
            // a job can't be done anymore once its phone is gone
            self.drop_job();
            self.wait(Duration::from_millis(500));
        }
    }

    /// Lists the photos, then sends pictures and files until it's unplugged.
    fn visit(&mut self, camera: &dyn Camera, finder: &mut dyn Finder, key: &str) {
        {
            let mut shared = self.phone.lock();
            shared.name = camera.name();
            shared.photos.clear();
            shared.thumbnails.clear();
            shared.wanted.clear();
            shared.unreadable = 0;
            shared.reload = false;
            shared.version += 1;
            shared.connection += 1;
        }
        let connected = self.read_all(camera, finder, key);
        if !connected {
            return self.disconnected();
        }
        if self.phone.lock().photos.is_empty() {
            // the photos only show up on a new connection after unlocking
            self.set_status(Status::Locked);
            return self.wait(LOOK_AGAIN);
        }
        self.set_status(Status::Ready);
        loop {
            let job = self.phone.lock().job.take();
            if let Some(job) = job {
                self.save(job, camera, finder, key);
                continue;
            }
            if self.phone.lock().reload {
                return;
            }
            if self.next_thumbnail(camera) {
                continue;
            }
            if self.is_active() && finder.find().as_deref() != Some(key) {
                return self.disconnected();
            }
            self.wait(LOOK_AGAIN);
        }
    }

    /// Goes through all folders, the newest first. False once it's unplugged.
    fn read_all(&mut self, camera: &dyn Camera, finder: &mut dyn Finder, key: &str) -> bool {
        let mut folders = vec![(camera.root(), String::new(), 0)];
        while let Some((folder, folder_name, depth)) = folders.pop() {
            let Ok(ids) = camera.children(&folder) else {
                if finder.find().as_deref() != Some(key) {
                    return false;
                }
                self.phone.lock().unreadable += 1;
                continue;
            };
            let mut inside = Vec::new();
            for id in ids.into_iter().rev() {
                match camera.describe(&id) {
                    Ok(Entry::Folder(name)) => inside.push((id, name, depth + 1)),
                    Ok(Entry::File(details)) => {
                        if let Some(photo) = details.into_photo(id, &folder, &folder_name) {
                            self.found(photo);
                        }
                    }
                    Err(_) if finder.find().as_deref() != Some(key) => return false,
                    Err(_) => self.phone.lock().unreadable += 1,
                }
                // so there's something to look at while the rest is read
                self.next_thumbnail(camera);
                let job = self.phone.lock().job.take();
                if let Some(job) = job {
                    self.save(job, camera, finder, key);
                }
            }
            // other phones have more than photos on them
            if inside.iter().any(|(_, name, _)| is_camera_folder(name)) {
                inside.retain(|(_, name, _)| is_camera_folder(name));
            }
            inside.retain(|(.., depth)| *depth <= MAX_DEPTH);
            inside.sort_by(|a, b| a.1.cmp(&b.1));
            folders.extend(inside);
        }
        true
    }

    fn found(&self, photo: Photo) {
        if self.saved.contains(&photo) {
            photo.mark_saved();
        }
        let mut shared = self.phone.lock();
        shared.status = Status::Reading;
        shared.photos.push(Arc::new(photo));
        shared.version += 1;
        let first = shared.photos.len() == 1;
        drop(shared);
        if first {
            (self.redraw)();
        }
    }

    /// Gets one picture that's on screen. False if there's nothing to get.
    fn next_thumbnail(&self, camera: &dyn Camera) -> bool {
        let photo = {
            let mut shared = self.phone.lock();
            if shared.wanted.is_empty() {
                return false;
            }
            shared.wanted.remove(0)
        };
        let picture = camera.thumbnail(&photo.id).ok().and_then(|b| decode(&b));
        self.phone
            .lock()
            .thumbnails
            .push((photo.id.clone(), picture));
        (self.redraw)();
        true
    }

    fn save(&mut self, job: Job, camera: &dyn Camera, finder: &mut dyn Finder, key: &str) {
        self.app.copying.store(true, Ordering::Relaxed);
        let mut outcome = Outcome {
            saved: 0,
            total: job.files.len(),
            cancelled: false,
            failed: Vec::new(),
            folder: job.store.folder().into(),
        };
        let mut before = 0;
        for photo in &job.files {
            match self.save_one(photo, &job, camera, before) {
                Ok(true) => {
                    outcome.saved += 1;
                    photo.mark_saved();
                    // only the mark is missing next time if this doesn't work
                    let _ = self.saved.add(photo);
                }
                Ok(false) => {
                    outcome.cancelled = true;
                    break;
                }
                Err(e) => {
                    let gone = finder.find().as_deref() != Some(key);
                    let reason = if gone {
                        "the phone was unplugged".into()
                    } else {
                        e.to_string()
                    };
                    outcome.failed.push((photo.name.clone(), reason));
                    if gone {
                        break;
                    }
                }
            }
            before += photo.size;
            let mut shared = self.phone.lock();
            if let Some(progress) = &mut shared.progress {
                progress.files_done += 1;
                progress.bytes_done = before;
            }
        }
        self.app.copying.store(false, Ordering::Relaxed);
        self.finish(outcome);
    }

    /// Copies one file. False if it was cancelled.
    fn save_one(
        &self,
        photo: &Photo,
        job: &Job,
        camera: &dyn Camera,
        before: u64,
    ) -> io::Result<bool> {
        let store = &job.store;
        if store
            .free_space()
            .is_ok_and(|free| free < photo.size.saturating_add(SPARE_SPACE))
        {
            return Err(io::Error::other(DISK_FULL));
        }
        let id = format!("cable-{}", fingerprint(photo));
        // whatever is left from last time is started over
        store.discard(&id)?;
        let copied = self.copy(photo, &id, store, camera, before);
        if !matches!(copied, Ok(true)) {
            let _ = store.discard(&id);
            return copied;
        }
        let saved = match photo.day.filter(|_| job.by_month) {
            Some(day) => {
                store.finish_in_subfolder(&day.month_folder(), &id, &photo.name, photo.modified_ms)
            }
            None => store.finish(&id, &photo.name, photo.modified_ms),
        };
        if let Err(e) = saved {
            let _ = store.discard(&id);
            return Err(e);
        }
        Ok(true)
    }

    fn copy(
        &self,
        photo: &Photo,
        id: &str,
        store: &Store,
        camera: &dyn Camera,
        before: u64,
    ) -> io::Result<bool> {
        let mut from = camera.read(&photo.id)?;
        let (mut to, _) = store.open_partial(id)?;
        let mut buffer = vec![0; COPY_BUFFER];
        let mut copied = 0;
        loop {
            let count = from.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            to.write_all(&buffer[..count])?;
            copied += count as u64;
            let mut shared = self.phone.lock();
            if shared.cancel {
                return Ok(false);
            }
            if let Some(progress) = &mut shared.progress {
                progress.bytes_done = before + copied.min(photo.size);
            }
        }
        // iphones that convert photos on the way can stop early
        if copied == 0 || copied < photo.size {
            return Err(io::Error::other("the phone didn't send all of it"));
        }
        Ok(true)
    }

    fn finish(&self, outcome: Outcome) {
        let mut shared = self.phone.lock();
        shared.progress = None;
        shared.outcome = Some(outcome);
        shared.version += 1;
        drop(shared);
        (self.redraw)();
    }

    fn drop_job(&self) {
        let job = self.phone.lock().job.take();
        if let Some(job) = job {
            self.finish(Outcome {
                saved: 0,
                total: job.files.len(),
                cancelled: false,
                failed: vec![("Nothing was saved".into(), "the phone was unplugged".into())],
                folder: job.store.folder().into(),
            });
        }
    }

    fn disconnected(&self) {
        let mut shared = self.phone.lock();
        shared.photos.clear();
        shared.thumbnails.clear();
        shared.wanted.clear();
        shared.reload = false;
        shared.version += 1;
        drop(shared);
        self.set_status(Status::NoPhone);
    }

    fn set_status(&self, status: Status) {
        let mut shared = self.phone.lock();
        let changed = shared.status != status;
        shared.status = status;
        drop(shared);
        if changed {
            (self.redraw)();
        }
    }

    fn is_active(&self) -> bool {
        self.phone.lock().active
    }

    fn wait_until_active(&self) {
        let shared = self.phone.lock();
        let ready = self.phone.shared.1.wait_while(shared, |s| !s.active);
        drop(ready.unwrap());
    }

    /// Waits until there's something to do, but not longer than this.
    fn wait(&self, time: Duration) {
        let shared = self.phone.lock();
        let nothing = |s: &mut Shared| s.job.is_none() && s.wanted.is_empty() && !s.reload;
        let waited = self
            .phone
            .shared
            .1
            .wait_timeout_while(shared, time, nothing);
        drop(waited.unwrap());
    }
}

fn is_camera_folder(name: &str) -> bool {
    name.eq_ignore_ascii_case("DCIM")
}

/// Turns the small picture the phone keeps into one for the screen.
fn decode(bytes: &[u8]) -> Option<ColorImage> {
    let reader = ImageReader::new(io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut decoder = reader.into_decoder().ok()?;
    let turned = decoder.orientation().ok();
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    if picture.width().max(picture.height()) > THUMBNAIL_SIZE {
        picture = picture.thumbnail(THUMBNAIL_SIZE, THUMBNAIL_SIZE);
    }
    if let Some(turned) = turned {
        picture.apply_orientation(turned);
    }
    let picture = picture.into_rgb8();
    let size = [picture.width() as usize, picture.height() as usize];
    let pixels = picture
        .pixels()
        .map(|p| Color32::from_rgb(p[0], p[1], p[2]))
        .collect();
    Some(ColorImage::new(size, pixels))
}

#[cfg(test)]
mod tests;
