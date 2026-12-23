use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::storage::Store;

/// What's remembered between launches.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// The folder picked by hand, if any.
    folder: Option<PathBuf>,
    /// Folders used before that still have unfinished uploads to clean up.
    previous: Vec<PathBuf>,
}

/// Where the app keeps what it remembers.
pub fn folder() -> Option<PathBuf> {
    // trying things out while developing shouldn't change the real settings
    let name = if cfg!(debug_assertions) {
        "File Transfer (dev)"
    } else {
        "File Transfer"
    };
    dirs::config_dir().map(|dir| dir.join(name))
}

pub struct Settings {
    file: Option<PathBuf>,
    saved: Saved,
}

impl Settings {
    pub fn load() -> Self {
        Self::load_from(folder().map(|folder| folder.join("settings.json")))
    }

    /// Missing or damaged settings count as not having any.
    fn load_from(file: Option<PathBuf>) -> Self {
        let saved = file
            .as_ref()
            .and_then(|file| fs::read(file).ok())
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self { file, saved }
    }

    pub fn folder(&self) -> Option<&Path> {
        self.saved.folder.as_deref()
    }

    /// Remembers a new folder, and the old one if it has unfinished uploads.
    pub fn change_folder(&mut self, new: PathBuf, old: &Store) -> io::Result<()> {
        self.saved.previous.retain(|previous| *previous != new);
        if old.has_partials() && !self.saved.previous.iter().any(|p| p == old.folder()) {
            self.saved.previous.push(old.folder().into());
        }
        self.saved.folder = Some(new);
        self.save()
    }

    /// Removes old unfinished uploads from folders that aren't used anymore.
    pub fn clean_up_previous(&mut self) {
        let before = self.saved.previous.len();
        self.saved.previous.retain(|folder| {
            folder.is_dir() && Store::open(folder.clone()).is_ok_and(|store| store.has_partials())
        });
        if self.saved.previous.len() != before {
            // it's tried again next time if this doesn't work
            let _ = self.save();
        }
    }

    fn save(&self) -> io::Result<()> {
        let file = self.file.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::write(file, serde_json::to_vec_pretty(&self.saved)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_the_folder_and_cleans_up_old_ones() {
        let dir = tempfile::tempdir().unwrap();
        let file = Some(dir.path().join("config/settings.json"));
        let (old, new) = (dir.path().join("old"), dir.path().join("new"));

        let mut settings = Settings::load_from(file.clone());
        assert_eq!(settings.folder(), None);
        let store = Store::open(old.clone()).unwrap();
        store.open_partial("a").unwrap();
        settings.change_folder(new.clone(), &store).unwrap();

        let mut settings = Settings::load_from(file.clone());
        assert_eq!(settings.folder(), Some(new.as_path()));
        settings.clean_up_previous();
        assert_eq!(settings.saved.previous, [old]);
        store.discard("a").unwrap();
        settings.clean_up_previous();
        assert!(Settings::load_from(file).saved.previous.is_empty());
    }

    #[test]
    fn ignores_damaged_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("settings.json");
        fs::write(&file, "{ not json").unwrap();
        assert_eq!(Settings::load_from(Some(file)).folder(), None);
    }
}
