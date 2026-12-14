//! Folder size calculation.

use crate::CancelToken;
use fx_core::treemap::SizeNode;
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

/// How many largest children a folder keeps in a size tree; the rest are
/// folded into one "N other files" node so a folder with a million files
/// costs a few kilobytes, not hundreds of megabytes.
pub const KEEP_PER_DIR: usize = 64;

/// Build a [`SizeNode`] tree under `root`, never following symlinks or
/// junctions. `progress(files, bytes)` is called roughly every 512 files.
/// Cancelling returns the partial tree built so far.
pub fn size_tree(
    root: &Path,
    cancel: &CancelToken,
    mut progress: impl FnMut(u64, u64),
) -> SizeNode {
    let mut counter = Counter {
        files: 0,
        bytes: 0,
        last_report: 0,
    };
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.to_string_lossy().into_owned());
    let mut node = scan_dir(root, name, cancel, &mut counter, &mut progress, 0);
    node.path = root.to_path_buf();
    progress(counter.files, counter.bytes);
    node
}

struct Counter {
    files: u64,
    bytes: u64,
    last_report: u64,
}

/// Deeper than this the tree is summed but not kept; nobody can see it.
const MAX_KEPT_DEPTH: u32 = 12;
/// Deeper than this the walk switches to the iterative `dir_size` so a
/// pathological folder chain cannot overflow the worker's stack.
const MAX_RECURSION: u32 = 48;

fn scan_dir(
    dir: &Path,
    name: String,
    cancel: &CancelToken,
    counter: &mut Counter,
    progress: &mut impl FnMut(u64, u64),
    depth: u32,
) -> SizeNode {
    let mut node = SizeNode {
        name,
        path: dir.to_path_buf(),
        bytes: 0,
        files: 0,
        is_dir: true,
        children: Vec::new(),
    };
    if depth >= MAX_RECURSION {
        let r = dir_size(dir, cancel);
        node.bytes = r.bytes;
        node.files = r.files;
        counter.files += r.files;
        counter.bytes = counter.bytes.saturating_add(r.bytes);
        return node;
    }
    let Ok(items) = std::fs::read_dir(dir) else {
        return node;
    };
    let mut files: Vec<SizeNode> = Vec::new();
    for item in items.flatten() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(meta) = item.metadata() else { continue }; // does not follow symlinks
        let ft = meta.file_type();
        if ft.is_symlink() {
            continue;
        }
        let child_name = item.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            let child = scan_dir(
                &item.path(),
                child_name,
                cancel,
                counter,
                progress,
                depth + 1,
            );
            node.bytes = node.bytes.saturating_add(child.bytes);
            node.files += child.files;
            if depth < MAX_KEPT_DEPTH {
                node.children.push(child);
            }
        } else {
            let len = meta.len();
            node.bytes = node.bytes.saturating_add(len);
            node.files += 1;
            counter.files += 1;
            counter.bytes = counter.bytes.saturating_add(len);
            if counter.files - counter.last_report >= 512 {
                counter.last_report = counter.files;
                progress(counter.files, counter.bytes);
            }
            if depth < MAX_KEPT_DEPTH {
                files.push(SizeNode {
                    name: child_name,
                    path: item.path(),
                    bytes: len,
                    files: 1,
                    is_dir: false,
                    children: Vec::new(),
                });
            }
        }
    }
    if files.len() > KEEP_PER_DIR {
        files.sort_by_key(|f| std::cmp::Reverse(f.bytes));
        let rest = files.split_off(KEEP_PER_DIR);
        let folded_bytes: u64 = rest.iter().map(|f| f.bytes).sum();
        files.push(SizeNode {
            name: format!("{} other files", rest.len()),
            path: dir.to_path_buf(),
            bytes: folded_bytes,
            files: rest.len() as u64,
            is_dir: false,
            children: Vec::new(),
        });
    }
    node.children.extend(files);
    node.children.sort_by_key(|c| std::cmp::Reverse(c.bytes));
    node
}
