use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::PathBuf;

use sha2::{Digest, Sha256};

use crate::photo::Photo;
use crate::settings;

/// Remembers which photos were saved from a cable before, so the new ones are
/// easy to find. It only holds fingerprints, one on each line.
pub struct SavedPhotos {
    file: Option<PathBuf>,
    known: HashSet<String>,
}

impl SavedPhotos {
    pub fn load() -> Self {
        Self::load_from(settings::folder().map(|folder| folder.join("saved-photos.txt")))
    }

    pub fn load_from(file: Option<PathBuf>) -> Self {
        let text = file.as_ref().and_then(|file| fs::read_to_string(file).ok());
        let text = text.unwrap_or_default();
        Self {
            known: text.lines().map(str::to_string).collect(),
            file,
        }
    }

    pub fn contains(&self, photo: &Photo) -> bool {
        self.known.contains(&fingerprint(photo))
    }

    pub fn add(&mut self, photo: &Photo) -> io::Result<()> {
        let print = fingerprint(photo);
        if self.known.contains(&print) {
            return Ok(());
        }
        let file = self.file.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut list = OpenOptions::new().create(true).append(true).open(file)?;
        list.write_all(format!("{print}\n").as_bytes())?;
        self.known.insert(print);
        Ok(())
    }
}

/// Stays the same between connections, unlike the phone's own id.
pub fn fingerprint(photo: &Photo) -> String {
    let day = photo.day.map(|d| (d.year, d.month, d.day));
    let text = serde_json::json!([photo.name, photo.size, day, photo.seconds]);
    let hash = Sha256::digest(text.to_string().as_bytes());
    hash[..16].iter().map(|b| format!("{b:02x}")).collect()
}
