use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Unfinished uploads nobody came back to are removed after this long.
const KEEP_PARTIAL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const MAX_NAME_LEN: usize = 180;

/// The folder uploads end up in. Unfinished ones wait in a subfolder, so a
/// file only shows up under its real name once all of it has arrived.
pub struct Store {
    folder: PathBuf,
    partial: PathBuf,
    /// Held while the subfolder is made or removed, since it only exists
    /// while there's something in it.
    subfolder: Mutex<()>,
}

impl Store {
    pub fn open(folder: PathBuf) -> io::Result<Self> {
        let partial = folder.join(".partial");
        // making the subfolder also checks that files can be saved here
        fs::create_dir_all(&partial)?;
        let store = Self {
            folder,
            partial,
            subfolder: Mutex::new(()),
        };
        store.remove_stale();
        store.remove_empty_subfolder();
        Ok(store)
    }

    /// Whether any unfinished uploads are waiting in this folder.
    pub fn has_partials(&self) -> bool {
        self.partial.exists()
    }

    fn remove_empty_subfolder(&self) {
        let _changing = self.subfolder.lock().unwrap();
        // fails when something is in there, which is the point
        let _ = fs::remove_dir(&self.partial);
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn free_space(&self) -> io::Result<u64> {
        fs4::available_space(&self.folder)
    }

    pub fn partial_path(&self, id: &str) -> PathBuf {
        self.partial.join(format!("{id}.part"))
    }

    /// How much of an unfinished upload is already here.
    pub fn partial_len(&self, id: &str) -> u64 {
        fs::metadata(self.partial_path(id)).map_or(0, |partial| partial.len())
    }

    /// Opens an unfinished upload for adding to, along with its length so far.
    pub fn open_partial(&self, id: &str) -> io::Result<(File, u64)> {
        let _changing = self.subfolder.lock().unwrap();
        fs::create_dir_all(&self.partial)?;
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.partial_path(id))?;
        let len = file.metadata()?.len();
        Ok((file, len))
    }

    pub fn discard(&self, id: &str) -> io::Result<()> {
        match fs::remove_file(self.partial_path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.remove_empty_subfolder();
        Ok(())
    }

    /// Moves a complete upload to its real name without replacing anything.
    pub fn finish(&self, id: &str, name: &str, modified_ms: u64) -> io::Result<PathBuf> {
        self.finish_in(&self.folder, id, name, modified_ms)
    }

    /// Like `finish`, but into a folder inside this one, made when needed.
    pub fn finish_in_subfolder(
        &self,
        subfolder: &str,
        id: &str,
        name: &str,
        modified_ms: u64,
    ) -> io::Result<PathBuf> {
        let folder = self.folder.join(clean_name(subfolder));
        fs::create_dir_all(&folder)?;
        self.finish_in(&folder, id, name, modified_ms)
    }

    fn finish_in(
        &self,
        folder: &Path,
        id: &str,
        name: &str,
        modified_ms: u64,
    ) -> io::Result<PathBuf> {
        let partial = self.partial_path(id);
        if modified_ms > 0 {
            let modified = UNIX_EPOCH + Duration::from_millis(modified_ms);
            // the original date is nice to have, not worth failing over
            let _ = OpenOptions::new()
                .write(true)
                .open(&partial)
                .and_then(|file| file.set_modified(modified));
        }
        let target = reserve(folder, &clean_name(name))?;
        if let Err(e) = fs::rename(&partial, &target) {
            let _ = fs::remove_file(&target);
            return Err(e);
        }
        self.remove_empty_subfolder();
        Ok(target)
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

/// Claims a free name by creating an empty file, adding (1), (2) and so on.
fn reserve(folder: &Path, name: &str) -> io::Result<PathBuf> {
    let (stem, extension) = split_extension(name);
    let mut number = 0;
    loop {
        let target = folder.join(match number {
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

fn split_extension(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

/// Turns whatever name the phone sent into one that is safe to create here.
pub fn clean_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let safe: String = base
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if c.is_control() || is_invisible(c) => '_',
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

/// Characters that can make a name look different from what it is, such as
/// showing "gpj.exe" as "exe.jpg".
fn is_invisible(c: char) -> bool {
    matches!(c, '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn cleans_names() {
        assert_eq!(clean_name("IMG_0001.JPG"), "IMG_0001.JPG");
        assert_eq!(clean_name("../../evil.exe"), "evil.exe");
        assert_eq!(clean_name("C:\\Windows\\win.ini"), "win.ini");
        assert_eq!(clean_name("notes.txt:hidden"), "notes.txt_hidden");
        assert_eq!(clean_name("what?.pdf. . "), "what_.pdf");
        assert_eq!(clean_name("photo\u{202e}gpj.exe"), "photo_gpj.exe");
        assert_eq!(clean_name(".."), "file");
        assert_eq!(clean_name(""), "file");
        assert_eq!(clean_name("con.txt"), "_con.txt");
        assert_eq!(clean_name("com1"), "_com1");
        assert_eq!(clean_name("照片 🎉.png"), "照片 🎉.png");
        let long = clean_name(&format!("{}.mp4", "a".repeat(500)));
        assert_eq!(long.len(), MAX_NAME_LEN);
        assert!(long.ends_with(".mp4"));
    }

    #[test]
    fn never_replaces_an_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        fs::create_dir(dir.path().join("a (1).tar")).unwrap();
        for (id, text) in [("one", "first"), ("two", "second")] {
            let (mut file, len) = store.open_partial(id).unwrap();
            assert_eq!(len, 0);
            file.write_all(text.as_bytes()).unwrap();
            drop(file);
            store.finish(id, "a.tar", 1_600_000_000_000).unwrap();
        }
        let read = |name| fs::read_to_string(dir.path().join(name)).unwrap();
        assert_eq!(read("a.tar"), "first");
        assert_eq!(read("a (2).tar"), "second");
        let modified = fs::metadata(dir.path().join("a.tar"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(modified, UNIX_EPOCH + Duration::from_secs(1_600_000_000));
    }

    #[test]
    fn only_removes_old_partials() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        let (old, _) = store.open_partial("old").unwrap();
        old.set_modified(SystemTime::now() - KEEP_PARTIAL * 2)
            .unwrap();
        store.open_partial("new").unwrap();
        drop(old);
        store.remove_stale();
        assert!(!store.partial_path("old").exists());
        assert!(store.partial_path("new").exists());
    }

    #[test]
    fn leaves_nothing_extra_in_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path().into()).unwrap();
        assert!(!store.has_partials());
        store.open_partial("one").unwrap();
        store.open_partial("two").unwrap();
        store.finish("one", "a.txt", 0).unwrap();
        assert!(store.has_partials());
        store.discard("two").unwrap();
        assert!(!store.has_partials());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
