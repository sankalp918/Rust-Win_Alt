//! Small filesystem operations and the shared error type.

use fx_core::naming::{validate_name, NameError};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// Why an operation failed, in terms a user can act on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpError {
    /// Something with that name already exists; nothing was overwritten.
    Exists,
    /// The typed name is not allowed.
    InvalidName(NameError),
    /// A folder cannot be copied or moved into itself.
    IntoItself,
    /// Stopped by the user.
    Cancelled,
    /// The source disappeared.
    NotFound,
    /// The operating system refused.
    PermissionDenied,
    /// Not possible here (for example trash across drives).
    Unsupported(String),
    /// Any other error, already formatted.
    Io(String),
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpError::Exists => {
                f.write_str("An item with that name already exists. Nothing was changed.")
            }
            OpError::InvalidName(e) => f.write_str(e.message()),
            OpError::IntoItself => f.write_str("A folder cannot be copied or moved into itself."),
            OpError::Cancelled => f.write_str("Cancelled."),
            OpError::NotFound => f.write_str("The item no longer exists."),
            OpError::PermissionDenied => f.write_str("Access denied."),
            OpError::Unsupported(why) => write!(f, "Not possible here: {why}"),
            OpError::Io(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for OpError {}

impl From<io::Error> for OpError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => OpError::NotFound,
            io::ErrorKind::PermissionDenied => OpError::PermissionDenied,
            io::ErrorKind::AlreadyExists => OpError::Exists,
            _ => OpError::Io(e.to_string()),
        }
    }
}

/// True when `path` names something, including a dangling symlink.
pub fn exists_no_follow(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

/// Create `parent/name` after validating `name`.
pub fn create_dir(parent: &Path, name: &str) -> Result<PathBuf, OpError> {
    validate_name(name).map_err(OpError::InvalidName)?;
    let target = parent.join(name);
    if exists_no_follow(&target) {
        return Err(OpError::Exists);
    }
    std::fs::create_dir(&target)?;
    Ok(target)
}

/// Rename `path` to `new_name` inside the same directory.
pub fn rename(path: &Path, new_name: &str) -> Result<PathBuf, OpError> {
    validate_name(new_name).map_err(OpError::InvalidName)?;
    let parent = path
        .parent()
        .ok_or(OpError::Unsupported("cannot rename a root".into()))?;
    if path.file_name().is_some_and(|n| n == new_name) {
        return Ok(path.to_path_buf());
    }
    let target = parent.join(new_name);
    // On case-insensitive filesystems "a.txt" -> "A.txt" targets the same file; allow it.
    if exists_no_follow(&target) && !same_file(path, &target) {
        return Err(OpError::Exists);
    }
    if !exists_no_follow(path) {
        return Err(OpError::NotFound);
    }
    std::fs::rename(path, &target)?;
    Ok(target)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}
