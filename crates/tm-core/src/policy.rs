//! Safety policy: which processes the UI must refuse to terminate.
//!
//! The operating system already refuses to kill some of these, but the
//! refusal arrives as an opaque error after the user has already confirmed.
//! Checking first gives a clear message and a disabled menu item instead.

/// Why a process may not be terminated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protected {
    /// A PID the kernel reserves (idle, system, init).
    SystemPid,
    /// A core operating system process; killing it crashes or locks the machine.
    SystemName,
    /// The task manager itself.
    Self_,
}

impl Protected {
    /// Short explanation suitable for a tooltip or dialog.
    pub fn message(&self) -> &'static str {
        match self {
            Protected::SystemPid => "This is a kernel-reserved process and cannot be ended.",
            Protected::SystemName => {
                "This is a critical Windows process. Ending it would crash or lock the computer."
            }
            Protected::Self_ => {
                "You cannot end the task manager from inside itself. Close the window instead."
            }
        }
    }
}

/// Rules deciding whether a process may be terminated.
#[derive(Clone, Debug)]
pub struct TerminationPolicy {
    own_pid: u32,
    protected_pids: &'static [u32],
    protected_names: &'static [&'static str],
}

/// Windows processes whose loss takes the session or the kernel down with it.
const WINDOWS_PROTECTED_NAMES: &[&str] = &[
    "system",
    "registry",
    "memory compression",
    "secure system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
];

impl TerminationPolicy {
    /// Policy for Windows. `own_pid` is this process's PID.
    pub fn windows(own_pid: u32) -> Self {
        Self {
            own_pid,
            protected_pids: &[0, 4],
            protected_names: WINDOWS_PROTECTED_NAMES,
        }
    }

    /// Policy for Linux and other Unix-like systems.
    pub fn linux(own_pid: u32) -> Self {
        Self {
            own_pid,
            protected_pids: &[0, 1],
            protected_names: &[],
        }
    }

    /// Policy for the platform this binary was compiled for.
    pub fn for_current_platform(own_pid: u32) -> Self {
        if cfg!(windows) {
            Self::windows(own_pid)
        } else {
            Self::linux(own_pid)
        }
    }

    /// `Ok` when the process may be terminated, otherwise the reason it may not.
    pub fn check(&self, name: &str, pid: u32) -> Result<(), Protected> {
        if pid == self.own_pid {
            return Err(Protected::Self_);
        }
        if self.protected_pids.contains(&pid) {
            return Err(Protected::SystemPid);
        }
        let lower = name.trim().to_ascii_lowercase();
        if self.protected_names.contains(&lower.as_str()) {
            return Err(Protected::SystemName);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_system_processes_are_protected_case_insensitively() {
        let p = TerminationPolicy::windows(4242);
        for name in [
            "csrss.exe",
            "CSRSS.EXE",
            "wininit.exe",
            "winlogon.exe",
            "smss.exe",
            "services.exe",
            "lsass.exe",
            "System",
            "Registry",
            "Memory Compression",
            "Secure System",
        ] {
            assert!(p.check(name, 500).is_err(), "{name} must be protected");
        }
    }

    #[test]
    fn idle_and_system_pids_are_protected_regardless_of_name() {
        let p = TerminationPolicy::windows(4242);
        assert_eq!(p.check("anything", 0), Err(Protected::SystemPid));
        assert_eq!(p.check("anything", 4), Err(Protected::SystemPid));
    }

    #[test]
    fn our_own_process_is_protected() {
        let p = TerminationPolicy::windows(4242);
        assert_eq!(
            p.check("rust-task-manager.exe", 4242),
            Err(Protected::Self_)
        );
    }

    #[test]
    fn ordinary_processes_are_allowed() {
        let p = TerminationPolicy::windows(4242);
        assert_eq!(p.check("notepad.exe", 1000), Ok(()));
        assert_eq!(p.check("explorer.exe", 1001), Ok(()));
        // A look-alike name must not be protected by accident.
        assert_eq!(p.check("csrss.exe.bak", 1002), Ok(()));
        assert_eq!(p.check("mycsrss.exe", 1003), Ok(()));
    }

    #[test]
    fn linux_policy_protects_init_and_self() {
        let p = TerminationPolicy::linux(77);
        assert_eq!(p.check("systemd", 1), Err(Protected::SystemPid));
        assert_eq!(p.check("whatever", 77), Err(Protected::Self_));
        assert_eq!(p.check("bash", 1234), Ok(()));
    }

    #[test]
    fn protected_reasons_have_user_facing_text() {
        assert!(!Protected::SystemPid.message().is_empty());
        assert!(!Protected::SystemName.message().is_empty());
        assert!(!Protected::Self_.message().is_empty());
    }
}
