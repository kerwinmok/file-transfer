use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Unfinished uploads nobody came back to are removed after this long.
const KEEP_PARTIAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_NAME_LEN: usize = 180;

/// The folder uploads end up in. Unfinished ones wait in a subfolder, so a
/// file only shows up under its real name once all of it has arrived.
pub struct Store {
    folder: PathBuf,
    partial: PathBuf,
}

impl Store {
    pub fn open(folder: PathBuf) -> io::Result<Self> {
        let partial = folder.join(".partial");
        fs::create_dir_all(&partial)?;
        let store = Self { folder, partial };
        store.remove_stale();
        Ok(store)
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn free_space(&self) -> io::Result<u64> {
        fs4::available_space(&self.folder)
    }

    fn partial_path(&self, id: &str) -> PathBuf {
        self.partial.join(format!("{id}.part"))
    }

    /// Opens an unfinished upload for adding to, along with its length so far.
    pub fn open_partial(&self, id: &str) -> io::Result<(File, u64)> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.partial_path(id))?;
        let len = file.metadata()?.len();
        Ok((file, len))
    }

    pub fn discard(&self, id: &str) -> io::Result<()> {
        match fs::remove_file(self.partial_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// Moves a complete upload to its real name without replacing anything.
    pub fn finish(&self, id: &str, name: &str, modified_ms: u64) -> io::Result<PathBuf> {
        let partial = self.partial_path(id);
        if modified_ms > 0 {
            let modified = UNIX_EPOCH + Duration::from_millis(modified_ms);
            // the original date is nice to have, not worth failing over
            let _ = OpenOptions::new()
                .write(true)
                .open(&partial)
                .and_then(|file| file.set_modified(modified));
        }
        let target = self.reserve(&clean_name(name))?;
        if let Err(e) = fs::rename(&partial, &target) {
            let _ = fs::remove_file(&target);
            return Err(e);
        }
        Ok(target)
    }

    /// Claims a free name by creating an empty file, adding (1), (2) and so on.
    fn reserve(&self, name: &str) -> io::Result<PathBuf> {
        let (stem, extension) = split_extension(name);
        let mut number = 0;
        loop {
            let target = self.folder.join(match number {
                0 => name.to_string(),
                n => format!("{stem} ({n}){extension}"),
            });
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
            {
                Ok(_) => return Ok(target),
                // windows reports a folder with this name as access denied
                Err(_) if target.exists() => number += 1,
                Err(e) => return Err(e),
            }
        }
    }

    fn remove_stale(&self) {
        let Ok(entries) = fs::read_dir(&self.partial) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_partial = path.extension().is_some_and(|e| e == "part");
            let age = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| SystemTime::now().duration_since(modified).ok());
            if is_partial && age.is_some_and(|age| age > KEEP_PARTIAL) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Turns whatever name the phone sent into one that is safe to create here.
fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let safe = safe.trim().trim_end_matches(['.', ' ']);

    let (stem, extension) = split_extension(safe);
    let extension: String = extension.chars().take(20).collect();
    let stem: String = stem
        .chars()
        .take(MAX_NAME_LEN - extension.chars().count())
        .collect();
    if stem.is_empty() {
        return "file".into();
    }
    if is_reserved(&stem) {
        return format!("_{stem}{extension}");
    }
    format!("{stem}{extension}")
}

/// Device names windows won't allow as a file name, whatever the extension.
fn is_reserved(stem: &str) -> bool {
    let first = stem.split('.').next().unwrap_or_default().trim_end();
    let upper = first.to_uppercase();
    let numbered = |prefix: &str| {
        upper
            .strip_prefix(prefix)
            .is_some_and(|n| n.chars().count() == 1 && "123456789¹²³".contains(n))
    };
    matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT")
}
