//! Data model shared by the probe, the sampler loop and the UI.

use std::collections::HashMap;
use std::path::PathBuf;

/// Identity of a process that survives PID reuse.
///
/// Two processes with the same PID but different creation times are
/// different processes. Every action on a process must be checked against
/// the key captured when the user selected it, never the bare PID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ProcessKey {
    pid: u32,
    start_time: u64,
}

impl ProcessKey {
    /// Build a key from a PID and the process creation time (seconds since the Unix epoch).
    pub fn new(pid: u32, start_time: u64) -> Self {
        Self { pid, start_time }
    }

    /// Operating system process identifier.
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// Creation time in seconds since the Unix epoch, as reported by the OS.
    pub fn start_time(&self) -> u64 {
        self.start_time
    }
}

/// Coarse scheduler state of a process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessStatus {
    /// Runnable or running.
    Running,
    /// Sleeping or waiting.
    Sleeping,
    /// Suspended / stopped.
    Stopped,
    /// Exited but not yet reaped.
    Zombie,
    /// Anything else the OS reports.
    Unknown,
}

/// One process as observed in a single sample.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessInfo {
    /// Stable identity.
    pub key: ProcessKey,
    /// Short name, typically the executable file name.
    pub name: String,
    /// Full executable path when readable.
    pub exe: Option<PathBuf>,
    /// Parent PID when known.
    pub parent: Option<u32>,
    /// Owning user when readable.
    pub user: Option<String>,
    /// CPU usage in percent of one core (so 100% * core count is the ceiling).
    pub cpu_percent: f32,
    /// Resident memory in bytes.
    pub memory_bytes: u64,
    /// Disk read throughput since the previous sample.
    pub disk_read_bytes_per_sec: u64,
    /// Disk write throughput since the previous sample.
    pub disk_write_bytes_per_sec: u64,
    /// Scheduler state.
    pub status: ProcessStatus,
}

/// Whole-system counters for one sample.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SystemInfo {
    /// Average CPU usage across all cores, percent.
    pub cpu_total_percent: f32,
    /// Per-core CPU usage, percent.
    pub cpu_per_core: Vec<f32>,
    /// Installed physical memory.
    pub memory_total_bytes: u64,
    /// Memory in use.
    pub memory_used_bytes: u64,
    /// Swap / page file size.
    pub swap_total_bytes: u64,
    /// Swap / page file in use.
    pub swap_used_bytes: u64,
    /// Seconds since boot.
    pub uptime_secs: u64,
}

impl SystemInfo {
    /// Memory usage as a percentage; zero when the total is unknown.
    pub fn memory_percent(&self) -> f32 {
        if self.memory_total_bytes == 0 {
            0.0
        } else {
            (self.memory_used_bytes as f64 / self.memory_total_bytes as f64 * 100.0) as f32
        }
    }
}

/// One complete observation of the system.
///
/// Snapshots are immutable once built and are shared between the sampler
/// thread and the UI behind an `Arc`.
#[derive(Clone, Debug)]
pub struct Snapshot {
    seq: u64,
    system: SystemInfo,
    processes: Vec<ProcessInfo>,
    by_pid: HashMap<u32, usize>,
}

impl Snapshot {
    /// Build a snapshot. Duplicate PIDs collapse to the last entry seen.
    pub fn new(seq: u64, system: SystemInfo, processes: Vec<ProcessInfo>) -> Self {
        let mut by_pid: HashMap<u32, usize> = HashMap::with_capacity(processes.len());
        let mut deduped: Vec<ProcessInfo> = Vec::with_capacity(processes.len());
        for p in processes {
            match by_pid.get(&p.key.pid) {
                Some(&idx) => deduped[idx] = p,
                None => {
                    by_pid.insert(p.key.pid, deduped.len());
                    deduped.push(p);
                }
            }
        }
        Self {
            seq,
            system,
            processes: deduped,
            by_pid,
        }
    }

    /// Monotonic sample number, increasing by one per sample.
    pub fn seq(&self) -> u64 {
        self.seq
    }

    /// System-wide counters.
    pub fn system(&self) -> &SystemInfo {
        &self.system
    }

    /// All processes in this sample, in no particular order.
    pub fn processes(&self) -> &[ProcessInfo] {
        &self.processes
    }

    /// Find a process by its full key. Returns `None` if the PID was reused.
    pub fn find(&self, key: ProcessKey) -> Option<&ProcessInfo> {
        self.find_by_pid(key.pid).filter(|p| p.key == key)
    }

    /// Find a process by PID alone. Prefer [`Snapshot::find`] for anything that acts on the process.
    pub fn find_by_pid(&self, pid: u32) -> Option<&ProcessInfo> {
        self.by_pid.get(&pid).map(|&i| &self.processes[i])
    }
}

/// Format a byte count with a binary unit, one decimal above bytes.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 7] = ["B", "KB", "MB", "GB", "TB", "PB", "EB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc_(pid: u32, start: u64, name: &str) -> ProcessInfo {
        ProcessInfo {
            key: ProcessKey::new(pid, start),
            name: name.to_string(),
            exe: None,
            parent: None,
            user: None,
            cpu_percent: 0.0,
            memory_bytes: 0,
            disk_read_bytes_per_sec: 0,
            disk_write_bytes_per_sec: 0,
            status: ProcessStatus::Running,
        }
    }

    #[test]
    fn process_key_requires_matching_start_time() {
        let a = ProcessKey::new(1234, 100);
        let same = ProcessKey::new(1234, 100);
        let reused_pid = ProcessKey::new(1234, 999);
        assert_eq!(a, same);
        assert_ne!(
            a, reused_pid,
            "a reused PID with a new start time is a different process"
        );
        assert_eq!(a.pid(), 1234);
        assert_eq!(a.start_time(), 100);
    }

    #[test]
    fn snapshot_lookup_by_key_rejects_reused_pid() {
        let snap = Snapshot::new(
            1,
            SystemInfo::default(),
            vec![proc_(10, 5, "a"), proc_(20, 6, "b")],
        );
        assert_eq!(
            snap.find(ProcessKey::new(10, 5)).map(|p| p.name.as_str()),
            Some("a")
        );
        assert!(
            snap.find(ProcessKey::new(10, 7)).is_none(),
            "same PID, different birth: not found"
        );
        assert!(snap.find(ProcessKey::new(99, 5)).is_none());
        assert_eq!(snap.find_by_pid(20).map(|p| p.name.as_str()), Some("b"));
    }

    #[test]
    fn snapshot_rejects_duplicate_pids() {
        let snap = Snapshot::new(
            1,
            SystemInfo::default(),
            vec![proc_(10, 5, "a"), proc_(10, 6, "dup")],
        );
        // The later entry wins; there is exactly one process with that PID.
        assert_eq!(snap.processes().len(), 1);
        assert_eq!(snap.find_by_pid(10).map(|p| p.name.as_str()), Some("dup"));
    }

    #[test]
    fn snapshot_sequence_and_counts() {
        let snap = Snapshot::new(7, SystemInfo::default(), vec![proc_(1, 1, "x")]);
        assert_eq!(snap.seq(), 7);
        assert_eq!(snap.processes().len(), 1);
    }

    #[test]
    fn system_info_memory_percent_handles_zero_total() {
        let mut s = SystemInfo::default();
        assert_eq!(s.memory_percent(), 0.0);
        s.memory_total_bytes = 200;
        s.memory_used_bytes = 50;
        assert!((s.memory_percent() - 25.0).abs() < f32::EPSILON);
    }

    #[test]
    fn format_bytes_is_human_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(1_536_000), "1.5 MB");
        assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GB");
        assert_eq!(format_bytes(u64::MAX), "16.0 EB");
    }
}
