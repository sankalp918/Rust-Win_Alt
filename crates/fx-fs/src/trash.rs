//! Move items to the Recycle Bin (Windows) or the freedesktop Trash (Unix).

use crate::ops::OpError;
use std::path::Path;

/// Send `path` to the platform trash. Nothing is deleted permanently.
pub fn trash(path: &Path) -> Result<(), OpError> {
    #[cfg(windows)]
    {
        crate::win::recycle(path)
    }
    #[cfg(not(windows))]
    {
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".local/share"))
            })
            .ok_or_else(|| OpError::Unsupported("no home directory".into()))?;
        trash_with_data_home(path, &data_home)
    }
}

/// freedesktop.org trash: move into `data_home/Trash/files` and record
/// `data_home/Trash/info/<name>.trashinfo`. Works only on the same filesystem.
#[cfg(not(windows))]
pub fn trash_with_data_home(path: &Path, data_home: &Path) -> Result<(), OpError> {
    use fx_core::naming::unique_name;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    if !crate::ops::exists_no_follow(&path) {
        return Err(OpError::NotFound);
    }
    let files = data_home.join("Trash/files");
    let info = data_home.join("Trash/info");
    fs::create_dir_all(&files)?;
    fs::create_dir_all(&info)?;
    let wanted = path
        .file_name()
        .ok_or(OpError::Unsupported("cannot trash a root".into()))?
        .to_string_lossy()
        .into_owned();
    let name = unique_name(&wanted, |n| {
        files.join(n).exists() || info.join(format!("{n}.trashinfo")).exists()
    });
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, mo, d, h, mi, s) = civil_from_unix(secs);
    let body = format!(
        "[Trash Info]\nPath={}\nDeletionDate={y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}\n",
        percent_encode(path.to_string_lossy().as_bytes())
    );
    let info_path = info.join(format!("{name}.trashinfo"));
    fs::write(&info_path, body)?;
    match fs::rename(&path, files.join(&name)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = fs::remove_file(&info_path);
            if e.raw_os_error() == Some(18) {
                Err(OpError::Unsupported(
                    "the item is on a different drive than the trash; delete it there instead"
                        .into(),
                ))
            } else {
                Err(e.into())
            }
        }
    }
}

/// Percent-encode everything outside the unreserved set, as the trash spec asks.
#[cfg(not(windows))]
fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Unix seconds to (year, month, day, hour, minute, second) in UTC.
pub fn civil_from_unix(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    // Howard Hinnant's days-to-civil algorithm.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates_match_known_values() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(
            civil_from_unix(951_782_400),
            (2000, 2, 29, 0, 0, 0),
            "leap day"
        );
        assert_eq!(civil_from_unix(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }

    #[cfg(not(windows))]
    #[test]
    fn percent_encoding_keeps_slashes_and_escapes_spaces() {
        assert_eq!(
            percent_encode(b"/home/u/my file.txt"),
            "/home/u/my%20file.txt"
        );
        assert_eq!(percent_encode("é".as_bytes()), "%C3%A9");
    }
}
