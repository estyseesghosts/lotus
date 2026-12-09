//! Portable lifecycle for the one shared desktop host per storage root (phase 4.4/4.5).
//!
//! The host owns a supervisor, a window and one MCP transport. Ordinary desktop launches
//! start it or ask it to activate; a stdio MCP bridge attaches to it. Endpoint discovery is
//! separate from compatibility: the endpoint names the canonical root and the local user,
//! while a versioned state document records what the host actually serves.
//!
//! The state document is not a PID file. It carries the process identity, the lifecycle
//! state and the request policy, so a waiting bridge can tell `starting` from `failed`,
//! report the cause, and stop when the host is quitting. A recorded process that is gone is
//! treated as absent, which lets the next launch reclaim the root.
//!
//! Platform transports live in [`crate::local_mcp`] (Windows named pipe) and
//! [`crate::local_socket`] (Linux Unix-domain socket); both are re-exported here so the
//! desktop has one endpoint type.

use std::time::Duration;

pub(crate) mod bridge;
pub(crate) mod handshake;
mod process_liveness;
mod request_policy;
pub(crate) mod serve;
mod spawn;
mod state_document;

#[cfg(windows)]
pub use crate::local_mcp::Endpoint;
#[cfg(unix)]
pub use crate::local_socket::Endpoint;
#[cfg(unix)]
pub use process_liveness::effective_uid;
pub use process_liveness::pid_alive;
pub use request_policy::{check_compatible, BackendKind, Blocked, PolicyDigest, RequestPolicy};
pub use spawn::{await_ready, root_busy, wait_or_spawn};
pub use state_document::{
    clear_state, current_instance, live_state, read_state, state_path, write_state, HostState,
    InstanceId, StateDocument,
};

/// Version of the lifecycle document. Old documents are ignored, not interpreted.
pub const STATE_VERSION: u32 = 3;
/// Version of the transport naming scheme and compatibility rules.
pub const HANDSHAKE_VERSION: u32 = 2;
/// Longest wait for a genuinely starting host.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use super::*;
    use lotus_session::supervisor::HostConfig;

    fn config(root: &Path) -> HostConfig {
        HostConfig::new("/packages/runtimes/citnlo/ctr-worker", root)
    }

    #[test]
    fn state_round_trips_and_a_dead_owner_is_not_live() {
        let root = std::env::temp_dir().join(format!("lotus-state-{}", std::process::id()));
        fs::create_dir_all(&root).expect("root");
        let policy = RequestPolicy::of(&config(&root), BackendKind::Citnlo);
        write_state(&root, &policy, HostState::Starting, None).expect("write");
        let document = read_state(&root).expect("read");
        assert_eq!(document.state, HostState::Starting);
        assert_eq!(document.policy, policy);
        assert_eq!(
            document.policy_digest,
            policy.digest(),
            "digest round-trips"
        );
        assert_eq!(
            document.instance,
            current_instance(),
            "instance is this process's"
        );
        assert!(live_state(&root).is_some());
        let mut dead = document;
        dead.pid = u32::MAX;
        let bytes = serde_json::to_vec(&dead).expect("serialize");
        fs::write(state_path(&root), bytes).expect("write dead");
        assert!(live_state(&root).is_none());
        clear_state(&root).expect("clear");
        crate::cleanup::remove_dir_if_present(root).expect("remove the test directory");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_zombie_host_is_not_live() {
        let mut child = std::process::Command::new("true").spawn().expect("spawn");
        let pid = child.id();
        // `true` exits immediately; without a wait it remains a zombie in /proc.
        for _ in 0..100 {
            if !pid_alive(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!pid_alive(pid), "a zombie must not look like a live host");
        child.wait().expect("reap the test host child");
    }

    #[test]
    fn narrower_requests_are_reported_with_the_differing_setting() {
        let root = std::env::temp_dir().join(format!("lotus-compat-{}", std::process::id()));
        fs::create_dir_all(&root).expect("root");
        let mut served = RequestPolicy::of(&config(&root), BackendKind::Citnlo);
        let mut requested = served.clone();
        requested.allow_control = true;
        assert!(matches!(
            check_compatible(
                &StateDocument {
                    version: STATE_VERSION,
                    instance: InstanceId(0),
                    pid: std::process::id(),
                    state: HostState::Ready,
                    error: None,
                    storage_root: root.clone(),
                    policy_digest: served.digest(),
                    policy: served.clone(),
                },
                &requested,
                &root
            ),
            Err(Blocked::Incompatible(message)) if message.contains("allow_control")
        ));
        // A host may approve more content than a client asked for; the client must not be
        // granted it silently.
        served.allow_control = requested.allow_control;
        served
            .assets
            .insert("added".into(), root.join("added.3dsx"));
        assert!(matches!(
            check_compatible(
                &StateDocument {
                    version: STATE_VERSION,
                    instance: InstanceId(0),
                    pid: std::process::id(),
                    state: HostState::Ready,
                    error: None,
                    storage_root: root.clone(),
                    policy_digest: served.digest(),
                    policy: served,
                },
                &requested,
                &root
            ),
            Err(Blocked::Incompatible(message)) if message.contains("added")
        ));
        crate::cleanup::remove_dir_if_present(root).expect("remove the test directory");
    }
}
