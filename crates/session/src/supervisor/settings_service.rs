//! Settings service: report reads, typed changes, saved card layers, input
//! layout/presets and runtime application. Settings state is owned by
//! `settings_store`; this leaf routes and validates against it and
//! applies live changes to sessions through the session registry.

use std::io;

use crate::native_session::{apply_profile, branch, settings_values, startup_defaults};

use super::actor_client;
use super::debug_router::execution::check_lease;
use super::lock;
use super::settings_change::{affected_keys, Affected};
use super::Actor;
use super::Arc;
use super::BTreeMap;
use super::NativeSession;
use super::Ordering;
use super::SessionHandle;
use super::SessionKind;
use super::SessionRegistry;
use super::SettingChange;
use super::SettingStatus;
use super::SettingsTarget;

/// Saved global/card settings, per-session live application, and input
/// layouts/presets for one host. Session-touching methods take the
/// [`SessionRegistry`] they read or apply through.
pub struct SettingsService {
    pub(super) settings: crate::settings_store::SettingsStore,
    pub(super) settings_edits: tokio::sync::Mutex<()>,
    pub(super) settings_revision: std::sync::atomic::AtomicU64,
    cards: crate::card_store::CardStore,
    prefer_vulkan: bool,
    allow_control: bool,
}

/// Saved-layer and runtime overlays for the effective and desired resolutions.
fn prepare_settings(
    effective: &mut crate::settings_store::Resolution,
    saved: &crate::settings_store::Resolution,
    primary: bool,
    runtime: &BTreeMap<String, serde_json::Value>,
) -> crate::settings_store::Resolution {
    let mut desired = if primary {
        saved.clone()
    } else {
        effective.clone()
    };
    // Input settings and debugger defaults resolve from the current saved layers on every
    // revision.
    for (key, entry) in &saved.settings {
        if is_lotus_layered(key) {
            effective.settings.insert(key.clone(), entry.clone());
            desired.settings.insert(key.clone(), entry.clone());
        }
    }
    effective.apply_runtime(runtime);
    desired.apply_runtime(runtime);
    desired
}

impl SettingsService {
    pub(super) fn new(
        settings: crate::settings_store::SettingsStore,
        config: &super::HostConfig,
        cards: crate::card_store::CardStore,
    ) -> Self {
        Self {
            settings,
            settings_edits: tokio::sync::Mutex::new(()),
            settings_revision: std::sync::atomic::AtomicU64::new(0),
            cards,
            prefer_vulkan: config.prefer_vulkan,
            allow_control: config.allow_control,
        }
    }

    /// Bump the settings revision so frontends re-resolve from saved layers.
    pub(super) fn bump_revision(&self) {
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Fill omitted fields of `command` from `id`'s saved debugger defaults.
    pub(super) fn fill_command(
        &self,
        sessions: &SessionRegistry,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
        features: &std::collections::BTreeSet<String>,
    ) -> io::Result<Option<lotus_protocol::debug::DebugCommand>> {
        Ok(self.debug_defaults(id, sessions)?.fill(command, features))
    }

    /// Fill for the commands that carry optional debugger fields (lotus#56).
    pub(super) fn fill_for_command(
        &self,
        sessions: &SessionRegistry,
        handle: &SessionHandle,
        id: &str,
        command: &lotus_protocol::debug::DebugCommand,
    ) -> io::Result<Option<lotus_protocol::debug::DebugCommand>> {
        use lotus_protocol::debug::DebugCommand;
        match command {
            DebugCommand::RewindConfigure { enabled: true, .. }
            | DebugCommand::GpuConfigure { enabled: true, .. } => {
                let features = Arc::clone(&handle.telemetry().worker_features);
                self.fill_command(sessions, id, command, &features)
            }
            _ => Ok(None),
        }
    }

    fn require_control(&self) -> io::Result<()> {
        if self.allow_control {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host has not enabled control for this client",
            ))
        }
    }

    pub(super) fn known_card(&self, card: &str) -> io::Result<()> {
        crate::card_store::validate_name(card)?;
        if self.cards.list()?.iter().any(|known| known == card) {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("unknown card '{card}'"),
        ))
    }
    /// Saved settings for a global/card target and observed settings for a session.
    /// A mounted card also reports its worker's effective values and pending changes.
    pub async fn settings(
        &self,
        target: &SettingsTarget,
        sessions: &SessionRegistry,
    ) -> io::Result<serde_json::Value> {
        use crate::settings_store::Resolution;
        let report = |resolution: &Resolution, extra: serde_json::Value| {
            let mut value = serde_json::to_value(resolution).map_err(io::Error::other)?;
            if let (Some(value), serde_json::Value::Object(extra)) = (value.as_object_mut(), extra)
            {
                value.extend(extra);
            }
            value["managed"] =
                serde_json::to_value(self.settings.managed().keys().collect::<Vec<_>>())
                    .map_err(io::Error::other)?;
            Ok(value)
        };
        match target {
            SettingsTarget::Global => {
                let desired = self.settings.resolve(None)?;
                let mut pending: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
                for id in sessions.sessions() {
                    let Ok(handle) = sessions.handle(&id) else {
                        continue;
                    };
                    let SessionKind::Primary { card } = handle.info().kind else {
                        continue;
                    };
                    let card_settings = self.settings.resolve(Some(&card))?;
                    let (_, view) = self.session_settings(&handle, &card_settings, true).await?;
                    if let Some(changes) = view["pending_details"].as_object() {
                        for (key, entry) in changes {
                            if card_settings.settings[key].source
                                != crate::settings_store::Layer::Card
                            {
                                let mut entry = entry.clone();
                                entry["card"] = card.clone().into();
                                pending.entry(key.clone()).or_default().push(entry);
                            }
                        }
                    }
                }
                report(&desired, serde_json::json!({ "pending_cards": pending }))
            }
            SettingsTarget::Card { card } => {
                self.known_card(card)?;
                let desired = self.settings.resolve(Some(card))?;
                let handle = {
                    let registry = lock(&sessions.registry, "SessionRegistry.registry");
                    registry
                        .mounted
                        .get(card)
                        .and_then(|id| registry.sessions.get(id))
                        .cloned()
                };
                let mut extra = serde_json::json!({ "mounted_by": null });
                if let Some(handle) = handle {
                    let (effective, mut session) =
                        self.session_settings(&handle, &desired, true).await?;
                    session["mounted_by"] = handle.info().id.into();
                    session["effective_settings"] =
                        serde_json::to_value(effective.settings).map_err(io::Error::other)?;
                    extra = session;
                }
                report(&desired, extra)
            }
            SettingsTarget::Session { session } => {
                let handle = sessions.handle(session)?;
                let info = handle.info();
                let saved = self.settings.resolve(info.card())?;
                let primary = matches!(info.kind, SessionKind::Primary { .. });
                let (effective, mut extra) =
                    self.session_settings(&handle, &saved, primary).await?;
                extra["session"] = serde_json::to_value(info).map_err(io::Error::other)?;
                report(&effective, extra)
            }
        }
    }

    pub(super) async fn session_settings(
        &self,
        handle: &SessionHandle,
        saved: &crate::settings_store::Resolution,
        primary: bool,
    ) -> io::Result<(crate::settings_store::Resolution, serde_json::Value)> {
        let native = handle.native.lock().await;
        let session = lock(&handle.settings, "SessionHandle.settings").clone();
        let mut effective = session.snapshot.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::Unsupported,
                "this session was restored from a checkpoint and runs with its settings",
            )
        })?;
        let desired = prepare_settings(&mut effective, saved, primary, &session.runtime);
        let pending = self.reconcile(handle, &native, &mut effective, &desired, primary);
        let pending_keys: Vec<_> = pending.keys().collect();
        let runtime: Vec<_> = session.runtime.keys().collect();
        Ok((
            effective,
            serde_json::json!({
                "desired_settings": desired.settings,
                "pending": pending_keys,
                "pending_details": pending,
                "runtime": runtime,
            }),
        ))
    }

    /// Drop entries the worker no longer reports and collect the pending changes.
    fn reconcile(
        &self,
        handle: &SessionHandle,
        native: &NativeSession,
        effective: &mut crate::settings_store::Resolution,
        desired: &crate::settings_store::Resolution,
        primary: bool,
    ) -> BTreeMap<String, serde_json::Value> {
        use crate::settings_store::Layer;
        use lotus_settings::{Apply, Registry};
        let available = native.state().is_active() && !handle.is_closed();
        let mut pending = BTreeMap::new();
        effective.settings.retain(|key, entry| {
            if is_lotus_layered(key) {
                return true;
            }
            let observed = available
                .then(|| settings_values(native).get(key))
                .flatten();
            if let Some(next) = desired.settings.get(key).filter(|_| primary) {
                let class = Registry::builtin().get(key).map(|d| d.apply);
                let next_value = self.next_setting_value(native, key, next);
                let changed = !same_setting(key, &entry.value, &next.value)
                    || (entry.source == Layer::Default) != (next.source == Layer::Default)
                    || (class == Some(Apply::CfgSavedata) && entry.source == Layer::Default);
                let inherit_cfg =
                    class == Some(Apply::CfgSavedata) && next.source == Layer::Default;
                if changed
                    && !inherit_cfg
                    && !observed.is_some_and(|v| same_setting(key, v, next_value))
                {
                    let reason = match class {
                        Some(Apply::CfgSavedata) => {
                            "Updated in guest CFG savedata before the next start."
                        }
                        _ => "The saved value applies the next time this card starts.",
                    };
                    pending.insert(
                        key.clone(),
                        serde_json::json!({
                            "status": "pending",
                            "apply": class,
                            "effective": observed,
                            "desired": next_value,
                            "next_action": "start_card",
                            "reason": reason,
                        }),
                    );
                }
            }
            if let Some(observed) = observed {
                if !same_setting(key, observed, &entry.value) {
                    entry.source = Layer::Worker;
                }
                entry.value = observed.clone();
                true
            } else {
                false
            }
        });
        pending
    }

    pub(super) fn next_setting_value<'a>(
        &self,
        native: &'a NativeSession,
        key: &str,
        entry: &'a crate::settings_store::Entry,
    ) -> &'a serde_json::Value {
        if entry.source == crate::settings_store::Layer::Default
            && !(key == "graphics_api" && self.prefer_vulkan)
        {
            return startup_defaults(native).get(key).unwrap_or(&entry.value);
        }
        &entry.value
    }

    /// Save or clear one override. Live changes reach the affected mounted primary.
    /// A secondary override is local to that session.
    pub async fn set_setting(
        &self,
        target: &SettingsTarget,
        key: &str,
        value: Option<serde_json::Value>,
        actor: Actor,
        sessions: &SessionRegistry,
    ) -> io::Result<Vec<SettingChange>> {
        use crate::settings_store::Store;
        self.require_control()?;
        let result = match target {
            SettingsTarget::Global => {
                self.change_saved(&Store::Global, Some((key, value)), actor, sessions)
                    .await
            }
            SettingsTarget::Card { card } => {
                self.known_card(card)?;
                self.change_saved(
                    &Store::Card(card.clone()),
                    Some((key, value)),
                    actor,
                    sessions,
                )
                .await
            }
            SettingsTarget::Session { session } => self
                .set_runtime(session, [(key.to_string(), value)], actor, sessions)
                .await
                .map(|()| {
                    vec![SettingChange {
                        key: key.into(),
                        session: Some(session.clone()),
                        status: SettingStatus::Applied,
                        reason: None,
                    }]
                }),
        };
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        result
    }

    /// Remove every override of a target: a saved file's entries, or a secondary's runtime
    /// overrides (re-applying its creation values).
    pub async fn reset_settings(
        &self,
        target: &SettingsTarget,
        actor: Actor,
        sessions: &SessionRegistry,
    ) -> io::Result<Vec<SettingChange>> {
        use crate::settings_store::Store;
        self.require_control()?;
        let result = match target {
            SettingsTarget::Global => {
                self.change_saved(&Store::Global, None, actor, sessions)
                    .await
            }
            SettingsTarget::Card { card } => {
                self.known_card(card)?;
                self.change_saved(&Store::Card(card.clone()), None, actor, sessions)
                    .await
            }
            SettingsTarget::Session { session } => {
                let handle = sessions.handle(session)?;
                let keys: Vec<String> = lock(&handle.settings, "SessionHandle.settings")
                    .runtime
                    .keys()
                    .cloned()
                    .collect();
                self.set_runtime(
                    session,
                    keys.iter().cloned().map(|key| (key, None)),
                    actor,
                    sessions,
                )
                .await
                .map(|()| {
                    keys.into_iter()
                        .map(|key| SettingChange {
                            key,
                            session: Some(session.clone()),
                            status: SettingStatus::Applied,
                            reason: None,
                        })
                        .collect()
                })
            }
        };
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        result
    }

    pub(super) async fn change_saved(
        &self,
        store: &crate::settings_store::Store,
        edit: Option<(&str, Option<serde_json::Value>)>,
        actor: Actor,
        sessions: &SessionRegistry,
    ) -> io::Result<Vec<SettingChange>> {
        use crate::settings_store::{check, Layer, Store};
        use lotus_settings::Scope;

        let _edit_guard = self.settings_edits.lock().await;
        let card = match store {
            Store::Global => None,
            Store::Card(card) => Some(card.as_str()),
        };
        let previous = self.settings.resolve(card)?;
        let mounted: Vec<_> = lock(&sessions.registry, "SessionRegistry.registry")
            .sessions
            .values()
            .filter_map(|handle| {
                let SessionKind::Primary { card: name } = handle.info().kind else {
                    return None;
                };
                (card.is_none_or(|card| card == name) && !handle.is_closed())
                    .then(|| (name, Arc::clone(handle)))
            })
            .collect();
        let mut affected = Vec::with_capacity(mounted.len());
        for (name, handle) in mounted {
            let before = self.settings.resolve(Some(&name))?;
            if let Some((key, Some(value))) = edit.as_ref().filter(|(key, _)| {
                !is_lotus_layered(key)
                    && !(card.is_none()
                        && before.settings.get(*key).is_some_and(|entry| {
                            matches!(entry.source, Layer::Card | Layer::Managed)
                        }))
            }) {
                let native = handle.native.lock().await;
                check(
                    key,
                    value,
                    if card.is_some() {
                        Scope::Primary
                    } else {
                        Scope::Global
                    },
                    branch(&native),
                )?;
                if native.state().is_active()
                    && branch(&native).is_some()
                    && !settings_values(&native).contains_key(*key)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::Unsupported,
                        format!("mounted worker does not report {key}"),
                    ));
                }
            }
            affected.push((name, handle, before));
        }
        match &edit {
            Some((key, value)) => self.settings.set(store, key, value.clone())?,
            None => self.settings.reset(store)?,
        }

        let saved = self.settings.resolve(card)?;
        let affected = affected
            .into_iter()
            .map(|(name, handle, before)| {
                Ok(Affected {
                    handle,
                    before,
                    after: self.settings.resolve(Some(&name))?,
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        let keys = affected_keys(&edit, &saved, &previous);
        Ok(self.changes_for_keys(keys, &affected, card, actor).await)
    }

    /// Apply each saved key to every mounted session and describe the outcome.
    async fn changes_for_keys(
        &self,
        keys: Vec<String>,
        affected: &[Affected],
        card: Option<&str>,
        actor: Actor,
    ) -> Vec<SettingChange> {
        use crate::settings_store::Layer;
        use lotus_settings::Registry;
        let mut changes = Vec::new();
        for key in keys {
            let Some(descriptor) = Registry::builtin().get(&key) else {
                continue;
            };
            let mut matched = false;
            for Affected {
                handle,
                before,
                after,
            } in affected
            {
                let Some(next) = after.settings.get(&key) else {
                    continue;
                };
                if before.settings.get(&key) == Some(next)
                    && matches!(next.source, Layer::Card | Layer::Managed)
                    && card.is_none()
                {
                    continue;
                }
                matched = true;
                let (status, reason) = match self
                    .apply_saved_setting(handle, &key, next, descriptor.apply, actor)
                    .await
                {
                    Ok(SettingStatus::Pending) => (
                        SettingStatus::Pending,
                        Some("Saved for the next card start.".into()),
                    ),
                    Ok(status) => (status, None),
                    Err(error) => (SettingStatus::Rejected, Some(error.to_string())),
                };
                changes.push(SettingChange {
                    key: key.clone(),
                    session: Some(handle.info().id),
                    status,
                    reason,
                });
            }
            if !matched {
                changes.push(SettingChange {
                    key: key.clone(),
                    session: None,
                    status: if resolved_live(descriptor.apply) {
                        SettingStatus::Applied
                    } else {
                        SettingStatus::Pending
                    },
                    reason: (!resolved_live(descriptor.apply))
                        .then(|| "Saved for future session starts.".into()),
                });
            }
        }
        changes
    }

    pub(super) async fn apply_saved_setting(
        &self,
        handle: &SessionHandle,
        key: &str,
        next: &crate::settings_store::Entry,
        apply: lotus_settings::Apply,
        actor: Actor,
    ) -> io::Result<SettingStatus> {
        use crate::settings_store::Layer;
        use lotus_settings::Apply;

        if resolved_live(apply) || (apply == Apply::CfgSavedata && next.source == Layer::Default) {
            return Ok(SettingStatus::Applied);
        }
        let mut native = handle.native.lock().await;
        if handle.is_closed() || !native.state().is_active() {
            return Ok(SettingStatus::Pending);
        }
        let requested = self.next_setting_value(&native, key, next).clone();
        let matches_worker = |native: &NativeSession| {
            settings_values(native)
                .get(key)
                .is_some_and(|value| same_setting(key, value, &requested))
        };
        if apply != Apply::Live {
            return Ok(if matches_worker(&native) {
                SettingStatus::Applied
            } else {
                SettingStatus::Pending
            });
        }
        if !matches_worker(&native) {
            check_lease(handle, actor_client(actor))?;
            let value = serde_json::from_value(requested.clone()).map_err(io::Error::other)?;
            apply_profile(&mut native, &BTreeMap::from([(key.to_string(), value)])).await?;
            if !matches_worker(&native) {
                return Err(io::Error::other(
                    "Worker reported a different effective value.",
                ));
            }
        }
        if let Some(snapshot) = &mut lock(&handle.settings, "SessionHandle.settings").snapshot {
            snapshot.settings.insert(key.into(), next.clone());
        }
        handle.record(actor, "settings");
        Ok(SettingStatus::Applied)
    }

    /// Saved debugger defaults (`lotus.debug.*`, lotus#56) for `session`: global, then its card
    /// (a secondary's parent card). Read on every request, so saved edits reach running sessions.
    pub fn debug_defaults(
        &self,
        session: &str,
        sessions: &SessionRegistry,
    ) -> io::Result<crate::settings_store::DebugDefaults> {
        let handle = sessions.handle(session)?;
        Ok(self
            .settings
            .resolve(handle.info().card())?
            .debug_defaults())
    }

    /// Changes so far to settings and input presets; see [`Supervisor::input_layout`].
    #[must_use]
    pub fn settings_revision(&self) -> u64 {
        self.settings_revision.load(Ordering::Acquire)
    }

    /// The input layout `session` uses now (lotus#63). Unlike worker settings it is resolved
    /// live, so saved global and card edits reach running sessions: global, then the card
    /// (a primary's own, a secondary's parent), then a secondary's runtime overrides.
    pub fn input_layout(
        &self,
        session: &str,
        sessions: &SessionRegistry,
    ) -> io::Result<(lotus_input::layout::Resolved, lotus_input::layout::Profile)> {
        self.input_layout_for(
            &SettingsTarget::Session {
                session: session.to_owned(),
            },
            sessions,
        )
    }

    /// Resolve input bindings for a Settings scope without querying a worker.
    pub fn input_layout_for(
        &self,
        target: &SettingsTarget,
        sessions: &SessionRegistry,
    ) -> io::Result<(lotus_input::layout::Resolved, lotus_input::layout::Profile)> {
        let resolution = match target {
            SettingsTarget::Global => self.settings.resolve(None)?,
            SettingsTarget::Card { card } => {
                self.known_card(card)?;
                self.settings.resolve(Some(card))?
            }
            SettingsTarget::Session { session } => {
                let handle = sessions.handle(session)?;
                let mut resolution = self.settings.resolve(handle.info().card())?;
                resolution.apply_runtime(&lock(&handle.settings, "SessionHandle.settings").runtime);
                resolution
            }
        };
        let input = resolution.input();
        let (library, _) = self.settings.input_presets();
        let mut resolved =
            lotus_input::layout::resolve(&library, input.preset.as_deref(), &input.overrides);
        resolved.problems.extend(input.problems);
        Ok((resolved, input.profile))
    }

    /// Saved input presets and files that could not be read.
    #[must_use]
    pub fn input_presets(&self) -> (Vec<lotus_input::layout::Preset>, Vec<String>) {
        self.settings.input_presets()
    }

    /// Export a builtin or saved input preset as JSON.
    pub fn export_input_preset(&self, name: &str) -> io::Result<String> {
        self.settings.export_preset(name)
    }

    /// Create, import, duplicate, rename or delete a saved input preset; returns its name
    /// and what an import or save dropped or filled in (unknown actions and bindings,
    /// actions taking the builtin bindings).
    pub fn change_input_preset(
        &self,
        change: crate::settings_store::PresetChange,
    ) -> io::Result<(String, Vec<lotus_input::layout::Problem>)> {
        self.require_control()?;
        let result = self.settings.change_preset(change);
        self.settings_revision.fetch_add(1, Ordering::AcqRel);
        result
    }

    pub(super) async fn set_runtime(
        &self,
        session: &str,
        changes: impl IntoIterator<Item = (String, Option<serde_json::Value>)>,
        actor: Actor,
        sessions: &SessionRegistry,
    ) -> io::Result<()> {
        let handle = sessions.handle(session)?;
        if matches!(handle.info().kind, SessionKind::Primary { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "a primary session's settings are its card's overrides: set them on the card",
            ));
        }
        let mut native = handle.native.lock().await;
        check_lease(&handle, actor_client(actor))?;
        for (key, value) in changes {
            let snapshot = lock(&handle.settings, "SessionHandle.settings")
                .snapshot
                .clone()
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "this session was restored from a checkpoint and runs with its settings",
                    )
                })?;
            if self.settings.managed().contains_key(&key) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{key} is managed by the host configuration profile"),
                ));
            }
            if is_lotus_layered(&key) {
                // Input layout: routed by the frontend, never sent to the worker.
                if let Some(value) = &value {
                    crate::settings_store::check(
                        &key,
                        value,
                        lotus_settings::Scope::SecondaryRuntime,
                        branch(&native),
                    )?;
                }
                let mut settings = lock(&handle.settings, "SessionHandle.settings");
                match value {
                    Some(value) => settings.runtime.insert(key, value),
                    None => settings.runtime.remove(&key),
                };
                continue;
            }
            let applied = match &value {
                Some(value) => {
                    crate::settings_store::check(
                        &key,
                        value,
                        lotus_settings::Scope::SecondaryRuntime,
                        branch(&native),
                    )?;
                    value.clone()
                }
                None => snapshot
                    .settings
                    .get(&key)
                    .map(|entry| entry.value.clone())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::InvalidInput,
                            format!("unknown setting {key}"),
                        )
                    })?,
            };
            let setting: lotus_protocol::debug::SettingValue =
                serde_json::from_value(applied).map_err(io::Error::other)?;
            // The worker refuses a non-live class while powered on, naming the class.
            apply_profile(&mut native, &BTreeMap::from([(key.clone(), setting)])).await?;
            let mut settings = lock(&handle.settings, "SessionHandle.settings");
            match value {
                Some(value) => settings.runtime.insert(key, value),
                None => settings.runtime.remove(&key),
            };
        }
        handle.record(actor, "settings");
        Ok(())
    }
}

fn is_lotus_layered(key: &str) -> bool {
    use lotus_settings::Owner;
    lotus_settings::Registry::builtin()
        .get(key)
        .is_some_and(|d| matches!(d.owner, Owner::Input | Owner::Debugger))
}

/// Apply classes Lotus reads from the saved layers at use, so a saved change is in effect.
fn resolved_live(apply: lotus_settings::Apply) -> bool {
    use lotus_settings::Apply;
    matches!(apply, Apply::Routing | Apply::DebugRequest)
}

fn same_setting(key: &str, left: &serde_json::Value, right: &serde_json::Value) -> bool {
    if left == right {
        return true;
    }
    // Native float settings are backed by single-precision settings bindings.
    if lotus_settings::Registry::builtin()
        .get(key)
        .is_some_and(|descriptor| matches!(descriptor.kind, lotus_settings::Kind::Float { .. }))
    {
        return matches!((left.as_f64(), right.as_f64()),
            (Some(left), Some(right)) if left as f32 == right as f32);
    }
    false
}
