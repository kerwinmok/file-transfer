use std::io;
use std::path::Path;

/// Endings of files that can run something when opened.
const PROGRAMS: &[&str] = &[
    "appinstaller",
    "application",
    "appx",
    "bat",
    "chm",
    "cmd",
    "com",
    "cpl",
    "docm",
    "dll",
    "exe",
    "gadget",
    "hta",
    "img",
    "inf",
    "iso",
    "jar",
    "js",
    "jse",
    "lnk",
    "msc",
    "msi",
    "msix",
    "msp",
    "one",
    "pif",
    "pptm",
    "ps1",
    "psm1",
    "py",
    "pyw",
    "rdp",
    "reg",
    "scf",
    "scr",
    "sct",
    "sh",
    "sys",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vhd",
    "vhdx",
    "wsf",
    "wsh",
    "xll",
    "xlsm",
];

const ERROR_VIRUS_INFECTED: i32 = 225;
const ERROR_VIRUS_DELETED: i32 = 226;

/// Whether opening a file with this name could run something.
pub fn is_program(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ending)| PROGRAMS.contains(&ending.to_lowercase().as_str()))
}

/// Explains why a file couldn't be saved.
pub fn explain(error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(ERROR_VIRUS_INFECTED | ERROR_VIRUS_DELETED) => {
            "Windows blocked this file because it looks like a virus".into()
        }
        _ => format!("the pc could not save the file: {error}"),
    }
}

/// Does what browsers do with a download: has the antivirus look at it, then
/// marks it as coming from the internet so windows is careful opening it.
#[cfg(windows)]
pub fn check(path: &Path) -> io::Result<()> {
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{AttachmentServices, IAttachmentExecute};
    use windows::core::HSTRING;

    // SAFETY: com is set up on this thread first, and everything using it is
    // gone before it's shut down again
    let checked = unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let checked = (|| {
            let attachment: IAttachmentExecute =
                CoCreateInstance(&AttachmentServices, None, CLSCTX_INPROC_SERVER)?;
            attachment.SetLocalPath(&HSTRING::from(path))?;
            attachment.SetSource(&HSTRING::from("about:internet"))?;
            attachment.Save()
        })();
        CoUninitialize();
        checked
    };
    checked.map_err(|e| {
        const INET_E_SECURITY_PROBLEM: u32 = 0x800C_000E;
        const E_FAIL: u32 = 0x8000_4005;
        match e.code().0 as u32 {
            // what it says when the antivirus found something
            E_FAIL => io::Error::from_raw_os_error(ERROR_VIRUS_INFECTED),
            INET_E_SECURITY_PROBLEM => {
                io::Error::other("this pc's security settings don't allow this kind of file")
            }
            // windows errors are wrapped as 0x8007xxxx
            code if code >> 16 == 0x8007 => io::Error::from_raw_os_error((code & 0xffff) as i32),
            _ => io::Error::other(e),
        }
    })?;
    match path.metadata() {
        // some antiviruses take the file away without reporting anything
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Err(io::Error::from_raw_os_error(ERROR_VIRUS_DELETED))
        }
        other => other.map(|_| ()),
    }
}

#[cfg(not(windows))]
pub fn check(_path: &Path) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_programs() {
        for name in ["setup.exe", "photo.jpg.EXE", "run.Ps1", "a.lnk"] {
            assert!(is_program(name), "{name}");
        }
        for name in ["photo.jpg", "movie.mov", "notes", "exe", "report.pdf"] {
            assert!(!is_program(name), "{name}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn marks_checked_files_as_downloaded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.part");
        std::fs::write(&path, "hello").unwrap();
        check(&path).unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello");
        let mark = dir.path().join("a.part:Zone.Identifier");
        assert!(std::fs::read_to_string(mark).unwrap().contains("ZoneId=3"));
    }
}
