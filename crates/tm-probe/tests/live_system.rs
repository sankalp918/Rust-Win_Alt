//! Integration tests against the real operating system. They run on Linux
//! in CI and on Windows on a developer machine; both paths use the same code.

use std::time::Duration;
use tm_core::model::ProcessKey;
use tm_core::policy::TerminationPolicy;
use tm_core::source::{ControlError, ProcessControl, ProcessSource};
use tm_probe::{SysinfoControl, SysinfoSource};

fn own_pid() -> u32 {
    std::process::id()
}

#[test]
fn sample_contains_this_process_with_plausible_values() {
    let mut src = SysinfoSource::new().expect("probe init");
    let snap = src.sample(1);
    assert_eq!(snap.seq(), 1);
    let me = snap.find_by_pid(own_pid()).expect("own process is listed");
    assert!(me.memory_bytes > 0, "resident memory is known");
    assert!(me.key.start_time() > 0, "creation time is known");
    assert!(!me.name.is_empty());
    let sys = snap.system();
    assert!(sys.memory_total_bytes > 0);
    assert!(sys.memory_used_bytes <= sys.memory_total_bytes);
    assert!(!sys.cpu_per_core.is_empty(), "per-core data is present");
    assert!(sys.cpu_per_core.len() == src.core_count());
}

#[test]
fn second_sample_has_sane_cpu_and_rates() {
    let mut src = SysinfoSource::new().expect("probe init");
    let _ = src.sample(1);
    // Burn a little CPU so the second reading is not trivially zero everywhere.
    let mut x = 0u64;
    let t = std::time::Instant::now();
    while t.elapsed() < Duration::from_millis(250) {
        x = x.wrapping_mul(31).wrapping_add(7);
    }
    assert!(x != 1);
    let snap = src.sample(2);
    assert_eq!(snap.seq(), 2);
    for p in snap.processes() {
        assert!(
            p.cpu_percent >= 0.0 && p.cpu_percent <= 100.0 + 1e-3,
            "{} cpu {} must be normalised to total capacity",
            p.name,
            p.cpu_percent
        );
    }
    let total = snap.system().cpu_total_percent;
    assert!((0.0..=100.0 + 1e-3).contains(&total), "total cpu {total}");
}

#[test]
fn terminate_refuses_self_and_system_pids() {
    let ctl = SysinfoControl::new(TerminationPolicy::for_current_platform(own_pid()));
    let mut src = SysinfoSource::new().unwrap();
    let snap = src.sample(1);
    let me = snap.find_by_pid(own_pid()).unwrap().key;
    assert!(matches!(ctl.terminate(me), Err(ControlError::Protected(_))));
    assert!(matches!(
        ctl.terminate(ProcessKey::new(0, 1)),
        Err(ControlError::Protected(_))
    ));
}

#[test]
fn terminate_reports_gone_for_unknown_pid_and_reused_for_wrong_start_time() {
    let ctl = SysinfoControl::new(TerminationPolicy::for_current_platform(own_pid()));
    // PIDs this high are vanishingly unlikely to exist on either platform.
    assert_eq!(
        ctl.terminate(ProcessKey::new(4_000_000, 1)),
        Err(ControlError::Gone)
    );
    // A child we control, but with a deliberately wrong start time.
    let mut child = spawn_sleeper();
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        ctl.terminate(ProcessKey::new(pid, 1)),
        Err(ControlError::PidReused)
    );
    child.kill().ok();
    child.wait().ok();
}

#[test]
fn terminate_ends_a_child_process_when_key_matches() {
    let ctl = SysinfoControl::new(TerminationPolicy::for_current_platform(own_pid()));
    let mut child = spawn_sleeper();
    let pid = child.id();
    let mut src = SysinfoSource::new().unwrap();
    let key = (0..20)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            src.sample(1).find_by_pid(pid).map(|p| p.key)
        })
        .expect("child visible to probe");
    assert_eq!(ctl.terminate(key), Ok(()));
    let status = child.wait().expect("child reaped");
    assert!(!status.success(), "child was killed, not exited normally");
    assert_eq!(ctl.terminate(key), Err(ControlError::Gone));
}

fn spawn_sleeper() -> std::process::Child {
    #[cfg(windows)]
    {
        std::process::Command::new("cmd")
            .args(["/C", "ping -n 60 127.0.0.1 > NUL"])
            .spawn()
            .unwrap()
    }
    #[cfg(not(windows))]
    {
        std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .unwrap()
    }
}
