//! Lotus-owned settings: host configuration (`HostConfig`, read by every frontend), desktop
//! preferences (`desktop.json`, the window only), session input layouts (lotus#63) and
//! debugger request defaults (lotus#56). Defaults and bounds here are checked against
//! the owning code by tests in `lotus-session` and `lotus-desktop`, so they cannot drift apart.

use serde_json::{json, Value};

use crate::{debug_settings, input_settings};
use crate::{Apply, Availability, Descriptor, Group, Kind, Owner, Scopes, SETTINGS_BOUNDS_KEY};

#[expect(
    clippy::too_many_arguments,
    reason = "descriptor constructor mirrors the settings table columns"
)]
fn setting(
    key: &str,
    owner: Owner,
    group: Group,
    subgroup: &'static str,
    label: &str,
    description: &str,
    kind: Kind,
    default: Value,
    apply: Apply,
    source: &str,
    keywords: &[&'static str],
) -> Descriptor {
    Descriptor {
        key: key.to_string(),
        owner,
        group,
        subgroup,
        label: label.to_string(),
        description: description.to_string(),
        kind,
        default,
        // Host and desktop settings have one value per host or window, never per card.
        scopes: Scopes::GLOBAL,
        apply,
        availability: Availability::Available,
        sources: vec![source.to_string()],
        keywords: keywords.to_vec(),
    }
}

fn integer(min: i64, max: i64) -> Kind {
    Kind::Integer {
        min: Some(min),
        max: Some(max),
        choices: None,
        nullable: false,
    }
}

/// Unsigned host values: the code checks only the lower bound (`ArtifactQuota` refuses 0
/// count or bytes, `artifacts.rs`), so no upper bound is invented here.
fn at_least(min: i64) -> Kind {
    Kind::Integer {
        min: Some(min),
        max: None,
        choices: None,
        nullable: false,
    }
}

fn optional_budget() -> Kind {
    Kind::Integer {
        min: Some(0),
        max: None,
        choices: None,
        nullable: true,
    }
}

fn choice(choices: &[&str]) -> Kind {
    Kind::String {
        max_len: 32,
        choices: Some(choices.iter().map(|c| c.to_string()).collect()),
        nullable: false,
        exact_len: None,
        hex: false,
    }
}

pub(crate) fn descriptors() -> Vec<Descriptor> {
    let mut list = Vec::new();
    list.extend(host_session_descriptors());
    list.extend(host_content_descriptors());
    list.extend(host_source_descriptors());
    list.extend(host_renderer_descriptors());
    list.extend(host_permission_descriptors());
    list.extend(host_artifact_descriptors());
    list.extend(host_rewind_policy_descriptors());
    list.extend(host_snapshot_policy_descriptors());
    list.extend(host_admission_policy_descriptors());
    list.extend(desktop_layout_descriptors());
    list.extend(desktop_split_descriptors());
    list.extend(desktop_discord_descriptors());
    list.extend(input_settings::descriptors());
    list.extend(debug_settings::descriptors());
    list
}

/// Host-wide session count and storage root.
fn host_session_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::SessionsStorage;
    use Owner::Host;
    let host = "lotus_session::supervisor::HostConfig";
    vec![
        setting(
            "lotus.host.max_sessions",
            Host,
            SessionsStorage,
            "Sessions",
            "Maximum sessions",
            "Workers this host runs at once.",
            integer(1, 16),
            json!(4),
            HostStart,
            host,
            &["limit", "workers"],
        ),
        setting(
            "lotus.host.storage_root",
            Host,
            SessionsStorage,
            "Storage",
            "Storage root",
            "Guest storage: cards/<card> holds each card's SD, NAND and system data and its              saved overrides; scratch/<session> holds a secondary's copy, deleted when it ends              (logs kept after a crash). Generated files: artifacts/ holds captures under the              artifact quota, removed when the next host opens the store. Host caches:              shader-seed/ holds shader caches copied into new workers. Global defaults are              settings/global.json.",
            Kind::Json { max_bytes: 4096 },
            Value::Null,
            HostStart,
            host,
            &["storage", "folder", "location", "saves", "artifacts", "cache"],
        ),
    ]
}

/// Approved content files and directories clients may load by handle.
fn host_content_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::McpAutomation;
    use Owner::Host;
    let host = "lotus_session::supervisor::HostConfig";
    vec![
        setting(
            "lotus.host.assets",
            Host,
            McpAutomation,
            "Approved Content",
            "Approved content files",
            "Content clients may load, by handle. Clients name a handle, never a path.",
            Kind::Json { max_bytes: 65_536 },
            json!({}),
            HostStart,
            host,
            &["assets", "homebrew", "3dsx", "approved", "files"],
        ),
        setting(
            "lotus.host.asset_directories",
            Host,
            McpAutomation,
            "Approved Content",
            "Approved content directories",
            "Every .3dsx directly inside one of these is loadable as <handle>/<file>;              subdirectories are not.",
            Kind::Json { max_bytes: 65_536 },
            json!({}),
            HostStart,
            host,
            &["assets", "directory", "folder", "approved"],
        ),
    ]
}

/// Source roots source excerpts may read, with their build-time path prefixes.
fn host_source_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::DebuggingTracing;
    use Owner::Host;
    let host = "lotus_session::supervisor::HostConfig";
    vec![
        setting(
            "lotus.host.source_roots",
            Host,
            DebuggingTracing,
            "Source",
            "Source roots",
            "Local directories source excerpts may read, by handle, with the build-time path              prefix each replaces.",
            Kind::Json { max_bytes: 65_536 },
            json!({}),
            HostStart,
            host,
            &["source", "dwarf", "symbols", "path"],
        ),
    ]
}

/// Renderer choice and shader-cache seeding for new sessions.
fn host_renderer_descriptors() -> Vec<Descriptor> {
    use Apply::SessionCreate;
    use Group::{GraphicsDisplay, SessionsStorage};
    use Owner::Host;
    let host = "lotus_session::supervisor::HostConfig";
    vec![
        setting(
            "lotus.host.prefer_vulkan",
            Host,
            GraphicsDisplay,
            "Renderer",
            "Prefer Vulkan",
            "New sessions whose profile names no graphics_api use Vulkan, \
             falling back to software when the worker refuses Vulkan setup.",
            Kind::Boolean,
            json!(true),
            SessionCreate,
            host,
            &["vulkan", "renderer", "gpu"],
        ),
        setting(
            "lotus.host.shader_seed",
            Host,
            SessionsStorage,
            "Startup",
            "Seed shader caches",
            "Copy the shader cache of the last clean stop of the same \
             worker binary into each new worker root.",
            Kind::Boolean,
            json!(false),
            SessionCreate,
            host,
            &["shader", "cache", "startup"],
        ),
    ]
}

/// Whether clients and the window may change sessions at all.
fn host_permission_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::McpAutomation;
    use Owner::Host;
    let host = "lotus_session::supervisor::HostConfig";
    vec![setting(
        "lotus.host.allow_control",
        Host,
        McpAutomation,
        "Permissions",
        "Allow control",
        "Allow creating, running and changing sessions. Off makes the \
             host read-only for MCP clients and the window.",
        Kind::Boolean,
        json!(false),
        HostStart,
        host,
        &["read-only", "permissions"],
    )]
}

/// Capture quotas enforced by the artifact store.
fn host_artifact_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::McpAutomation;
    use Owner::Host;
    let quota = "lotus_session::artifacts::ArtifactQuota";
    vec![
        setting(
            "lotus.host.artifacts.max_count",
            Host,
            McpAutomation,
            "Artifacts",
            "Artifact count quota",
            "Captures kept across all sessions.",
            at_least(1),
            json!(512),
            HostStart,
            quota,
            &["captures", "quota"],
        ),
        setting(
            "lotus.host.artifacts.max_bytes",
            Host,
            McpAutomation,
            "Artifacts",
            "Artifact byte quota",
            "Bytes of captures kept across all sessions.",
            at_least(1),
            json!(512_i64 << 20),
            HostStart,
            quota,
            &["captures", "quota"],
        ),
        setting(
            "lotus.host.artifacts.lease_seconds",
            Host,
            McpAutomation,
            "Artifacts",
            "Artifact lease",
            "Seconds a new capture is protected from eviction by other \
             sessions.",
            at_least(0),
            json!(60),
            HostStart,
            quota,
            &["captures", "eviction"],
        ),
    ]
}

/// Resource policy for rewind and GPU capture.
fn host_rewind_policy_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::SessionsStorage;
    use Owner::Host;
    let policy = "lotus_session::policy::Policy";
    vec![
        setting(
            "lotus.host.policy.workload",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Workload",
            "interactive budgets expensive debugger work; batch leaves it \
             unlimited unless set.",
            choice(&["interactive", "batch"]),
            json!("interactive"),
            HostStart,
            policy,
            &["budget", "throughput"],
        ),
        setting(
            "lotus.host.policy.rewind_sessions",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Rewind sessions",
            "Sessions recording rewind checkpoints at once. Unset: 2 \
             interactive, unlimited batch; 0 is unlimited.",
            optional_budget(),
            Value::Null,
            HostStart,
            policy,
            &["rewind", "budget"],
        ),
        setting(
            "lotus.host.policy.rewind_memory_mib",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Rewind memory estimate limit",
            "MiB reserved for rewind buffers and history. Unset: 1536 interactive, unlimited batch. 0 is unlimited.",
            optional_budget(),
            Value::Null,
            HostStart,
            policy,
            &["rewind", "memory", "budget"],
        ),
        setting(
            "lotus.host.policy.gpu_capture_sessions",
            Host,
            SessionsStorage,
            "Resource Policy",
            "GPU capture sessions",
            "Sessions with GPU capture above \
             counters at once. Unset: 2 interactive, unlimited batch; 0 is unlimited.",
            optional_budget(),
            Value::Null,
            HostStart,
            policy,
            &["gpu", "capture", "budget"],
        ),
    ]
}

/// Resource policy for full-state snapshots.
fn host_snapshot_policy_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::SessionsStorage;
    use Owner::Host;
    let policy = "lotus_session::policy::Policy";
    vec![
        setting(
            "lotus.host.policy.snapshot_slots",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Snapshot slots",
            "Full-state operations at once across the host. Unset: 2 \
             interactive, unlimited batch; 0 is unlimited.",
            optional_budget(),
            Value::Null,
            HostStart,
            policy,
            &["save state", "fork"],
        ),
        setting(
            "lotus.host.policy.snapshot_queue_limit",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Snapshot queue limit",
            "Maximum requests waiting for a snapshot slot. 0 refuses a wait.",
            at_least(0),
            json!(16),
            HostStart,
            policy,
            &["snapshot", "queue"],
        ),
        setting(
            "lotus.host.policy.snapshot_wait_ms",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Snapshot wait",
            "Longest wait in milliseconds for a snapshot slot.",
            at_least(0),
            json!(10_000),
            HostStart,
            policy,
            &["timeout"],
        ),
    ]
}

/// Resource policy for admitting a new session.
fn host_admission_policy_descriptors() -> Vec<Descriptor> {
    use Apply::HostStart;
    use Group::SessionsStorage;
    use Owner::Host;
    let policy = "lotus_session::policy::Policy";
    vec![
        setting(
            "lotus.host.policy.memory_reserve_mib",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Memory reserve",
            "MiB of physical memory kept free when \
             admitting a session; 0 disables the check.",
            at_least(0),
            json!(1024),
            HostStart,
            policy,
            &["ram", "admission"],
        ),
        setting(
            "lotus.host.policy.gpu_admission",
            Host,
            SessionsStorage,
            "Resource Policy",
            "GPU admission",
            "Admit new Vulkan sessions on measured device-memory headroom.",
            Kind::Boolean,
            json!(true),
            HostStart,
            policy,
            &["vram", "vulkan"],
        ),
        setting(
            "lotus.host.policy.gpu_reserve_mib",
            Host,
            SessionsStorage,
            "Resource Policy",
            "GPU reserve",
            "MiB of device-local memory kept free beyond a session's \
             estimated need.",
            at_least(0),
            json!(0),
            HostStart,
            policy,
            &["vram"],
        ),
        setting(
            "lotus.host.policy.focus_priority",
            Host,
            SessionsStorage,
            "Resource Policy",
            "Focus priority",
            "Run the focused session's worker in the above-normal priority \
             class (Windows).",
            Kind::Boolean,
            json!(false),
            HostStart,
            policy,
            &["priority", "focus"],
        ),
    ]
}

/// Sidebar and inspector geometry saved in desktop.json.
fn desktop_layout_descriptors() -> Vec<Descriptor> {
    use Apply::Immediate;
    use Group::General;
    use Owner::Desktop;
    let prefs = "lotus_desktop::preferences::Preferences";
    vec![
        setting(
            "lotus.desktop.sessions_open",
            Desktop,
            General,
            "Window Layout",
            "Show sessions sidebar",
            "Sidebar open at start.",
            Kind::Boolean,
            json!(true),
            Immediate,
            prefs,
            &["sidebar"],
        ),
        setting(
            "lotus.desktop.sessions_width",
            Desktop,
            General,
            "Window Layout",
            "Sessions sidebar width",
            "Width in logical pixels.",
            Kind::Float {
                min: Some(200.0),
                max: Some(440.0),
            },
            json!(264.0),
            Immediate,
            prefs,
            &["sidebar"],
        ),
        setting(
            "lotus.desktop.inspector_open",
            Desktop,
            General,
            "Window Layout",
            "Show inspector",
            "Inspector open at start.",
            Kind::Boolean,
            json!(false),
            Immediate,
            prefs,
            &["inspector"],
        ),
        setting(
            "lotus.desktop.inspector_width",
            Desktop,
            General,
            "Window Layout",
            "Inspector width",
            "Width in logical pixels.",
            Kind::Float {
                min: Some(300.0),
                max: Some(760.0),
            },
            json!(420.0),
            Immediate,
            prefs,
            &["inspector"],
        ),
    ]
}

/// Default split geometry and the Settings window bounds.
fn desktop_split_descriptors() -> Vec<Descriptor> {
    use Apply::Immediate;
    use Group::General;
    use Owner::Desktop;
    let prefs = "lotus_desktop::preferences::Preferences";
    vec![
        setting(
            "lotus.desktop.split_axis",
            Desktop,
            General,
            "Window Layout",
            "Split axis",
            "Default axis for two tiled sessions; auto picks from the window \
             shape.",
            choice(&["auto", "horizontal", "vertical"]),
            json!("auto"),
            Immediate,
            prefs,
            &["split", "tile"],
        ),
        setting(
            "lotus.desktop.split_ratio",
            Desktop,
            General,
            "Window Layout",
            "Split ratio",
            "Default share of the first tile.",
            Kind::Float {
                min: Some(0.2),
                max: Some(0.8),
            },
            json!(0.5),
            Immediate,
            prefs,
            &["split", "tile"],
        ),
        setting(
            SETTINGS_BOUNDS_KEY,
            Desktop,
            General,
            "Window",
            "Settings window bounds",
            "Position and size of the Settings window, saved when it closes.",
            Kind::Json { max_bytes: 128 },
            Value::Null,
            Immediate,
            prefs,
            &["window"],
        ),
    ]
}

/// Discord Rich Presence.
fn desktop_discord_descriptors() -> Vec<Descriptor> {
    use Apply::Immediate;
    use Group::Discord;
    use Owner::Desktop;
    let prefs = "lotus_desktop::preferences::Preferences";
    vec![
        setting(
            "lotus.desktop.discord_presence",
            Desktop,
            Discord,
            "Rich Presence",
            "Discord Rich Presence",
            "Show what is running in Discord.",
            Kind::Boolean,
            json!(false),
            Immediate,
            prefs,
            &["discord", "presence"],
        ),
        setting(
            "lotus.desktop.discord_hide_titles",
            Desktop,
            Discord,
            "Rich Presence",
            "Hide game titles",
            "Report \"Playing a game\" instead of file names.",
            Kind::Boolean,
            json!(false),
            Immediate,
            prefs,
            &["discord", "privacy"],
        ),
        setting(
            "lotus.desktop.discord_application_id",
            Desktop,
            Discord,
            "Rich Presence",
            "Discord application ID",
            "Overrides the built-in application ID.",
            Kind::String {
                max_len: 32,
                choices: None,
                nullable: true,
                exact_len: None,
                hex: false,
            },
            Value::Null,
            Immediate,
            prefs,
            &["discord"],
        ),
    ]
}
