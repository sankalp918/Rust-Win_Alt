//! Sidebar locations: drives and the user's standard folders.

use fx_core::entry::{Entry, EntryKind};
use std::path::PathBuf;

/// Top-level roots to show.
pub fn drives() -> Vec<Entry> {
    #[cfg(windows)]
    {
        crate::win::logical_drives()
            .into_iter()
            .map(|p| Entry::new(p, EntryKind::Drive, 0, None, false))
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![Entry::new(
            PathBuf::from("/"),
            EntryKind::Drive,
            0,
            None,
            false,
        )]
    }
}

/// `(label, path)` for the user's home and its standard folders that exist.
pub fn quick_access() -> Vec<(String, PathBuf)> {
    let Some(home) = home_dir() else {
        return Vec::new();
    };
    let mut out = vec![("Home".to_string(), home.clone())];
    for name in [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Music",
        "Videos",
    ] {
        let p = home.join(name);
        if p.is_dir() {
            out.push((name.to_string(), p));
        }
    }
    out
}

/// The user's home directory, from the environment.
pub fn home_dir() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
}
