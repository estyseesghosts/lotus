//! lotus#51 acceptance against the mock worker: saved global and card settings, secondary
//! snapshots and runtime overrides, and what reaches each worker.
#![expect(
    clippy::too_many_lines,
    reason = "acceptance scenarios stay under S03's 120-line test limit"
)]
#![expect(clippy::unwrap_used, reason = "acceptance tests assert by panicking")]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use lotus_session::supervisor::{
    HostConfig, SessionKind, SettingStatus, SettingsTarget, Supervisor,
};
use lotus_session::telemetry::Actor;
use serde_json::{json, Value};

struct Host {
    host: Arc<Supervisor>,
    store: PathBuf,
}

fn host(name: &str, configure: impl FnOnce(&mut HostConfig)) -> Host {
    let base = std::env::temp_dir().join(format!(
        "lotus-layers-{name}-{}",
        lotus_protocol::envelope::SessionUuid::generate()
    ));
    std::fs::create_dir_all(&base).unwrap();
    let content = base.join("demo.3dsx");
    std::fs::write(&content, b"3DSX").unwrap();
    let mut config = HostConfig::new(env!("CARGO_BIN_EXE_lotus-mock-native"), base.join("store"));
    config.allow_control = true;
    config.max_sessions = 6;
    config.assets.insert("demo".into(), content);
    // The mock reports Vulkan without a GPU budget sample, which admission treats as unknown
    // headroom (#159) and would start later preferred-Vulkan sessions on software. GPU
    // admission is covered in supervision.rs; these tests need the renderer the settings select.
    config.policy.gpu_admission = false;
    configure(&mut config);
    let host = Arc::new(Supervisor::new(config).unwrap());
    let store = base.join("store").canonicalize().unwrap();
    for card in ["a", "b"] {
        std::fs::create_dir_all(store.join("cards").join(card)).unwrap();
    }
    Host { host, store }
}

/// Settings the worker in `root` holds (mock `settings_list`, recorded at every apply).
fn worker_settings(root: &Path) -> Value {
    let manifest: Value =
        serde_json::from_slice(&std::fs::read(root.join("native-manifest.json")).unwrap()).unwrap();
    manifest["settings"].clone()
}

fn card(name: &str) -> SettingsTarget {
    SettingsTarget::Card { card: name.into() }
}

fn session(id: &str) -> SettingsTarget {
    SettingsTarget::Session { session: id.into() }
}

impl Host {
    async fn set(&self, target: &SettingsTarget, key: &str, value: Option<Value>) {
        self.host
            .settings_service()
            .set_setting(
                target,
                key,
                value,
                Actor::Host,
                self.host.session_registry(),
            )
            .await
            .unwrap_or_else(|error| panic!("{target:?} {key}: {error}"));
    }
    async fn effective(&self, target: &SettingsTarget, key: &str) -> (Value, Value) {
        let report = self
            .host
            .settings_service()
            .settings(target, self.host.session_registry())
            .await
            .unwrap();
        let entry = &report["settings"][key];
        (entry["value"].clone(), entry["source"].clone())
    }
    async fn create(&self, kind: SessionKind) -> String {
        self.host
            .create(kind, Some("demo"), Actor::Host)
            .await
            .unwrap()
            .id
    }
}

const CPU_KEY: &str = "cpu_clock_percentage";

fn card_root(fixture: &Host, name: &str) -> PathBuf {
    fixture.store.join("cards").join(name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn card_inherits_global_unless_overridden() {
    let fixture = host("inherit-card", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(150)))
        .await;
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    assert_eq!(
        fixture.effective(&card("b"), CPU_KEY).await,
        (json!(150), json!("global")),
        "card b inherits the global value"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn primaries_start_with_card_and_global_values() {
    let fixture = host("inherit-primary", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(150)))
        .await;
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    assert_eq!(
        worker_settings(&card_root(&fixture, "a"))[CPU_KEY],
        json!(50),
        "primary a starts at its card override"
    );
    assert_eq!(
        worker_settings(&card_root(&fixture, "b"))[CPU_KEY],
        json!(150),
        "primary b starts at the global value"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn global_live_change_reaches_only_inheriting_mounted_card() {
    let fixture = host("inherit-live", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(150)))
        .await;
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    let a = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let b = fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    // A global live change reaches only the mounted card that inherits the value.
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(200)))
        .await;
    assert_eq!(
        worker_settings(&card_root(&fixture, "b"))[CPU_KEY],
        json!(200),
        "inheriting card b follows the global change"
    );
    assert_eq!(
        worker_settings(&card_root(&fixture, "a"))[CPU_KEY],
        json!(50),
        "overridden card a keeps its value"
    );
    let report = fixture
        .host
        .settings_service()
        .settings(&session(&b), fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(report["pending"], json!([]), "b has nothing pending");
    assert_eq!(
        report["settings"][CPU_KEY]["value"],
        json!(200),
        "b reports the new global value"
    );
    let report = fixture
        .host
        .settings_service()
        .settings(&session(&a), fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(report["pending"], json!([]), "a has nothing pending");
    assert_eq!(report["session"]["card"], json!("a"), "a reports its card");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_card_change_reports_saved_and_effective_values() {
    let fixture = host("inherit-pending", |_| {});
    fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    let change = fixture
        .host
        .settings_service()
        .set_setting(
            &card("b"),
            "graphics_api",
            Some(json!(0)),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap();
    assert_eq!(
        change[0].status,
        SettingStatus::Pending,
        "mounted card change is pending"
    );
    let report = fixture
        .host
        .settings_service()
        .settings(&card("b"), fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(
        report["settings"]["graphics_api"]["value"],
        json!(0),
        "saved value is the new one"
    );
    assert_eq!(
        report["effective_settings"]["graphics_api"]["value"],
        json!(2),
        "effective value is still the running one"
    );
    assert_eq!(
        report["pending"],
        json!(["graphics_api"]),
        "graphics_api is listed pending"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn primary_session_edits_are_refused_through_session_target() {
    let fixture = host("inherit-session-edit", |_| {});
    let a = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    // A primary session is edited through its card.
    let error = fixture
        .host
        .settings_service()
        .set_setting(
            &session(&a),
            "volume",
            Some(json!(0.5)),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        std::io::ErrorKind::InvalidInput,
        "session-target edit of a primary is InvalidInput"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn secondary_snapshot_keeps_creation_values_after_later_saves() {
    let fixture = host("inherit-snapshot", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(150)))
        .await;
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    // A secondary cloned from card a starts with a's resolution.
    let clone = fixture
        .create(SessionKind::Secondary {
            parent: Some("a".into()),
        })
        .await;
    let clone_root = fixture.store.join("scratch").join(&clone);
    assert_eq!(
        worker_settings(&clone_root)[CPU_KEY],
        json!(50),
        "secondary starts at its parent card value"
    );
    assert!(
        !clone_root.join("lotus-settings.json").exists(),
        "secondary writes no settings file of its own"
    );
    // Runtime overrides reach its worker only.
    fixture
        .set(&session(&clone), "volume", Some(json!(0.25)))
        .await;
    assert_eq!(
        worker_settings(&clone_root)["volume"],
        json!(0.25),
        "runtime override reaches the secondary worker"
    );
    assert_eq!(
        fixture.effective(&session(&clone), "volume").await,
        (json!(0.25), json!("runtime")),
        "secondary reports the runtime override"
    );
    assert_eq!(
        fixture.effective(&card("a"), "volume").await.1,
        json!("default"),
        "card a volume source stays default"
    );
    assert_eq!(
        fixture.effective(&SettingsTarget::Global, "volume").await.1,
        json!("default"),
        "global volume source stays default"
    );
    // Later saved changes do not reach the secondary's snapshot.
    fixture.set(&card("a"), CPU_KEY, Some(json!(75))).await;
    assert_eq!(
        fixture.effective(&session(&clone), CPU_KEY).await,
        (json!(50), json!("card")),
        "secondary keeps its creation snapshot"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_runtime_override_reapplies_creation_value() {
    let fixture = host("inherit-override", |_| {});
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    let clone = fixture
        .create(SessionKind::Secondary {
            parent: Some("a".into()),
        })
        .await;
    let clone_root = fixture.store.join("scratch").join(&clone);
    fixture
        .set(&session(&clone), "volume", Some(json!(0.25)))
        .await;
    // Removing the runtime override re-applies the creation value.
    fixture.set(&session(&clone), "volume", None).await;
    let default = lotus_settings::Registry::builtin()
        .get("volume")
        .unwrap()
        .default
        .clone();
    assert_eq!(
        worker_settings(&clone_root)["volume"],
        default,
        "worker volume returns to the creation default"
    );
    fixture
        .set(&session(&clone), "volume", Some(json!(0.75)))
        .await;
    fixture
        .host
        .settings_service()
        .reset_settings(
            &session(&clone),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap();
    assert_eq!(
        worker_settings(&clone_root)["volume"],
        default,
        "reset returns the worker volume to the default"
    );
    fixture.host.stop(&clone, Actor::Host).await.unwrap();
    assert!(
        !clone_root.exists(),
        "nothing of the secondary persists after stop"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn parentless_secondary_inherits_global_only() {
    let fixture = host("inherit-plain", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(200)))
        .await;
    let plain = fixture
        .create(SessionKind::Secondary { parent: None })
        .await;
    assert_eq!(
        worker_settings(&fixture.store.join("scratch").join(&plain))[CPU_KEY],
        json!(200),
        "parentless secondary starts at the global value"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn removing_card_override_resumes_inheritance_after_restart() {
    let fixture = host("inherit-restart", |_| {});
    fixture
        .set(&SettingsTarget::Global, CPU_KEY, Some(json!(200)))
        .await;
    fixture.set(&card("a"), CPU_KEY, Some(json!(50))).await;
    let a = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let b = fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    let plain = fixture
        .create(SessionKind::Secondary { parent: None })
        .await;
    // Removing a card override resumes inheritance, also for a new supervisor.
    fixture.set(&card("a"), CPU_KEY, None).await;
    for name in [&a, &b, &plain] {
        fixture.host.stop(name, Actor::Host).await.unwrap();
    }
    fixture.host.close().await;
    // close() no longer releases the root; release explicitly before restart (E2).
    drop(fixture.host.root_ownership().release_root());
    let restarted = Supervisor::new({
        let mut config = HostConfig::new(
            env!("CARGO_BIN_EXE_lotus-mock-native"),
            fixture.store.clone(),
        );
        config.allow_control = true;
        config
    })
    .unwrap();
    let report = restarted
        .settings_service()
        .settings(&card("a"), restarted.session_registry())
        .await
        .unwrap();
    assert_eq!(
        report["settings"][CPU_KEY]["value"],
        json!(200),
        "card a resumes the global value after restart"
    );
    assert_eq!(
        report["settings"][CPU_KEY]["source"],
        json!("global"),
        "card a source is global after restart"
    );
    restarted
        .settings_service()
        .reset_settings(
            &SettingsTarget::Global,
            Actor::Host,
            restarted.session_registry(),
        )
        .await
        .unwrap();
    let report = restarted
        .settings_service()
        .settings(&card("b"), restarted.session_registry())
        .await
        .unwrap();
    assert_eq!(
        report["settings"][CPU_KEY]["source"],
        json!("default"),
        "card b falls back to default after the global reset"
    );
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rejected_live_update_keeps_saved_value_and_old_effective_value() {
    let fixture = host("rejected", |_| {});
    let target = card("a");
    fixture.set(&target, "volume", Some(json!(0.25))).await;
    let id = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let refusal = fixture.store.join("cards/a/mock-reject-debug");
    std::fs::write(&refusal, "").unwrap();
    let changes = fixture
        .host
        .settings_service()
        .set_setting(
            &target,
            "volume",
            Some(json!(0.75)),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap();
    assert_eq!(changes[0].status, SettingStatus::Rejected);
    assert!(changes[0].reason.as_ref().unwrap().contains("Unsupported"));
    let report = fixture
        .host
        .settings_service()
        .settings(&target, fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(report["settings"]["volume"]["value"], json!(0.75));
    assert_eq!(report["effective_settings"]["volume"]["value"], json!(0.25));
    assert_eq!(report["pending"], json!(["volume"]));
    fixture.host.stop(&id, Actor::Host).await.unwrap();
    std::fs::remove_file(refusal).unwrap();
    let replacement = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let report = fixture
        .host
        .settings_service()
        .settings(&target, fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(report["effective_settings"]["volume"]["value"], json!(0.75));
    assert_eq!(report["pending"], json!([]));
    fixture.host.stop(&replacement, Actor::Host).await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_profile_is_managed_and_unknown_cards_are_refused() {
    let fixture = host("managed", |config| {
        config.profile.insert(
            "graphics_api".into(),
            lotus_protocol::debug::SettingValue::Integer(0),
        );
    });
    let report = fixture
        .host
        .settings_service()
        .settings(&SettingsTarget::Global, fixture.host.session_registry())
        .await
        .unwrap();
    assert_eq!(report["managed"], json!(["graphics_api"]));
    assert_eq!(
        report["settings"]["graphics_api"]["source"],
        json!("managed")
    );
    for target in [SettingsTarget::Global, card("a")] {
        let error = fixture
            .host
            .settings_service()
            .set_setting(
                &target,
                "graphics_api",
                Some(json!(2)),
                Actor::Host,
                fixture.host.session_registry(),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    }
    let secondary = fixture
        .create(SessionKind::Secondary { parent: None })
        .await;
    let error = fixture
        .host
        .settings_service()
        .set_setting(
            &session(&secondary),
            "graphics_api",
            Some(json!(2)),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let error = fixture
        .host
        .settings_service()
        .settings(&card("nope"), fixture.host.session_registry())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    fixture.host.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn read_only_hosts_cannot_change_settings() {
    let fixture = host("readonly", |config| config.allow_control = false);
    fixture
        .host
        .settings_service()
        .settings(&SettingsTarget::Global, fixture.host.session_registry())
        .await
        .expect("reads are allowed");
    let error = fixture
        .host
        .settings_service()
        .set_setting(
            &SettingsTarget::Global,
            "volume",
            Some(json!(0.5)),
            Actor::Host,
            fixture.host.session_registry(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
}

/// lotus#63: input layouts use the same layers, resolve live for running sessions and never
/// reach a worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn input_layouts_layer_live_and_stay_out_of_workers() {
    use lotus_input::router::bits;
    let fixture = host("input", |_| {});
    let service = fixture.host.settings_service();
    let registry = fixture.host.session_registry();
    let global = SettingsTarget::Global;
    let key = |k: &str| json!([{"device": "keyboard", "key": k}]);
    let bits_of = |id: &str, k: &str| service.input_layout(id, registry).unwrap().0.key_bits(k);

    let a = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let b = fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    assert_eq!(bits_of(&a, "z"), bits::A, "builtin default");

    // A global edit reaches running, non-overriding primaries at once.
    let revision = service.settings_revision();
    fixture
        .set(&global, "lotus.input.bind.a", Some(key("j")))
        .await;
    assert!(service.settings_revision() > revision);
    fixture
        .set(&card("b"), "lotus.input.bind.a", Some(key("m")))
        .await;
    assert_eq!(bits_of(&a, "j"), bits::A);
    assert_eq!(bits_of(&b, "m"), bits::A, "card difference");
    assert_eq!(bits_of(&b, "j"), 0);
    // A later global edit keeps b's explicit difference.
    fixture
        .set(&global, "lotus.input.bind.a", Some(key("k")))
        .await;
    assert_eq!((bits_of(&a, "k"), bits_of(&b, "m")), (bits::A, bits::A));
    // Input keys are never pending: they are already in effect.
    let report = service.settings(&session(&b), registry).await.unwrap();
    assert_eq!(report["pending"], json!([]));

    // A secondary's runtime override: its layout only, not its worker, not card a.
    let clone = fixture
        .create(SessionKind::Secondary {
            parent: Some("a".into()),
        })
        .await;
    let clone_root = fixture.store.join("scratch").join(&clone);
    fixture
        .set(&session(&clone), "lotus.input.bind.b", Some(key("n")))
        .await;
    fixture
        .set(
            &session(&clone),
            "lotus.input.c_stick.invert_y",
            Some(json!(true)),
        )
        .await;
    assert_eq!(bits_of(&clone, "n"), bits::B);
    assert!(service.input_layout(&clone, registry).unwrap().1.sticks[1].invert_y);
    assert_eq!(
        bits_of(&clone, "k"),
        bits::A,
        "inherits global through card a"
    );
    assert_eq!(bits_of(&a, "n"), 0);
    let worker = worker_settings(&clone_root);
    assert!(
        worker
            .as_object()
            .unwrap()
            .keys()
            .all(|k| !k.starts_with("lotus.")),
        "{worker}"
    );
    assert_eq!(
        fixture.effective(&card("a"), "lotus.input.bind.b").await.1,
        json!("default")
    );
    fixture.host.stop(&clone, Actor::Host).await.unwrap();
    let again = fixture
        .create(SessionKind::Secondary {
            parent: Some("a".into()),
        })
        .await;
    assert_eq!(
        bits_of(&again, "n"),
        0,
        "the override vanished with its secondary"
    );
    assert_eq!(bits_of(&again, "x"), bits::B);

    // Selecting a saved preset, then deleting it, falls back to default with a problem.
    service
        .change_input_preset(lotus_session::settings_store::PresetChange::Duplicate {
            from: "xbox-labels".into(),
            to: "mine".into(),
        })
        .unwrap();
    fixture
        .set(&card("a"), "lotus.input.preset", Some(json!("mine")))
        .await;
    assert_eq!(service.input_layout(&a, registry).unwrap().0.preset, "mine");
    service
        .change_input_preset(lotus_session::settings_store::PresetChange::Delete {
            name: "mine".into(),
        })
        .unwrap();
    let (resolved, _) = service.input_layout(&a, registry).unwrap();
    assert_eq!(resolved.preset, "default");
    assert_eq!(resolved.problems.len(), 1);

    for id in [a, b, again] {
        fixture.host.stop(&id, Actor::Host).await.unwrap();
    }
    fixture.host.close().await;
}

/// Requests the mock worker in `root` accepted (`debug.jsonl`), oldest first.
fn debug_requests(root: &Path) -> Vec<Value> {
    std::fs::read_to_string(root.join("debug.jsonl"))
        .unwrap_or_default()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// lotus#56: saved debugger defaults fill only the fields a request omits, card over global,
/// read on every request; features the worker lacks are never filled.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn debugger_defaults_fill_omitted_request_fields() {
    use lotus_protocol::debug::{DebugCommand, GpuCapture};
    let fixture = host("debug-defaults", |_| {});
    let service = fixture.host.settings_service();
    let registry = fixture.host.session_registry();
    let interval = "lotus.debug.rewind.interval_frames";
    let global = SettingsTarget::Global;
    fixture.set(&global, interval, Some(json!(10))).await;
    for (key, value) in [
        ("lotus.debug.rewind.compression_level", json!(-3)),
        // The mock does not report rewind_compression_queue, so this is never sent.
        ("lotus.debug.rewind.compression_queue", json!(2)),
    ] {
        fixture.set(&global, key, Some(value)).await;
    }
    let change = service
        .set_setting(&card("a"), interval, Some(json!(30)), Actor::Host, registry)
        .await
        .unwrap();
    assert_eq!(change[0].status, SettingStatus::Applied, "{change:?}");
    assert_eq!(
        fixture.effective(&card("a"), interval).await,
        (json!(30), json!("card"))
    );
    assert_eq!(
        fixture.effective(&card("b"), interval).await,
        (json!(10), json!("global"))
    );

    let a = fixture
        .create(SessionKind::Primary { card: "a".into() })
        .await;
    let b = fixture
        .create(SessionKind::Primary { card: "b".into() })
        .await;
    let secondary = fixture
        .create(SessionKind::Secondary { parent: None })
        .await;
    // Secondaries inherit; they have no runtime debugger defaults.
    let refused = service
        .set_setting(
            &session(&secondary),
            interval,
            Some(json!(5)),
            Actor::Host,
            registry,
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("scope"), "{refused}");

    let rewind = |enabled, interval_frames| DebugCommand::RewindConfigure {
        enabled,
        capacity: 8,
        budget_mib: 64,
        interval_frames,
        compression_level: None,
        compression_queue: None,
    };
    let send = |id: String, command: DebugCommand| {
        let host = Arc::clone(&fixture.host);
        async move {
            lotus_session::supervisor::debug(&host, &id, &command, Actor::Host)
                .await
                .unwrap()
        }
    };
    send(a.clone(), rewind(true, None)).await;
    send(b.clone(), rewind(true, None)).await;
    send(a.clone(), rewind(true, Some(5))).await;
    send(a.clone(), rewind(false, None)).await;
    let a_root = fixture.store.join("cards").join("a");
    let b_root = fixture.store.join("cards").join("b");
    let sent = debug_requests(&a_root);
    assert_eq!(sent[0]["interval_frames"], json!(30));
    assert_eq!(sent[0]["compression_level"], json!(-3));
    assert!(sent[0].get("compression_queue").is_none(), "{}", sent[0]);
    assert_eq!(sent[1]["interval_frames"], json!(5), "explicit value wins");
    assert!(
        sent[2].get("interval_frames").is_none(),
        "disable unchanged"
    );
    assert_eq!(debug_requests(&b_root)[0]["interval_frames"], json!(10));

    // A saved edit reaches the running card's next request without a restart.
    fixture.set(&card("b"), interval, None).await;
    fixture.set(&global, interval, Some(json!(60))).await;
    send(b.clone(), rewind(true, None)).await;
    assert_eq!(debug_requests(&b_root)[1]["interval_frames"], json!(60));

    let gpu = |stop_events: Vec<u32>| DebugCommand::GpuConfigure {
        enabled: true,
        stop_events,
        capture: None,
        draw_range: None,
        max_draws: None,
        resources: None,
    };
    let capture = "lotus.debug.gpu.capture";
    fixture.set(&global, capture, Some(json!("events"))).await;
    fixture
        .set(&card("a"), capture, Some(json!("counters")))
        .await;
    send(b.clone(), gpu(vec![2])).await;
    send(a.clone(), gpu(vec![])).await;
    // Counters refuses stop events, so the worker default stays.
    send(a.clone(), gpu(vec![2])).await;
    assert_eq!(debug_requests(&b_root)[2]["capture"], json!("events"));
    let sent = debug_requests(&a_root);
    assert_eq!(sent[3]["capture"], json!("counters"));
    assert!(sent[4].get("capture").is_none(), "{}", sent[4]);
    // An explicit level is never replaced.
    let mut explicit = gpu(vec![]);
    if let DebugCommand::GpuConfigure { capture, .. } = &mut explicit {
        *capture = Some(GpuCapture::Full);
    }
    send(a.clone(), explicit).await;
    assert_eq!(debug_requests(&a_root)[5]["capture"], json!("full"));
}
