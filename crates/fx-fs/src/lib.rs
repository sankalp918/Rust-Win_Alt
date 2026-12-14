//! Filesystem access for the explorer. `unsafe` is denied crate-wide and
//! allowed only in the Windows shell module.
//!
//! Every function here takes plain paths and never passes anything through a
//! shell. Symbolic links and junctions are never followed by bulk operations.
#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod copy;
pub mod lister;
pub mod open;
pub mod ops;
pub mod places;
pub mod search;
pub mod size;
pub mod trash;
#[cfg(windows)]
mod win;

use fx_core::entry::{Entry, EntryKind};
use std::fs::Metadata;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// Size of the first batch a listing delivers, kept small so something is on screen quickly.
pub const FIRST_BATCH: usize = 128;
/// Size of every later batch.
pub const NEXT_BATCH: usize = 2048;

/// Shared flag to stop a long-running operation.
#[derive(Clone, Debug, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    /// A fresh, not yet cancelled token.
    pub fn new() -> Self {
        Self::default()
    }

    /// Ask the operation to stop at its next check.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    /// Has `cancel` been called?
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// Build an [`Entry`] for `path` without following symlinks.
pub fn read_entry(path: &Path) -> io::Result<Entry> {
    let meta = std::fs::symlink_metadata(path)?;
    Ok(entry_from_metadata(path, &meta))
}

fn entry_from_metadata(path: &Path, meta: &Metadata) -> Entry {
    let ft = meta.file_type();
    let kind = if ft.is_symlink() {
        EntryKind::Symlink
    } else if ft.is_dir() {
        EntryKind::Dir
    } else {
        EntryKind::File
    };
    let size = if kind == EntryKind::File {
        meta.len()
    } else {
        0
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    Entry::new(
        path.to_path_buf(),
        kind,
        size,
        modified,
        is_hidden(path, meta),
    )
}

#[cfg(windows)]
fn is_hidden(_path: &Path, meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn is_hidden(path: &Path, _meta: &Metadata) -> bool {
    path.file_name()
        .is_some_and(|n| n.to_string_lossy().starts_with('.'))
}

/// Read a directory, handing entries to `sink` in batches (first
/// [`FIRST_BATCH`], then [`NEXT_BATCH`]). Stops early when `cancel` fires or
/// `sink` returns `false`. Entries that vanish mid-walk are skipped.
pub fn list_dir(
    dir: &Path,
    cancel: &CancelToken,
    mut sink: impl FnMut(Vec<Entry>) -> bool,
) -> io::Result<()> {
    let mut batch: Vec<Entry> = Vec::with_capacity(FIRST_BATCH);
    let mut limit = FIRST_BATCH;
    for item in std::fs::read_dir(dir)? {
        if cancel.is_cancelled() {
            return Ok(());
        }
        let Ok(item) = item else { continue };
        let path = item.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        batch.push(entry_from_metadata(&path, &meta));
        if batch.len() >= limit {
            let full = std::mem::replace(&mut batch, Vec::with_capacity(NEXT_BATCH));
            if !sink(full) {
                return Ok(());
            }
            limit = NEXT_BATCH;
        }
    }
    if !batch.is_empty() && !cancel.is_cancelled() {
        sink(batch);
    }
    Ok(())
}
