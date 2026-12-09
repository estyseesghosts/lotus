//! Host process liveness for a recorded PID: it must exist and not be a
//! zombie. A zombie still answers `kill(pid, 0)` until its parent reaps it,
//! but it cannot serve requests, so a killed host must not keep looking live
//! to a waiting launch.

use std::fs;

use crate::platform::process_identity::process_exists;

/// Whether a recorded host process is still alive.
#[must_use]
pub(crate) fn pid_alive(pid: u32) -> bool {
    process_exists(pid) && !zombie(pid)
}

/// Whether `pid` is a zombie waiting to be reaped.
#[cfg(target_os = "linux")]
fn zombie(pid: u32) -> bool {
    // `state` follows the parenthesized command name; the name may itself contain ')'.
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next())
        == Some('Z')
}

#[cfg(not(target_os = "linux"))]
fn zombie(_pid: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_and_out_of_range_pids_are_not_live() {
        assert!(!pid_alive(0), "pid 0 is never a host process");
        assert!(
            !pid_alive(u32::MAX),
            "a pid beyond the platform's range is not live"
        );
    }

    #[test]
    fn this_process_is_live() {
        assert!(
            pid_alive(std::process::id()),
            "the test process itself is alive"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_zombie_is_not_live() {
        let mut child = std::process::Command::new("true").spawn().expect("spawn");
        let pid = child.id();
        // `true` exits immediately; without a wait it remains a zombie in /proc.
        let mut waited = false;
        for _ in 0..100 {
            if !pid_alive(pid) {
                waited = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(waited, "a zombie must not look like a live host");
        child.wait().expect("reap the test host child");
    }
}
