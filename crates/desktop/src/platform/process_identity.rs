//! Process identity and liveness for recorded host PIDs.
//!
//! This wraps OS facilities: `kill(pid, 0)`, `geteuid` and `OpenProcess` have
//! no safe binding in our dependencies (`libc` and `windows` expose the raw
//! FFI), so calling them requires `unsafe`. Performance is not the reason for
//! the wrapper: each call runs once per probe, and the logic around it (zombie
//! detection, exit-code checks) does the actual work. The leaf keeps the unsafe
//! calls in one place and exposes safe `pid_alive` and `effective_uid`.

use std::fs;

/// Whether a recorded host process is still alive.
#[must_use]
pub(crate) fn pid_alive(pid: u32) -> bool {
    pid_alive_impl(pid)
}

#[cfg(unix)]
fn pid_alive_impl(pid: u32) -> bool {
    // Signal 0 probes existence and permission only. `kill(-1, 0)` would probe every
    // process, so reject values that cannot be a real pid before narrowing.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // A zombie still answers signal 0 until its parent reaps it, but it cannot serve
    // requests; a killed host must not keep looking live to a waiting launch.
    if zombie_impl(pid) {
        return false;
    }
    // SAFETY: kill(pid, 0) has no side effects.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn pid_alive_impl(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: the process handle is closed before return.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0;
        let ok = GetExitCodeProcess(process, &mut code).is_ok();
        drop(CloseHandle(process));
        ok && code == STILL_ACTIVE.0 as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn pid_alive_impl(_pid: u32) -> bool {
    false
}

/// Whether `pid` is a zombie waiting to be reaped.
#[cfg(target_os = "linux")]
fn zombie_impl(pid: u32) -> bool {
    // `state` follows the parenthesized command name; the name may itself contain ')'.
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    stat.rsplit_once(')')
        .and_then(|(_, rest)| rest.trim_start().chars().next())
        == Some('Z')
}

#[cfg(all(unix, not(target_os = "linux")))]
fn zombie_impl(_pid: u32) -> bool {
    false
}

/// Effective user ID of this process (Unix). Used to scope the socket name
/// and directory, and to check peer credentials.
#[cfg(unix)]
#[must_use]
pub(crate) fn effective_uid() -> u32 {
    // SAFETY: geteuid has no preconditions.
    unsafe { libc::geteuid() }
}
