//! Windows-native process termination.
//!
//! `sysinfo` ends processes on Windows by spawning `taskkill.exe /PID n`,
//! which acts on a bare PID and resolves the executable through the normal
//! search path. Here we open the process ourselves, verify its creation time
//! while holding the handle (the PID cannot be reused while a handle is open)
//! and terminate through that same handle.
//!
//! This is the only module in the workspace that uses `unsafe`; every call is
//! a plain Win32 function with checked return values.
#![allow(unsafe_code)]

use crate::win_time::filetime_to_unix_secs;
use tm_core::source::ControlError;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER, FILETIME, HANDLE,
    STILL_ACTIVE,
};
use windows_sys::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, TerminateProcess,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
};

/// Owned process handle closed on drop.
struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from a successful OpenProcess and is closed once.
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Terminate `pid` only if its creation time still equals `expected_start_time`.
pub fn terminate(pid: u32, expected_start_time: u64) -> Result<(), ControlError> {
    // SAFETY: OpenProcess has no memory-safety preconditions; a null result is checked.
    let raw = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if raw.is_null() {
        // SAFETY: reading the thread's last-error value.
        return Err(match unsafe { GetLastError() } {
            ERROR_INVALID_PARAMETER => ControlError::Gone,
            ERROR_ACCESS_DENIED => ControlError::PermissionDenied,
            code => ControlError::Os(format!("OpenProcess failed with code {code}")),
        });
    }
    let handle = Handle(raw);

    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut creation, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: all four out-pointers are valid, writable FILETIME values for the call's duration.
    let ok = unsafe { GetProcessTimes(handle.0, &mut creation, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        // SAFETY: reading the thread's last-error value.
        let code = unsafe { GetLastError() };
        return Err(ControlError::Os(format!(
            "GetProcessTimes failed with code {code}"
        )));
    }
    if filetime_to_unix_secs(creation.dwHighDateTime, creation.dwLowDateTime) != expected_start_time
    {
        return Err(ControlError::PidReused);
    }

    // SAFETY: valid handle opened with PROCESS_TERMINATE.
    if unsafe { TerminateProcess(handle.0, 1) } != 0 {
        return Ok(());
    }
    // SAFETY: reading the thread's last-error value.
    let code = unsafe { GetLastError() };
    let mut exit_code: u32 = 0;
    // SAFETY: valid handle and a valid out-pointer.
    let queried = unsafe { GetExitCodeProcess(handle.0, &mut exit_code) };
    if queried != 0 && exit_code != STILL_ACTIVE as u32 {
        // It exited on its own between our checks; the outcome the user wanted.
        return Ok(());
    }
    Err(match code {
        ERROR_ACCESS_DENIED => ControlError::PermissionDenied,
        other => ControlError::Os(format!("TerminateProcess failed with code {other}")),
    })
}
