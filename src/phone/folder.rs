use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use super::{Camera, Entry, Finder};
use crate::photo::{Details, Taken};

/// A folder that acts like a phone on a cable, for trying things out without
/// one. It counts as plugged in while the folder is there.
pub struct PretendPhone(pub PathBuf);

impl Finder for PretendPhone {
    fn find(&mut self) -> Option<String> {
        self.0.is_dir().then(|| self.0.display().to_string())
    }

    fn open(&self, _key: &str) -> io::Result<Box<dyn Camera>> {
        Ok(Box::new(Self(self.0.clone())))
    }
}

impl Camera for PretendPhone {
    fn name(&self) -> String {
        "Pretend iPhone".into()
    }

    fn root(&self) -> String {
        self.0.display().to_string()
    }

    fn children(&self, folder: &str) -> io::Result<Vec<String>> {
        fs::read_dir(folder)?
            .map(|entry| Ok(entry?.path().display().to_string()))
            .collect()
    }

    fn describe(&self, id: &str) -> io::Result<Entry> {
        let path = PathBuf::from(id);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let about = path.metadata()?;
        if about.is_dir() {
            return Ok(Entry::Folder(name));
        }
        let modified = about.modified()?.duration_since(UNIX_EPOCH);
        let modified = modified.map_err(io::Error::other)?;
        Ok(Entry::File(Details {
            name,
            size: about.len(),
            taken: Some(Taken::from_seconds(modified.as_secs() as i64)),
            modified_ms: modified.as_millis() as u64,
        }))
    }

    fn thumbnail(&self, id: &str) -> io::Result<Vec<u8>> {
        fs::read(id)
    }

    fn read(&self, id: &str) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(File::open(id)?))
    }
}
