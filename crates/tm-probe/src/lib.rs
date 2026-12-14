//! Operating system probe: the only crate allowed to read live process data.
//!
//! Built on the `sysinfo` crate so the same code runs on Windows and Linux.
//! Nothing here needs elevation; processes the current user cannot read
//! simply report fewer details.
//!
//! `unsafe` is denied crate-wide and allowed in exactly one module,
//! `win_terminate`, which wraps four Win32 calls.
#![deny(unsafe_code)]
#![warn(missing_docs)]

#[cfg(windows)]
mod win_terminate;
pub mod win_time;

use std::collections::HashMap;
use std::time::Instant;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind, Users};
use tm_core::model::{ProcessInfo, ProcessKey, ProcessStatus, Snapshot, SystemInfo};
use tm_core::policy::TerminationPolicy;
use tm_core::source::{ControlError, ProcessControl, ProcessSource};

/// Live system sampler.
pub struct SysinfoSource {
    sys: System,
    users: Users,
    user_names: HashMap<String, Option<String>>,
    last_sample: Option<Instant>,
    core_count: usize,
}

impl SysinfoSource {
    /// Initialise the probe. Fails only if the OS refuses basic system queries.
    pub fn new() -> Result<Self, String> {
        let mut sys = System::new().map_err(|e| e.to_string())?;
        sys.refresh_cpu_all();
        let users = Users::new_with_refreshed_list().map_err(|e| e.to_string())?;
        let core_count = sys.cpus().len().max(1);
        Ok(Self {
            sys,
            users,
            user_names: HashMap::new(),
            last_sample: None,
            core_count,
        })
    }

    /// Logical CPU count used to normalise per-process CPU to total capacity.
    pub fn core_count(&self) -> usize {
        self.core_count
    }

    fn refresh_kind() -> ProcessRefreshKind {
        ProcessRefreshKind::nothing()
            .with_cpu()
            .with_memory()
            .with_disk_usage()
            .with_user(UpdateKind::OnlyIfNotSet)
            .with_exe(UpdateKind::OnlyIfNotSet)
    }

    fn user_name(&mut self, uid: &sysinfo::Uid) -> Option<String> {
        let key = uid.to_string();
        if let Some(cached) = self.user_names.get(&key) {
            return cached.clone();
        }
        let name = self.users.get_user_by_id(uid).map(|u| u.name().to_string());
        self.user_names.insert(key, name.clone());
        name
    }
}

impl ProcessSource for SysinfoSource {
    fn sample(&mut self, seq: u64) -> Snapshot {
        let now = Instant::now();
        let elapsed = self
            .last_sample
            .map(|t| now.duration_since(t).as_secs_f64())
            .unwrap_or(0.0);
        self.last_sample = Some(now);

        self.sys.refresh_cpu_usage();
        self.sys.refresh_memory();
        self.sys
            .refresh_processes_specifics(ProcessesToUpdate::All, true, Self::refresh_kind());
        self.core_count = self.sys.cpus().len().max(1);
        let cores = self.core_count as f32;

        let mut processes = Vec::with_capacity(self.sys.processes().len());
        // Collect first, then resolve user names, to keep the borrow checker happy.
        let raw: Vec<(ProcessInfo, Option<sysinfo::Uid>)> = self
            .sys
            .processes()
            .values()
            .map(|p| {
                let disk = p.disk_usage();
                let rate = |bytes: u64| {
                    if elapsed > 0.0 {
                        (bytes as f64 / elapsed) as u64
                    } else {
                        0
                    }
                };
                let info = ProcessInfo {
                    key: ProcessKey::new(p.pid().as_u32(), p.start_time()),
                    name: p.name().to_string_lossy().into_owned(),
                    exe: p.exe().map(|e| e.to_path_buf()),
                    parent: p.parent().map(|pp| pp.as_u32()),
                    user: None,
                    cpu_percent: (p.cpu_usage() / cores).clamp(0.0, 100.0),
                    memory_bytes: p.memory(),
                    disk_read_bytes_per_sec: rate(disk.read_bytes),
                    disk_write_bytes_per_sec: rate(disk.written_bytes),
                    status: map_status(p.status()),
                };
                (info, p.user_id().cloned())
            })
            .collect();
        for (mut info, uid) in raw {
            info.user = uid.as_ref().and_then(|u| self.user_name(u));
            processes.push(info);
        }

        let system = SystemInfo {
            cpu_total_percent: self.sys.global_cpu_usage().clamp(0.0, 100.0),
            cpu_per_core: self
                .sys
                .cpus()
                .iter()
                .map(|c| c.usage().clamp(0.0, 100.0))
                .collect(),
            memory_total_bytes: self.sys.total_memory(),
            memory_used_bytes: self.sys.used_memory(),
            swap_total_bytes: self.sys.total_swap(),
            swap_used_bytes: self.sys.used_swap(),
            uptime_secs: System::uptime().unwrap_or(0),
        };
        Snapshot::new(seq, system, processes)
    }
}

fn map_status(s: sysinfo::ProcessStatus) -> ProcessStatus {
    use sysinfo::ProcessStatus as S;
    match s {
        S::Run | S::Idle => ProcessStatus::Running,
        S::Sleep | S::UninterruptibleDiskSleep | S::Waking | S::Parked | S::LockBlocked => {
            ProcessStatus::Sleeping
        }
        S::Stop | S::Tracing => ProcessStatus::Stopped,
        S::Zombie | S::Dead | S::Wakekill => ProcessStatus::Zombie,
        _ => ProcessStatus::Unknown,
    }
}

/// Terminates processes after re-validating identity and policy.
pub struct SysinfoControl {
    policy: TerminationPolicy,
}

impl SysinfoControl {
    /// Create a controller enforcing `policy`.
    pub fn new(policy: TerminationPolicy) -> Self {
        Self { policy }
    }
}

impl ProcessControl for SysinfoControl {
    fn terminate(&self, key: ProcessKey) -> Result<(), ControlError> {
        // Policy first: a protected PID is refused even before looking it up.
        if let Err(p) = self.policy.check("", key.pid()) {
            return Err(ControlError::Protected(p));
        }
        // Fresh, minimal query for just this PID so the check is current.
        let mut sys = System::new().map_err(|e| ControlError::Os(e.to_string()))?;
        let pid = Pid::from_u32(key.pid());
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        let proc_ = sys.process(pid).ok_or(ControlError::Gone)?;
        if proc_.start_time() != key.start_time() {
            return Err(ControlError::PidReused);
        }
        let name = proc_.name().to_string_lossy();
        self.policy
            .check(&name, key.pid())
            .map_err(ControlError::Protected)?;

        self.os_terminate(proc_, pid, key)
    }
}

impl SysinfoControl {
    /// Identity-safe path: the handle pins the PID while we re-check the
    /// creation time, then terminates through that same handle.
    #[cfg(windows)]
    fn os_terminate(
        &self,
        _proc: &sysinfo::Process,
        _pid: Pid,
        key: ProcessKey,
    ) -> Result<(), ControlError> {
        win_terminate::terminate(key.pid(), key.start_time())
    }

    /// Unix: SIGKILL by PID, then classify a refusal.
    #[cfg(not(windows))]
    fn os_terminate(
        &self,
        proc_: &sysinfo::Process,
        pid: Pid,
        key: ProcessKey,
    ) -> Result<(), ControlError> {
        if proc_.kill() {
            return Ok(());
        }
        self.classify_refusal(pid, key)
    }
}

#[cfg(not(windows))]
impl SysinfoControl {
    /// kill() only says "no". Distinguish "already gone" from "refused".
    fn classify_refusal(&self, pid: Pid, key: ProcessKey) -> Result<(), ControlError> {
        let mut again = System::new().map_err(|e| ControlError::Os(e.to_string()))?;
        again.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing(),
        );
        match again.process(pid) {
            None => Ok(()),
            Some(p) if p.start_time() != key.start_time() => Ok(()),
            Some(_) => Err(ControlError::PermissionDenied),
        }
    }
}
