//! The only `unsafe` in the explorer: three Win32 shell calls and one
//! non-replacing file move.
#![allow(unsafe_code)]

use crate::ops::OpError;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
use windows_sys::Win32::Storage::FileSystem::{GetLogicalDrives, MoveFileExW};
use windows_sys::Win32::UI::Shell::{
    SHFileOperationW, ShellExecuteW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
    FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// UTF-16 with a terminating NUL; refuses interior NULs.
fn wide(s: &OsStr) -> Result<Vec<u16>, OpError> {
    let mut v: Vec<u16> = s.encode_wide().collect();
    if v.contains(&0) {
        return Err(OpError::InvalidName(
            fx_core::naming::NameError::IllegalChar,
        ));
    }
    v.push(0);
    Ok(v)
}

/// Absolute path as the shell wants it.
fn absolute(path: &Path) -> Result<PathBuf, OpError> {
    if path.is_absolute() {
        Ok(path.to_path_buf())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// `ShellExecuteW(open)` on a path: the same thing double-clicking in Explorer does.
pub fn shell_open(path: &Path) -> Result<(), OpError> {
    let file = wide(absolute(path)?.as_os_str())?;
    let verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: all pointers are to NUL-terminated buffers that outlive the call; null is allowed
    // for the parameter and directory arguments.
    let code = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    // Values above 32 mean success; small values are error codes.
    match code {
        c if c > 32 => Ok(()),
        2 | 3 => Err(OpError::NotFound),
        5 => Err(OpError::PermissionDenied),
        31 => Err(OpError::Unsupported(
            "no program is associated with this file type".into(),
        )),
        c => Err(OpError::Io(format!(
            "the shell refused to open the item (code {c})"
        ))),
    }
}

/// Send one item to the Recycle Bin without the shell's own confirmation
/// dialog (the app already asked). `FOF_WANTNUKEWARNING` keeps the shell's
/// warning when an item cannot be recycled and would be destroyed instead,
/// which happens on removable and network drives.
pub fn recycle(path: &Path) -> Result<(), OpError> {
    let abs = absolute(path)?;
    if !crate::ops::exists_no_follow(&abs) {
        return Err(OpError::NotFound);
    }
    // pFrom is a list of NUL-terminated paths ended by an extra NUL.
    let mut from = wide(abs.as_os_str())?;
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_WANTNUKEWARNING
            | FOF_SILENT
            | FOF_NOERRORUI) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `op` and the buffer it points to live for the duration of the call.
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc == 0 && op.fAnyOperationsAborted == 0 {
        Ok(())
    } else if op.fAnyOperationsAborted != 0 {
        Err(OpError::Cancelled)
    } else {
        Err(match rc {
            0x5 | 0x78 => OpError::PermissionDenied,
            0x2 | 0x3 | 0x402 => OpError::NotFound,
            other => OpError::Io(format!(
                "the Recycle Bin refused the item (code {other:#x})"
            )),
        })
    }
}

/// Every drive letter that currently exists, as `X:\`.
pub fn logical_drives() -> Vec<PathBuf> {
    // SAFETY: no arguments, returns a bitmask.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|bit| mask & (1 << bit) != 0)
        .map(|bit| PathBuf::from(format!("{}:\\", (b'A' + bit as u8) as char)))
        .collect()
}

/// Rename `from` to `to`, failing with `OpError::Exists` if `to` exists.
///
/// `std::fs::rename` passes `MOVEFILE_REPLACE_EXISTING` on Windows and so
/// silently overwrites; this call passes no flags, so the check and the
/// move are one atomic operation on the same volume.
pub fn rename_no_replace(from: &Path, to: &Path) -> Result<(), OpError> {
    let from_w = wide(from.as_os_str())?;
    let to_w = wide(to.as_os_str())?;
    // SAFETY: both strings are NUL-terminated and live for the call; flags 0
    // means "fail if the destination exists".
    let ok = unsafe { MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0) };
    if ok != 0 {
        return Ok(());
    }
    // SAFETY: plain thread-local error read.
    let code = unsafe { GetLastError() };
    if code == ERROR_ALREADY_EXISTS || code == ERROR_FILE_EXISTS {
        return Err(OpError::Exists);
    }
    Err(OpError::Io(
        std::io::Error::from_raw_os_error(code as i32).to_string(),
    ))
}
