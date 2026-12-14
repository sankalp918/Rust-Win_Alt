//! Recursive name search: case-insensitive substring match, breadth-first so
//! shallow results arrive first, never following symlinks, capped so a
//! one-letter query over a whole drive cannot exhaust memory.

use crate::{read_entry, CancelToken};
use fx_core::entry::Entry;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};

/// Most results a search delivers.
pub const SEARCH_CAP: usize = 10_000;
/// Results per batch handed to the sink.
const BATCH: usize = 64;
/// Directories to visit per search at most, a safety net against enormous trees.
const DIR_CAP: usize = 200_000;

/// One matching entry and the folder it lives in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// The matched entry.
    pub entry: Entry,
    /// Folder containing it.
    pub parent: PathBuf,
}

/// Walk `root` breadth-first, delivering entries whose name contains `needle`
/// (case-folded) to `sink` in batches. Stops when `sink` returns `false`, on
/// cancel, after [`SEARCH_CAP`] hits, or when the tree is exhausted. A blank
/// needle matches nothing.
pub fn search(
    root: &Path,
    needle: &str,
    cancel: &CancelToken,
    mut sink: impl FnMut(Vec<SearchHit>) -> bool,
) {
    let needle = needle.trim().to_lowercase();
    if needle.is_empty() {
        return;
    }
    let mut queue: VecDeque<PathBuf> = VecDeque::from([root.to_path_buf()]);
    let mut batch: Vec<SearchHit> = Vec::with_capacity(BATCH);
    let mut delivered = 0usize;
    let mut visited = 0usize;
    while let Some(dir) = queue.pop_front() {
        if cancel.is_cancelled() {
            return;
        }
        visited += 1;
        if visited > DIR_CAP {
            break;
        }
        let Ok(items) = std::fs::read_dir(&dir) else {
            continue;
        };
        for item in items.flatten() {
            if cancel.is_cancelled() {
                return;
            }
            let Ok(ft) = item.file_type() else { continue }; // does not follow symlinks
            let path = item.path();
            if ft.is_dir() {
                queue.push_back(path.clone());
            }
            let name = item.file_name();
            if name.to_string_lossy().to_lowercase().contains(&needle) {
                let Ok(entry) = read_entry(&path) else {
                    continue;
                };
                batch.push(SearchHit {
                    entry,
                    parent: dir.clone(),
                });
                if delivered + batch.len() >= SEARCH_CAP {
                    sink(std::mem::take(&mut batch));
                    return;
                }
                if batch.len() >= BATCH {
                    delivered += batch.len();
                    if !sink(std::mem::replace(&mut batch, Vec::with_capacity(BATCH))) {
                        return;
                    }
                }
            }
        }
    }
    if !batch.is_empty() && !cancel.is_cancelled() {
        sink(batch);
    }
}
