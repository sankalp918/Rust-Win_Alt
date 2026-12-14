//! Navigation history and breadcrumbs.

use std::path::{Component, Path, PathBuf};

/// Back/forward history like a browser.
#[derive(Clone, Debug)]
pub struct History {
    entries: Vec<PathBuf>,
    index: usize,
}

impl History {
    /// Most entries kept; the oldest are dropped past this.
    pub const MAX_LEN: usize = 200;

    /// Start at `initial`.
    pub fn new(initial: PathBuf) -> Self {
        Self {
            entries: vec![initial],
            index: 0,
        }
    }

    /// Where we are now.
    pub fn current(&self) -> &Path {
        &self.entries[self.index]
    }

    /// Number of remembered locations.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Never empty; present for API symmetry.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Navigate to a new location, dropping any forward history.
    pub fn go(&mut self, path: PathBuf) {
        if path == *self.current() {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(path);
        if self.entries.len() > Self::MAX_LEN {
            let excess = self.entries.len() - Self::MAX_LEN;
            self.entries.drain(..excess);
        }
        self.index = self.entries.len() - 1;
    }

    /// True when there is somewhere to go back to.
    pub fn can_back(&self) -> bool {
        self.index > 0
    }

    /// True when there is somewhere to go forward to.
    pub fn can_forward(&self) -> bool {
        self.index + 1 < self.entries.len()
    }

    /// Step back; returns the new location.
    pub fn back(&mut self) -> Option<&Path> {
        if self.can_back() {
            self.index -= 1;
            Some(self.current())
        } else {
            None
        }
    }

    /// Step forward; returns the new location.
    pub fn forward(&mut self) -> Option<&Path> {
        if self.can_forward() {
            self.index += 1;
            Some(self.current())
        } else {
            None
        }
    }
}

/// One clickable segment of the path bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    /// Text shown.
    pub label: String,
    /// Where clicking it goes.
    pub path: PathBuf,
}

/// Split a path into clickable segments, root first.
pub fn breadcrumbs(path: &Path) -> Vec<Crumb> {
    let mut crumbs = Vec::new();
    let mut acc = PathBuf::new();
    for comp in path.components() {
        acc.push(comp.as_os_str());
        let label = match comp {
            Component::RootDir => {
                if crumbs.is_empty() {
                    "/".to_string()
                } else {
                    continue; // the root after a Windows prefix is part of the drive crumb
                }
            }
            Component::Prefix(p) => p.as_os_str().to_string_lossy().into_owned(),
            Component::CurDir | Component::ParentDir => continue,
            Component::Normal(n) => n.to_string_lossy().into_owned(),
        };
        crumbs.push(Crumb {
            label,
            path: acc.clone(),
        });
    }
    // On Windows the prefix crumb ("C:") should navigate to "C:\", not "C:".
    if let Some(first) = crumbs.first_mut() {
        if path.has_root() && !first.path.has_root() {
            first.path.push(std::path::MAIN_SEPARATOR_STR);
        }
    }
    if crumbs.is_empty() {
        crumbs.push(Crumb {
            label: path.to_string_lossy().into_owned(),
            path: path.to_path_buf(),
        });
    }
    crumbs
}

/// The directory above `path`, or `None` at a filesystem root.
pub fn parent_dir(path: &Path) -> Option<PathBuf> {
    path.parent().map(|p| {
        if p.as_os_str().is_empty() {
            PathBuf::from(".")
        } else {
            p.to_path_buf()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn back_and_forward_walk_the_history() {
        let mut h = History::new(p("/a"));
        assert!(!h.can_back() && !h.can_forward());
        h.go(p("/a/b"));
        h.go(p("/a/b/c"));
        assert_eq!(h.current(), Path::new("/a/b/c"));
        assert_eq!(h.back(), Some(Path::new("/a/b")));
        assert_eq!(h.back(), Some(Path::new("/a")));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some(Path::new("/a/b")));
        h.go(p("/x")); // a new destination drops the forward stack
        assert!(!h.can_forward());
        assert_eq!(h.back(), Some(Path::new("/a/b")));
    }

    #[test]
    fn going_to_the_current_path_is_a_no_op() {
        let mut h = History::new(p("/a"));
        h.go(p("/a"));
        assert!(!h.can_back());
    }

    #[test]
    fn history_is_bounded() {
        let mut h = History::new(p("/0"));
        for i in 1..1000 {
            h.go(p(&format!("/{i}")));
        }
        assert!(h.len() <= History::MAX_LEN);
        assert_eq!(h.current(), Path::new("/999"));
    }

    #[test]
    fn breadcrumbs_split_unix_paths() {
        let crumbs = breadcrumbs(Path::new("/home/user/docs"));
        let names: Vec<&str> = crumbs.iter().map(|c| c.label.as_str()).collect();
        assert_eq!(names, vec!["/", "home", "user", "docs"]);
        assert_eq!(crumbs[2].path, Path::new("/home/user"));
    }

    #[test]
    fn breadcrumbs_split_windows_paths() {
        let crumbs = breadcrumbs(Path::new("C:\\Users\\Me"));
        let names: Vec<&str> = crumbs.iter().map(|c| c.label.as_str()).collect();
        if cfg!(windows) {
            assert_eq!(names, vec!["C:", "Users", "Me"]);
        } else {
            // On Unix a backslash is an ordinary character; the whole thing is one name.
            assert_eq!(names.len(), 1);
        }
    }

    #[test]
    fn parent_of_root_is_none() {
        assert_eq!(parent_dir(Path::new("/")), None);
        assert_eq!(parent_dir(Path::new("/a/b")), Some(PathBuf::from("/a")));
        assert_eq!(parent_dir(Path::new("/a")), Some(PathBuf::from("/")));
    }
}
