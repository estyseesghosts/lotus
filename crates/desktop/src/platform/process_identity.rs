//! Raw OS process identity: the effective UID and an existence probe.
//!
//! `kill(pid, 0)`, `geteuid` and `OpenProcess` have no safe binding in our
//! dependencies (`libc` and `windows` expose the raw FFI), so calling them
//! requires `unsafe`. Performance is not the reason for the wrapper: each call
//! runs once per probe. This leaf keeps the unsafe calls in one place and
//! exposes safe functions; the liveness policy (zombie detection) lives in
//! `shared_host::process_liveness`.

/// Whether a process with `pid` exists (or belongs to another user).
#[must_use]
pub(crate) fn process_exists(pid: u32) -> bool {
    process_exists_impl(pid)
}

#[cfg(unix)]
fn process_exists_impl(pid: u32) -> bool {
    // Signal 0 probes existence and permission only. `kill(-1, 0)` would probe every
    // process, so reject values that cannot be a real pid before narrowing.
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 performs no action; it only reports whether the pid exists
    // and whether this process may signal it.
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(windows)]
fn process_exists_impl(pid: u32) -> bool {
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
fn process_exists_impl(_pid: u32) -> bool {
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
