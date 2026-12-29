//! One instance of the tray and one of the window: an exclusive lock on a file in `control\`
//! (`File::try_lock`, released by the OS when the process ends, also on a crash). A second start of
//! the window leaves a request file that the running window picks up to come to the front.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

/// Held for the lifetime of the process.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
    pub path: PathBuf,
}

impl InstanceLock {
    /// The lock, or `None` when another process holds it (or the file cannot be opened).
    pub fn try_acquire(path: &Path) -> Option<InstanceLock> {
        if let Some(d) = path.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .ok()?;
        file.try_lock().ok()?;
        Some(InstanceLock {
            _file: file,
            path: path.to_path_buf(),
        })
    }
}

/// Ask the running window to come to the front.
pub fn request_show(path: &Path) -> std::io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, b"show")
}

/// Whether a show request is pending (it is consumed).
pub fn take_show_request(path: &Path) -> bool {
    path.is_file() && std::fs::remove_file(path).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_fails_until_the_first_is_dropped() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("control").join("tray.lock");
        let a = InstanceLock::try_acquire(&p).expect("first lock");
        assert!(InstanceLock::try_acquire(&p).is_none());
        drop(a);
        assert!(InstanceLock::try_acquire(&p).is_some());
    }

    #[test]
    fn show_request_is_consumed_once() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("c").join("show.request");
        assert!(!take_show_request(&p));
        request_show(&p).unwrap();
        assert!(take_show_request(&p));
        assert!(!take_show_request(&p));
    }
}
