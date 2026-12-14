//! Open a file or folder with the program the system associates with it.

use crate::ops::OpError;
use std::path::Path;

/// Launch the default handler for `path`. The path is passed as a single
/// argument; no shell is involved.
pub fn open_path(path: &Path) -> Result<(), OpError> {
    if !crate::ops::exists_no_follow(path) {
        return Err(OpError::NotFound);
    }
    // Absolute, so the launcher can never read the argument as an option
    // (xdg-open has no `--` and rejects anything starting with a dash).
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    #[cfg(windows)]
    {
        crate::win::shell_open(&path)
    }
    #[cfg(target_os = "macos")]
    {
        spawn_detached("open", &path)
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        spawn_detached("xdg-open", &path)
    }
}

#[cfg(not(windows))]
fn spawn_detached(program: &str, path: &Path) -> Result<(), OpError> {
    use std::process::{Command, Stdio};
    Command::new(program)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| OpError::Io(format!("could not start {program}: {e}")))
}
