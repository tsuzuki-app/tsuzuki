//! Deletes the request logs that older versions saved. This version saves none.

use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::fs;
use std::path::{Path, PathBuf};

const STAMP_FORMAT: &str = "%Y%m%d_%H%M%S";
/// The length of `YYYYMMDD_HHMMSS`.
const STAMP_LEN: usize = 15;
/// When the folder of a log was made, from its name, or None for any other name. Only folders
/// named like `20261128_062315_001` are ever deleted, so that a folder the user put there is safe.
fn log_time(name: &str) -> Option<DateTime<Local>> {
    let (stamp, number) = name.split_at_checked(STAMP_LEN)?;
    let number = number.strip_prefix('_')?;
    if number.len() != 3 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let naive = NaiveDateTime::parse_from_str(stamp, STAMP_FORMAT).ok()?;
    Local.from_local_datetime(&naive).earliest()
}

fn log_dirs(logs_dir: &Path) -> Vec<(PathBuf, DateTime<Local>)> {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let time = log_time(&entry.file_name().to_string_lossy())?;
            Some((entry.path(), time))
        })
        .collect()
}

/// Deletes every log. Returns how many folders were deleted, or the first error.
pub(crate) fn clear(logs_dir: &Path) -> Result<usize, String> {
    let mut deleted = 0;
    for (path, _) in log_dirs(logs_dir) {
        fs::remove_dir_all(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        deleted += 1;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_folders_named_like_logs_are_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let logs = directory.path();
        for name in [
            "20261101_000000_001",
            "20261127_000000_001",
            "mine",
            "20261101_000000",
            "20261101_000000_1234",
            "99999999_999999_001",
        ] {
            fs::create_dir(logs.join(name)).unwrap();
        }
        fs::write(logs.join("20261101_000000_002"), "a file").unwrap();

        assert_eq!(clear(logs).unwrap(), 2);
        assert!(!logs.join("20261101_000000_001").exists());
        assert!(!logs.join("20261127_000000_001").exists());
        for kept in [
            "mine",
            "20261101_000000",
            "20261101_000000_1234",
            "99999999_999999_001",
            "20261101_000000_002",
        ] {
            assert!(logs.join(kept).exists(), "{kept}");
        }
        assert_eq!(clear(&logs.join("missing")).unwrap(), 0);
    }
}
