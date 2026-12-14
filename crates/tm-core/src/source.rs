//! Traits the operating system probe implements.

use crate::model::{ProcessKey, Snapshot};
use crate::policy::Protected;
use std::fmt;

/// Produces snapshots of the running system.
///
/// Implemented once per operating system in the probe crate and by fakes in
/// tests. `seq` is assigned by the sampler and must be stored in the snapshot.
pub trait ProcessSource: Send {
    /// Take one sample. Called from the sampler thread only.
    fn sample(&mut self, seq: u64) -> Snapshot;
}

/// Acts on processes. Every method re-validates the key against the live
/// system so a reused PID is never touched.
pub trait ProcessControl: Send + Sync {
    /// Terminate the process identified by `key`.
    fn terminate(&self, key: ProcessKey) -> Result<(), ControlError>;
}

/// Why an action on a process failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ControlError {
    /// Refused by [`crate::policy::TerminationPolicy`].
    Protected(Protected),
    /// The process has already exited.
    Gone,
    /// The PID now belongs to a different process.
    PidReused,
    /// The operating system denied access (usually needs elevation).
    PermissionDenied,
    /// Any other operating system error, already formatted.
    Os(String),
}

impl fmt::Display for ControlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ControlError::Protected(p) => f.write_str(p.message()),
            ControlError::Gone => f.write_str("The process has already exited."),
            ControlError::PidReused => f.write_str(
                "The process exited and its PID was reused by another program. Nothing was ended.",
            ),
            ControlError::PermissionDenied => {
                f.write_str("Access denied. Ending this process needs administrator rights.")
            }
            ControlError::Os(msg) => write!(f, "The operating system reported an error: {msg}"),
        }
    }
}

impl std::error::Error for ControlError {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Snapshot, SystemInfo};

    struct Fake(u32);
    impl ProcessSource for Fake {
        fn sample(&mut self, seq: u64) -> Snapshot {
            self.0 += 1;
            Snapshot::new(seq, SystemInfo::default(), vec![])
        }
    }

    #[test]
    fn source_is_object_safe_and_assigns_seq() {
        let mut s: Box<dyn ProcessSource> = Box::new(Fake(0));
        assert_eq!(s.sample(5).seq(), 5);
        assert_eq!(s.sample(6).seq(), 6);
    }

    #[test]
    fn control_error_messages_are_user_facing() {
        for e in [
            ControlError::Gone,
            ControlError::PidReused,
            ControlError::PermissionDenied,
            ControlError::Protected(crate::policy::Protected::Self_),
            ControlError::Os("boom".into()),
        ] {
            assert!(!e.to_string().is_empty());
        }
        assert!(ControlError::Os("boom".into()).to_string().contains("boom"));
    }
}
