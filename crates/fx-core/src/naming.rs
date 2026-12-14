//! Rules for file names typed by the user.
//!
//! The Windows rules are applied everywhere so a name created on one
//! platform stays usable when the folder is synced or copied to another.

/// Why a typed name was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameError {
    /// Nothing but whitespace.
    Empty,
    /// `.`/`..` or a Windows device name such as `CON`.
    Reserved,
    /// Contains a slash or backslash.
    Separator,
    /// Contains a control character or one of `< > : " | ? *`.
    IllegalChar,
    /// Ends with a dot or a space (Windows strips these silently).
    TrailingDotOrSpace,
    /// More than 255 bytes.
    TooLong,
}

impl NameError {
    /// Explanation for the user.
    pub fn message(&self) -> &'static str {
        match self {
            NameError::Empty => "Enter a name.",
            NameError::Reserved => "That name is reserved by the operating system.",
            NameError::Separator => "A name cannot contain / or \\.",
            NameError::IllegalChar => {
                "A name cannot contain < > : \" | ? * or invisible control characters."
            }
            NameError::TrailingDotOrSpace => "A name cannot end with a dot or a space.",
            NameError::TooLong => "That name is too long (255 bytes at most).",
        }
    }
}

const RESERVED: &[&str] = &[
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Check a single path component typed by the user.
pub fn validate_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name == "." || name == ".." {
        return Err(NameError::Reserved);
    }
    if name.contains(['/', '\\']) {
        return Err(NameError::Separator);
    }
    if name.chars().any(|c| {
        c.is_control()
            || is_invisible_format_char(c)
            || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
    }) {
        return Err(NameError::IllegalChar);
    }
    if name.ends_with(['.', ' ']) {
        return Err(NameError::TrailingDotOrSpace);
    }
    if name.len() > 255 {
        return Err(NameError::TooLong);
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_lowercase();
    if RESERVED.contains(&stem.as_str()) {
        return Err(NameError::Reserved);
    }
    Ok(())
}

/// Zero-width and bidirectional format characters: invisible, and the classic
/// way to disguise `evil.exe` as `evilexe.png` in a file list.
fn is_invisible_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'            // Arabic letter mark
        | '\u{200B}'..='\u{200F}' // zero width space/joiners, LRM, RLM
        | '\u{202A}'..='\u{202E}' // LRE, RLE, PDF, LRO, RLO
        | '\u{2060}'..='\u{2064}' // word joiner, invisible operators
        | '\u{2066}'..='\u{2069}' // LRI, RLI, FSI, PDI
        | '\u{FEFF}'              // byte order mark
    )
}

/// First name of the form `name`, `name (2)`, `name (3)`... that `taken` rejects.
/// The counter goes before the extension of ordinary files.
pub fn unique_name(wanted: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(wanted) {
        return wanted.to_string();
    }
    let (stem, ext) = match wanted.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, format!(".{e}")),
        _ => (wanted, String::new()),
    };
    (2u32..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|candidate| !taken(candidate))
        .expect("counter is unbounded")
}

/// Number of characters in `name` before its extension: what a rename box
/// should preselect. Dotfiles and names without a dot count in full.
pub fn stem_len(name: &str) -> usize {
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => stem.chars().count(),
        _ => name.chars().count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_names_are_accepted() {
        for n in [
            "notes.txt",
            "Photos 2024",
            "a",
            "résumé.pdf",
            "x.y.z",
            "folder with  spaces",
        ] {
            assert_eq!(validate_name(n), Ok(()), "{n}");
        }
    }

    #[test]
    fn empty_dots_and_path_separators_are_rejected() {
        assert_eq!(validate_name(""), Err(NameError::Empty));
        assert_eq!(validate_name("   "), Err(NameError::Empty));
        assert_eq!(validate_name("."), Err(NameError::Reserved));
        assert_eq!(validate_name(".."), Err(NameError::Reserved));
        assert_eq!(validate_name("a/b"), Err(NameError::Separator));
        assert_eq!(validate_name("a\\b"), Err(NameError::Separator));
        assert_eq!(validate_name("..\\..\\windows"), Err(NameError::Separator));
    }

    #[test]
    fn windows_rules_apply_on_every_platform_for_portability() {
        for n in [
            "CON",
            "con",
            "PRN",
            "AUX",
            "NUL",
            "COM1",
            "lpt9",
            "CON.txt",
            "Nul.tar.gz",
        ] {
            assert_eq!(validate_name(n), Err(NameError::Reserved), "{n}");
        }
        assert_eq!(
            validate_name("CONSOLE"),
            Ok(()),
            "only exact device names are reserved"
        );
        for n in ["a<b", "a>b", "a:b", "a\"b", "a|b", "a?b", "a*b"] {
            assert_eq!(validate_name(n), Err(NameError::IllegalChar), "{n}");
        }
        assert_eq!(validate_name("tab\there"), Err(NameError::IllegalChar));
        assert_eq!(validate_name("nul\0byte"), Err(NameError::IllegalChar));
        assert_eq!(
            validate_name("trailing."),
            Err(NameError::TrailingDotOrSpace)
        );
        assert_eq!(
            validate_name("trailing "),
            Err(NameError::TrailingDotOrSpace)
        );
    }

    #[test]
    fn overlong_names_are_rejected() {
        assert_eq!(validate_name(&"x".repeat(255)), Ok(()));
        assert_eq!(validate_name(&"x".repeat(256)), Err(NameError::TooLong));
        assert_eq!(
            validate_name(&"é".repeat(200)),
            Err(NameError::TooLong),
            "measured in bytes"
        );
    }

    #[test]
    fn unique_names_add_a_counter_before_the_extension() {
        let taken = |n: &str| ["a.txt", "a (2).txt", "New folder", "New folder (2)"].contains(&n);
        assert_eq!(unique_name("b.txt", taken), "b.txt");
        assert_eq!(unique_name("a.txt", taken), "a (3).txt");
        assert_eq!(unique_name("New folder", taken), "New folder (3)");
        assert_eq!(unique_name(".hidden", |n| n == ".hidden"), ".hidden (2)");
    }

    #[test]
    fn bidi_and_zero_width_format_characters_are_rejected() {
        // "photo\u{202E}gnp.exe" displays as "photoexe.png" in many UIs.
        assert_eq!(
            validate_name("photo\u{202E}gnp.exe"),
            Err(NameError::IllegalChar)
        );
        for c in [
            '\u{200B}', '\u{200E}', '\u{2066}', '\u{2069}', '\u{FEFF}', '\u{061C}',
        ] {
            assert_eq!(
                validate_name(&format!("a{c}b")),
                Err(NameError::IllegalChar),
                "{c:?}"
            );
        }
        assert_eq!(validate_name("résumé (final).pdf"), Ok(()));
        assert_eq!(validate_name("日本語.txt"), Ok(()));
    }

    #[test]
    fn stem_len_counts_chars_before_the_last_extension() {
        assert_eq!(stem_len("report.txt"), 6);
        assert_eq!(stem_len("archive.tar.gz"), 11);
        assert_eq!(stem_len("README"), 6);
        assert_eq!(stem_len(".bashrc"), 7, "dotfiles have no extension");
        assert_eq!(stem_len("résumé.pdf"), 6, "counted in chars, not bytes");
        assert_eq!(stem_len("trailing."), 9);
        assert_eq!(stem_len(""), 0);
    }

    #[test]
    fn errors_have_messages() {
        for e in [
            NameError::Empty,
            NameError::Reserved,
            NameError::Separator,
            NameError::IllegalChar,
            NameError::TrailingDotOrSpace,
            NameError::TooLong,
        ] {
            assert!(!e.message().is_empty());
        }
    }
}
