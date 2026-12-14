//! Copy and move engine: staged writes, atomic publish, progress, cancel.
//!
//! Every top-level item is all-or-nothing: the destination name must be
//! free, data is written to a hidden staging file that is renamed into place
//! only when complete, and on error or cancel anything this operation
//! created is removed again.

use crate::ops::{exists_no_follow, OpError};
use crate::CancelToken;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;

/// Copy or move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    /// Leave the source in place.
    Copy,
    /// Remove the source once the destination is complete.
    Move,
}

/// Rarely needed knobs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Options {
    /// Skip the rename fast path for moves (used by tests to exercise the copy-then-delete path).
    pub force_copy_on_move: bool,
}

/// A progress report; sent after every chunk and every file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Bytes written so far.
    pub bytes_done: u64,
    /// Bytes to write in total.
    pub bytes_total: u64,
    /// Files finished.
    pub files_done: u64,
    /// Files to copy in total.
    pub files_total: u64,
    /// Symlinks and unreadable items skipped.
    pub skipped: u64,
    /// The item being worked on.
    pub current: PathBuf,
}

const CHUNK: usize = 1024 * 1024;

/// Copy or move `sources` into the directory `dest_dir`.
pub fn transfer(
    sources: &[PathBuf],
    dest_dir: &Path,
    mode: TransferMode,
    cancel: &CancelToken,
    progress: &Sender<Progress>,
) -> Result<(), OpError> {
    transfer_with_options(
        sources,
        dest_dir,
        mode,
        cancel,
        progress,
        Options::default(),
    )
}

/// [`transfer`] with [`Options`].
pub fn transfer_with_options(
    sources: &[PathBuf],
    dest_dir: &Path,
    mode: TransferMode,
    cancel: &CancelToken,
    progress: &Sender<Progress>,
    options: Options,
) -> Result<(), OpError> {
    if !dest_dir.is_dir() {
        return Err(OpError::NotFound);
    }
    let dest_canon = fs::canonicalize(dest_dir)?;

    // Validate everything before touching anything.
    let mut plan: Vec<(PathBuf, PathBuf, bool)> = Vec::with_capacity(sources.len());
    for src in sources {
        let meta = fs::symlink_metadata(src).map_err(|_| OpError::NotFound)?;
        let name = src
            .file_name()
            .ok_or(OpError::Unsupported("cannot copy a root".into()))?;
        let target = dest_dir.join(name);
        if exists_no_follow(&target) {
            return Err(OpError::Exists);
        }
        if meta.is_dir() {
            let src_canon = fs::canonicalize(src)?;
            if dest_canon.starts_with(&src_canon) {
                return Err(OpError::IntoItself);
            }
        }
        plan.push((src.clone(), target, meta.file_type().is_symlink()));
    }

    let mut state = State::new(sources, cancel, progress)?;
    for (src, target, is_link) in plan {
        state.current = src.clone();
        let moved_by_rename = mode == TransferMode::Move
            && !options.force_copy_on_move
            && fs::rename(&src, &target).is_ok();
        if moved_by_rename {
            let (bytes, files) = state.plan_for(&src);
            state.bytes_done += bytes;
            state.files_done += files;
            state.report();
            continue;
        }
        if is_link && mode == TransferMode::Move {
            // Links are never copied, so a move that could not rename it has
            // nothing to fall back on.
            return Err(OpError::Unsupported(format!(
                "{} is a link and cannot be moved there; it was left in place",
                src.display()
            )));
        }
        if let Err(e) = state.copy_item(&src, &target) {
            // Roll back this top-level item, but only if this operation
            // created it: a loser of a naming race must not delete the winner.
            if state.created_target {
                let _ = remove_any(&target);
            }
            return Err(e);
        }
        if mode == TransferMode::Move {
            if state.skipped_in_current > 0 {
                return Err(OpError::Unsupported(format!(
                    "{} contains links that cannot be moved, so the original was kept (a full copy was made)",
                    src.display()
                )));
            }
            remove_any(&src)?;
        }
    }
    Ok(())
}

struct State<'a> {
    cancel: &'a CancelToken,
    progress: &'a Sender<Progress>,
    bytes_done: u64,
    bytes_total: u64,
    files_done: u64,
    files_total: u64,
    skipped: u64,
    skipped_in_current: u64,
    /// True once the current top-level target exists because of us.
    created_target: bool,
    current: PathBuf,
    sizes: Vec<(PathBuf, u64, u64)>,
}

impl<'a> State<'a> {
    fn new(
        sources: &[PathBuf],
        cancel: &'a CancelToken,
        progress: &'a Sender<Progress>,
    ) -> Result<Self, OpError> {
        let mut sizes = Vec::new();
        let (mut bytes_total, mut files_total, mut skipped) = (0, 0, 0);
        for src in sources {
            let (b, f, s) = measure(src, cancel)?;
            sizes.push((src.clone(), b, f));
            bytes_total += b;
            files_total += f;
            skipped += s;
        }
        Ok(Self {
            cancel,
            progress,
            bytes_done: 0,
            bytes_total,
            files_done: 0,
            files_total,
            skipped,
            skipped_in_current: 0,
            created_target: false,
            current: PathBuf::new(),
            sizes,
        })
    }

    fn plan_for(&self, src: &Path) -> (u64, u64) {
        self.sizes
            .iter()
            .find(|(p, _, _)| p == src)
            .map(|(_, b, f)| (*b, *f))
            .unwrap_or((0, 0))
    }

    fn report(&self) {
        let _ = self.progress.send(Progress {
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            files_done: self.files_done,
            files_total: self.files_total,
            skipped: self.skipped,
            current: self.current.clone(),
        });
    }

    fn check_cancel(&self) -> Result<(), OpError> {
        if self.cancel.is_cancelled() {
            Err(OpError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn copy_item(&mut self, src: &Path, target: &Path) -> Result<(), OpError> {
        self.skipped_in_current = 0;
        self.created_target = false;
        let meta = fs::symlink_metadata(src)?;
        if meta.file_type().is_symlink() {
            self.skipped_in_current += 1;
            return Ok(());
        }
        if meta.is_dir() {
            self.copy_dir(src, target)
        } else {
            self.copy_file(src, target)
        }
    }

    fn copy_dir(&mut self, src: &Path, target: &Path) -> Result<(), OpError> {
        self.check_cancel()?;
        fs::create_dir(target)?;
        self.created_target = true;
        for item in fs::read_dir(src)? {
            self.check_cancel()?;
            let item = item?;
            let child = item.path();
            let child_target = target.join(item.file_name());
            let ft = item.file_type()?;
            if ft.is_symlink() {
                self.skipped_in_current += 1;
            } else if ft.is_dir() {
                self.copy_dir(&child, &child_target)?;
            } else {
                self.copy_file(&child, &child_target)?;
            }
        }
        Ok(())
    }

    fn copy_file(&mut self, src: &Path, target: &Path) -> Result<(), OpError> {
        self.check_cancel()?;
        self.current = src.to_path_buf();
        let staging = staging_path(target);
        let mut staging_created = false;
        let result = self.copy_file_inner(src, target, &staging, &mut staging_created);
        if result.is_err() && staging_created {
            let _ = fs::remove_file(&staging);
        }
        result
    }

    fn copy_file_inner(
        &mut self,
        src: &Path,
        target: &Path,
        staging: &Path,
        staging_created: &mut bool,
    ) -> Result<(), OpError> {
        let mut input = File::open(src)?;
        let mut output = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(staging)?;
        *staging_created = true;
        let mut buf = vec![0u8; CHUNK];
        loop {
            self.check_cancel()?;
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n])?;
            self.bytes_done += n as u64;
            self.report();
        }
        output.flush()?;
        if let Ok(meta) = fs::metadata(src) {
            let _ = fs::set_permissions(staging, plain_permissions(meta.permissions()));
        }
        drop(output);
        publish(staging, target)?;
        self.created_target = true;
        self.files_done += 1;
        self.report();
        Ok(())
    }
}

/// Total bytes, file count and skipped links under `path`, no symlinks followed.
fn measure(path: &Path, cancel: &CancelToken) -> Result<(u64, u64, u64), OpError> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() {
        return Ok((0, 0, 1));
    }
    if !meta.is_dir() {
        return Ok((meta.len(), 1, 0));
    }
    let r = crate::size::dir_size(path, cancel);
    if r.cancelled {
        return Err(OpError::Cancelled);
    }
    let links = count_links(path);
    Ok((r.bytes, r.files, links))
}

fn count_links(root: &Path) -> u64 {
    let mut n = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(items) = fs::read_dir(&dir) else {
            continue;
        };
        for item in items.flatten() {
            let Ok(ft) = item.file_type() else { continue };
            if ft.is_symlink() {
                n += 1;
            } else if ft.is_dir() {
                stack.push(item.path());
            }
        }
    }
    n
}

/// Move the finished staging file to `target` without ever replacing an
/// existing file, even one that appeared after our earlier check.
fn publish(staging: &Path, target: &Path) -> Result<(), OpError> {
    #[cfg(unix)]
    {
        // link(2) fails with EEXIST if the target exists: an atomic no-clobber.
        match fs::hard_link(staging, target) {
            Ok(()) => {
                let _ = fs::remove_file(staging);
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(OpError::Exists);
            }
            // Some filesystems (FAT, some network shares) cannot link; fall through.
            Err(_) => {}
        }
    }
    #[cfg(windows)]
    {
        // MoveFileExW with no flags refuses to replace: an atomic no-clobber.
        // (std::fs::rename would overwrite the target on Windows.)
        crate::win::rename_no_replace(staging, target)
    }
    #[cfg(not(windows))]
    {
        // Unix fallback for filesystems that cannot link: check, then rename.
        if exists_no_follow(target) {
            return Err(OpError::Exists);
        }
        fs::rename(staging, target)?;
        Ok(())
    }
}

/// Permissions for a copy: read/write/execute bits only, never setuid,
/// setgid or sticky.
fn plain_permissions(p: fs::Permissions) -> fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(p.mode() & 0o777)
    }
    #[cfg(not(unix))]
    {
        p
    }
}

/// Hidden staging name beside the target, unique to this process and this
/// file operation.
fn staging_path(target: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let dir = target.parent().unwrap_or(Path::new("."));
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".~{name}.{}-{seq}.part", std::process::id()))
}

/// Remove a file, symlink or directory tree without following links.
fn remove_any(path: &Path) -> Result<(), OpError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}
