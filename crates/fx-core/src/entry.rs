//! Directory entry model.

use crate::format_bytes;
use std::path::{Path, PathBuf};

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    /// Regular file.
    File,
    /// Directory.
    Dir,
    /// A drive root on Windows (shown in the sidebar).
    Drive,
    /// Symbolic link or junction; never followed by bulk operations.
    Symlink,
}

/// One item in a directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    path: PathBuf,
    name: String,
    /// Kind of entry.
    pub kind: EntryKind,
    /// Size in bytes; zero for directories.
    pub size: u64,
    /// Modification time in seconds since the Unix epoch, when known.
    pub modified: Option<u64>,
    /// Hidden by name (dot files) or by attribute (Windows).
    pub hidden: bool,
}

impl Entry {
    /// Build an entry; the display name is derived from the path.
    pub fn new(
        path: PathBuf,
        kind: EntryKind,
        size: u64,
        modified: Option<u64>,
        hidden: bool,
    ) -> Self {
        let name = display_name(&path);
        Self {
            path,
            name,
            kind,
            size,
            modified,
            hidden,
        }
    }

    /// Full path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Display name (file name, or the path itself for a root).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// True for anything the explorer can enter.
    pub fn is_dir_like(&self) -> bool {
        matches!(self.kind, EntryKind::Dir | EntryKind::Drive)
    }

    /// Lower-case extension without the dot. A leading dot is not an extension.
    pub fn extension(&self) -> Option<String> {
        if self.kind != EntryKind::File {
            return None;
        }
        let (stem, ext) = self.name.rsplit_once('.')?;
        if stem.is_empty() || ext.is_empty() {
            return None;
        }
        Some(ext.to_lowercase())
    }

    /// Text for the "Type" column.
    pub fn type_label(&self) -> String {
        match self.kind {
            EntryKind::Dir => "Folder".to_string(),
            EntryKind::Drive => "Drive".to_string(),
            EntryKind::Symlink => "Link".to_string(),
            EntryKind::File => match self.extension() {
                Some(ext) => format!("{} file", ext.to_uppercase()),
                None => "File".to_string(),
            },
        }
    }

    /// Text for the "Size" column; blank for folders.
    pub fn size_text(&self) -> String {
        if self.kind == EntryKind::File {
            format_bytes(self.size)
        } else {
            String::new()
        }
    }
}

/// The last path component, or the path itself when there is none (roots).
pub fn display_name(path: &Path) -> String {
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => path
            .to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string()
            .max("/".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn kind_and_extension_are_derived_from_name() {
        let e = Entry::new(
            PathBuf::from("/tmp/Report.Final.PDF"),
            EntryKind::File,
            10,
            None,
            false,
        );
        assert_eq!(e.name(), "Report.Final.PDF");
        assert_eq!(e.extension(), Some("pdf".to_string()));
        assert_eq!(e.type_label(), "PDF file");
        let d = Entry::new(PathBuf::from("/tmp/photos"), EntryKind::Dir, 0, None, false);
        assert_eq!(d.extension(), None);
        assert_eq!(d.type_label(), "Folder");
        let dot = Entry::new(
            PathBuf::from("/tmp/.bashrc"),
            EntryKind::File,
            1,
            None,
            true,
        );
        assert_eq!(dot.extension(), None, "a leading dot is not an extension");
        assert_eq!(dot.type_label(), "File");
    }

    #[test]
    fn root_path_has_a_display_name() {
        let r = Entry::new(PathBuf::from("/"), EntryKind::Dir, 0, None, false);
        assert_eq!(r.name(), "/");
        let c = Entry::new(PathBuf::from("C:\\"), EntryKind::Drive, 0, None, false);
        assert!(!c.name().is_empty());
    }

    #[test]
    fn size_text_is_blank_for_folders() {
        let d = Entry::new(PathBuf::from("/x"), EntryKind::Dir, 0, None, false);
        assert_eq!(d.size_text(), "");
        let f = Entry::new(PathBuf::from("/x/f"), EntryKind::File, 2048, None, false);
        assert_eq!(f.size_text(), "2.0 KB");
    }
}
