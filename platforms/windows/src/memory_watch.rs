//! Reloads externally edited MEMORY.md on an hourly check, as on macOS.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub(crate) struct MemoryWatch {
    path: PathBuf,
    modified: Option<SystemTime>,
}

impl MemoryWatch {
    pub(crate) fn new(path: PathBuf) -> Self {
        let modified = modified_time(&path);
        Self { path, modified }
    }

    fn changed(&mut self) -> bool {
        let modified = modified_time(&self.path);
        std::mem::replace(&mut self.modified, modified) != modified
    }

    /// Runs file checks off the UI thread. Dropping the sender ends the watch.
    #[cfg(windows)]
    pub(crate) fn start(
        mut self,
        engine: std::sync::Arc<tsuzuki_core::Engine>,
    ) -> std::io::Result<std::sync::mpsc::Sender<()>> {
        use std::sync::mpsc::{self, RecvTimeoutError};
        use std::time::Duration;

        let (stop, wait) = mpsc::channel();
        std::thread::Builder::new()
            .name("tsuzuki-memory-watch".into())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) =
                    wait.recv_timeout(Duration::from_secs(60 * 60))
                {
                    if self.changed() {
                        engine.reload_memory();
                    }
                }
            })?;
        Ok(stop)
    }
}

fn modified_time(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, FileTimes, OpenOptions};
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn hourly_check_detects_creation_edit_and_deletion_once_each() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("MEMORY.md");
        let mut watch = MemoryWatch::new(path.clone());
        assert!(!watch.changed());

        fs::write(&path, "First").unwrap();
        let modified = |seconds| {
            OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap()
                .set_times(FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(seconds)))
                .unwrap();
        };
        modified(1_000_000_000);
        assert!(watch.changed());
        assert!(!watch.changed());

        fs::write(&path, "Revised").unwrap();
        modified(1_000_000_060);
        assert!(watch.changed());
        assert!(!watch.changed());

        fs::remove_file(path).unwrap();
        assert!(watch.changed());
        assert!(!watch.changed());
    }
}
