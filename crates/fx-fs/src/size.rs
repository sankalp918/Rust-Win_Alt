//! Folder size calculation.

use crate::CancelToken;
use std::path::{Path, PathBuf};

/// Result of a folder size walk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SizeResult {
    /// Sum of file sizes.
    pub bytes: u64,
    /// Files counted.
    pub files: u64,
    /// Folders counted, including the root.
    pub dirs: u64,
    /// True if the walk stopped early.
    pub cancelled: bool,
}

/// Total size of everything under `root`, never following symlinks.
pub fn dir_size(root: &Path, cancel: &CancelToken) -> SizeResult {
    let mut out = SizeResult::default();
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if cancel.is_cancelled() {
            out.cancelled = true;
            return out;
        }
        out.dirs += 1;
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in items.flatten() {
            if cancel.is_cancelled() {
                out.cancelled = true;
                return out;
            }
            let Ok(meta) = item.metadata() else { continue }; // DirEntry::metadata does not follow symlinks
            let ft = meta.file_type();
            if ft.is_symlink() {
                continue;
            } else if ft.is_dir() {
                stack.push(item.path());
            } else {
                out.files += 1;
                out.bytes = out.bytes.saturating_add(meta.len());
            }
        }
    }
    out
}
