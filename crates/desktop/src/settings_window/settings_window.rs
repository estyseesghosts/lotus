//! The one Settings window (lotus#53): a separate, resizable, non-modal GPUI window over the
//! settings registry (`lotus-settings`, lotus#50) and the layered stores (lotus#51).
//!
//! - One per process. [`open`] focuses the existing window and switches its target; the
//!   gear, Ctrl+, and the card actions in the sidebar all call it.
//! - Targets are the saved global defaults and one card's saved overrides
//!   ([`Target`]). A card is edited whether or not its primary runs. Live secondary
//!   sessions expose temporary Controls settings.
//! - Rows come from the registry for the target's scope. Worker and input settings are read
//!   and written through `Supervisor::settings` and `Supervisor::set_setting`; desktop
//!   preferences through the main window's `desktop.json` store. Host settings are shown
//!   read-only (they live in the host JSON).
//! - Editing here never sends input to a guest: the window has its own focus, and the main
//!   window only maps keys while its screens are focused.

use std::sync::Arc;

use gpui::{App, AppContext, Context, FocusHandle, IntoElement, Render, Window, WindowHandle};
use lotus_session::supervisor::{SettingChange, SettingStatus, SettingsTarget, Supervisor};
use lotus_session::telemetry::Actor;
use lotus_settings::{Availability, Descriptor, Group, Kind, Owner, Registry, Scope};
use serde_json::Value;
use silvestris::ActiveTheme;

use crate::desktop_preferences::DesktopPreferences;
use crate::input_routing::InputRouting;

/// Apply and persist one scale edit from the Settings section. The section
/// owns no copy: this is the consumer half of its change callback.
fn persist_scale(scale: silvestris::core::scale_preferences::ScalePreferences, cx: &mut App) {
    silvestris::scaling::set_preferences(scale, cx);
    if let Some(preferences) = crate::desktop_preferences::get(cx) {
        preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| store.ui.scale = scale);
        });
    }
    if let Some(registry) = silvestris::command::application_registry(cx) {
        silvestris::scale_commands::refresh(&registry, cx);
    }
}

/// What the window edits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    Global,
    /// One card's saved overrides; its primary may be stopped.
    Card(String),
    Secondary(String),
}

impl Target {
    pub(super) fn scope(&self) -> Scope {
        match self {
            Target::Global => Scope::Global,
            Target::Card(_) => Scope::Primary,
            Target::Secondary(_) => Scope::SecondaryRuntime,
        }
    }

    pub(super) fn settings_target(&self) -> SettingsTarget {
        match self {
            Target::Global => SettingsTarget::Global,
            Target::Card(card) => SettingsTarget::Card { card: card.clone() },
            Target::Secondary(session) => SettingsTarget::Session {
                session: session.clone(),
            },
        }
    }

    /// The `source` a value saved at this target reports.
    pub(super) fn layer(&self) -> &'static str {
        match self {
            Target::Global => "global",
            Target::Card(_) => "card",
            Target::Secondary(_) => "runtime",
        }
    }
}

/// MCP link text for Settings, pushed by the root when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct McpStatusText(&'static str);

impl McpStatusText {
    pub(crate) fn new(text: &'static str) -> Self {
        Self(text)
    }

    pub(crate) fn as_str(&self) -> &'static str {
        self.0
    }
}

/// Status snapshots the root pushes into Settings.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct RootStatus {
    pub(super) mcp_status: McpStatusText,
    pub(super) presence_status: crate::presence::Status,
}

impl RootStatus {
    pub(crate) fn new(mcp_status: McpStatusText, presence_status: crate::presence::Status) -> Self {
        Self {
            mcp_status,
            presence_status,
        }
    }
}

/// Root-supplied inputs captured when Settings opens.
#[derive(Clone)]
pub(crate) struct RootInputs {
    routing: Option<Arc<InputRouting>>,
    status: RootStatus,
}

impl RootInputs {
    pub(crate) fn new(routing: Option<Arc<InputRouting>>, status: RootStatus) -> Self {
        Self { routing, status }
    }
}

/// The loaded settings report and the lists that arrive with it. `generation`
/// is the stale-report guard: a load for a previous target is dropped.
#[derive(Default)]
pub(super) struct ReportState {
    pub(super) report: Option<Value>,
    pub(super) report_error: Option<String>,
    pub(super) generation: u64,
    pub(super) cards: Vec<String>,
    pub(super) presets: Vec<String>,
}

/// Asset-list state: the last listing shown and the approval panel state.
pub(super) struct AssetsState {
    pub(super) seen: Vec<String>,
    pub(super) panel: std::rc::Rc<std::cell::RefCell<silvestris::file_panel::PanelState>>,
}

/// Bridge from the window-controls setting callback to the preferences entity.
pub(super) struct ControlSideBridge {
    pub(super) tx:
        tokio::sync::mpsc::UnboundedSender<silvestris::core::presentation::WindowControlSide>,
    pub(super) rx:
        tokio::sync::mpsc::UnboundedReceiver<silvestris::core::presentation::WindowControlSide>,
}

/// Emitted when the Settings window closes.
pub(crate) enum SettingsEvent {
    Closed,
}

impl gpui::EventEmitter<SettingsEvent> for SettingsWindow {}

/// The open Settings window, if any.
pub(super) struct Opened(pub(super) WindowHandle<SettingsWindow>);

impl gpui::Global for Opened {}

/// Open the Settings window on `target`, or focus the open one and switch it there.
pub(crate) fn open(
    cx: &mut App,
    host: Option<Arc<Supervisor>>,
    control: bool,
    inputs: RootInputs,
    target: Target,
) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        let routing = inputs.routing.clone();
        let status = inputs.status.clone();
        let switched = handle.update(cx, |view, window, cx| {
            view.control = control;
            view.controllers.routing = routing;
            view.set_mcp_status(status.mcp_status, cx);
            view.root_status = status;
            view.set_target(target.clone(), cx);
            window.activate_window();
        });
        if switched.is_ok() {
            return;
        }
    }
    let preferences = crate::desktop_preferences::ensure(cx);
    let saved = preferences
        .read(cx)
        .values()
        .settings_bounds
        .and_then(|b| bounds_from(&serde_json::json!([b[0], b[1], b[2], b[3]])));
    // HIG p. 244: preferences windows are not resizable; only the saved
    // origin is reused, and the pane sets the size (settings_window/shared.rs).
    let options = super::shared::settings_options(saved, cx);
    let build = |window: &mut Window, cx: &mut App| {
        super::shared::build_settings_window(
            window,
            cx,
            &preferences,
            host,
            control,
            inputs,
            target,
        )
    };
    let opened = silvestris::chrome::open_window(options, cx, build);
    match opened {
        Ok(handle) => {
            handle
                .update(cx, |view, window, cx| window.focus(&view.focus, cx))
                .ok();
            cx.set_global(Opened(handle));
        }
        Err(error) => tracing::warn!(%error, "cannot open the Settings window"),
    }
}

/// Publish field text that changed but was never submitted or blurred. Quit
/// calls this before the preferences queues flush.
pub(crate) fn flush_pending(cx: &mut App) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        if let Err(error) = handle.update(cx, |view, _window, cx| view.commit_pending(cx)) {
            tracing::warn!(%error, "cannot commit pending settings fields on quit");
        }
    }
}

/// Every way the window closes (title bar, Esc, the main window closing) saves its bounds
/// and forgets the handle. `remove_window` skips `on_window_should_close`, so the Esc and
/// main-window paths call this themselves.
use super::shared::bounds_from;

pub(crate) struct SettingsWindow {
    pub(super) preferences: gpui::Entity<DesktopPreferences>,
    pub(super) root_status: RootStatus,
    pub(super) host: Option<Arc<Supervisor>>,
    pub(super) control: bool,
    pub(super) target: Target,
    pub(super) group: Group,
    /// Loaded report state for `target`, with the stale-report guard.
    pub(super) report_state: ReportState,
    /// Last asset listing shown, so a refresh from the host's scan worker redraws once.
    pub(super) assets: AssetsState,
    pub(super) error: Option<String>,
    pub(super) focus: FocusHandle,
    pub(super) prefs: super::shared::PreferencesState,
    /// One host owns Settings navigation, measurement and scroll state. It is
    /// recreated only when the target's category set changes.
    pub(super) preferences_host: gpui::Entity<silvestris::preferences::PreferencesHost>,
    pub(super) controllers: super::controllers::Panel,
    pub(super) binding_editor: super::bindings::Editor,
    /// One retained entity: rebuilding it per render would lose field focus
    /// and drag state. It reads the runtime scale every frame.
    pub(super) scale_section: gpui::Entity<silvestris::preferences::ScaleSection>,
    /// Bridge from `WindowControlsSetting`'s callback, which has no `App`, to
    /// the preferences entity. The callback never touches storage itself.
    pub(super) control_side: ControlSideBridge,
}

impl SettingsWindow {
    pub(super) fn initial_assets_panel(
        preferences: &gpui::Entity<DesktopPreferences>,
        cx: &App,
    ) -> std::rc::Rc<std::cell::RefCell<silvestris::file_panel::PanelState>> {
        std::rc::Rc::new(std::cell::RefCell::new(
            preferences.read(cx).values().assets_panel.clone(),
        ))
    }

    pub(super) fn new(
        preferences: gpui::Entity<DesktopPreferences>,
        host: Option<Arc<Supervisor>>,
        control: bool,
        inputs: RootInputs,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        super::shared::spawn_host_watcher(host.clone(), window, cx);
        let (control_side_tx, control_side_rx) = tokio::sync::mpsc::unbounded_channel();
        let scale_section = cx.new(|cx| {
            silvestris::preferences::ScaleSection::new(window, cx).on_change(persist_scale)
        });
        let host_owner = cx.entity().downgrade();
        let assets_panel = Self::initial_assets_panel(&preferences, cx);
        let mut view = Self {
            preferences,
            root_status: inputs.status,
            host,
            control,
            target,
            group: Group::General,
            report_state: ReportState::default(),
            assets: AssetsState {
                seen: Vec::new(),
                panel: assets_panel,
            },
            error: None,
            focus: cx.focus_handle(),
            prefs: super::shared::PreferencesState::default(),
            preferences_host: cx
                .new(|_| super::shared::make_preferences_host(host_owner, Vec::new(), 0.0)),
            controllers: super::controllers::Panel::default(),
            binding_editor: super::bindings::Editor::default(),
            scale_section,
            control_side: ControlSideBridge {
                tx: control_side_tx,
                rx: control_side_rx,
            },
        };
        view.controllers.routing = inputs.routing;
        view.refresh_controllers(cx);
        view.init_binding_editor(window, cx);
        let this = cx.entity().downgrade();
        let categories = view.categories();
        let chrome_height = cx.theme().metrics.titlebar_height;
        view.preferences_host =
            cx.new(|_| super::shared::make_preferences_host(this, categories, chrome_height));
        view.refresh(cx);
        view
    }
}

#[cfg(test)]
impl SettingsWindow {
    /// Test construction matching `shared.rs` tests (global target, no host).
    pub(crate) fn new_for_test(window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        Self::new(
            crate::desktop_preferences::ensure(cx),
            None,
            true,
            RootInputs::new(None, RootStatus::default()),
            Target::Global,
            window,
            cx,
        )
    }

    /// Focus the settings search field (created during first render).
    pub(crate) fn focus_search_for_test(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        use gpui::Focusable as _;
        if let Some(search) = self.prefs.search.clone() {
            window.focus(&search.read(cx).focus_handle(cx), cx);
        }
    }
}

impl SettingsWindow {
    pub(crate) fn set_mcp_status(&mut self, text: McpStatusText, cx: &mut Context<'_, Self>) {
        if self.root_status.mcp_status != text {
            self.root_status.mcp_status = text;
            cx.notify();
        }
    }

    pub(super) fn drain_control_side(&mut self, cx: &mut Context<Self>) {
        while let Ok(side) = self.control_side.rx.try_recv() {
            self.apply_window_control_side(side, cx);
        }
    }

    pub(super) fn apply_window_control_side(
        &mut self,
        side: silvestris::core::presentation::WindowControlSide,
        cx: &mut Context<Self>,
    ) {
        self.preferences
            .update(cx, |prefs, cx| prefs.set_window_control_side(cx, side));
    }

    pub(super) fn set_target(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.target != target {
            self.target = target;
            self.prefs.fields.clear();
            self.prefs.field_errors.clear();
            self.prefs.reset_card = None;
            self.binding_editor.clear_scope();
            self.cancel_binding_capture(cx);
            let owner = cx.entity().downgrade();
            let categories = self.categories();
            let chrome_height = cx.theme().metrics.titlebar_height;
            let group = self.group;
            self.preferences_host =
                cx.new(|_| super::shared::make_preferences_host(owner, categories, chrome_height));
            self.preferences_host.update(cx, |host, cx| {
                host.controller_mut()
                    .set_current(Some(super::shared::group_id(group).into()));
                cx.notify();
            });
            self.report_state.report = None;
            self.report_state.report_error = None;
            self.error = None;
        }
        self.refresh(cx);
    }

    /// Reload the target's report and the card list.
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.report_state.generation += 1;
        let generation = self.report_state.generation;
        let Some(host) = self.host.clone() else {
            cx.notify();
            return;
        };
        let target = self.target.settings_target();
        let loading = cx.background_spawn(async move {
            let service = host.settings_service();
            let registry = host.session_registry();
            let report = service.settings(&target, registry).await;
            let cards = host.cards();
            let presets = service
                .input_presets()
                .0
                .into_iter()
                .map(|p| p.name)
                .collect();
            let layout = service
                .input_layout_for(&target, registry)
                .ok()
                .map(|(l, _)| l);
            (report, cards, presets, layout)
        });
        cx.spawn(async move |this, cx| {
            let (report, cards, presets, layout) = loading.await;
            this.update(cx, |view, cx| {
                view.apply_report(generation, report, cards, presets, layout, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Apply a report only if it belongs to the target still selected. A
    /// response for the previous target is dropped rather than painted.
    pub(super) fn apply_report(
        &mut self,
        generation: u64,
        report: Result<Value, std::io::Error>,
        cards: Result<Vec<String>, std::io::Error>,
        presets: Vec<String>,
        layout: Option<lotus_input::layout::Resolved>,
        cx: &mut Context<Self>,
    ) {
        if self.report_state.generation != generation {
            return;
        }
        match report {
            Ok(report) => {
                self.report_state.report = Some(report);
                self.report_state.report_error = None;
            }
            Err(error) => {
                self.report_state.report = None;
                self.report_state.report_error = Some(error.to_string());
            }
        }
        if let Ok(cards) = cards {
            self.report_state.cards = cards;
        }
        self.report_state.presets = presets;
        self.binding_editor.layout = layout;
        cx.notify();
    }

    /// Save (`Some`) or remove (`None`) one value at the current target.
    pub(super) fn write(
        &mut self,
        descriptor: &Descriptor,
        value: Option<Value>,
        cx: &mut Context<Self>,
    ) {
        if matches!(descriptor.kind, Kind::Bindings { .. })
            && (self.binding_editor.pending.contains(&self.target)
                || self.binding_editor.layout.is_none())
        {
            return;
        }
        let (_, source) = self.value(descriptor, cx);
        if self.editable(descriptor, &source).is_err() {
            return;
        }
        if let Some(value) = &value {
            if let Err(error) = descriptor.validate(value) {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        }
        if self.prefs.field_errors.remove(&descriptor.key).is_some() {
            cx.notify();
        }
        if descriptor.owner == Owner::Desktop {
            self.error = None;
            if let Some(value) = value.or_else(|| Some(descriptor.default.clone())) {
                let key = descriptor.key.clone();
                self.preferences
                    .update(cx, |prefs, cx| prefs.set_value(cx, &key, value));
            }
            cx.notify();
            return;
        }
        let Some(host) = self.host.clone() else {
            return;
        };
        let ui_target = self.target.clone();
        let target = ui_target.settings_target();
        let key = descriptor.key.clone();
        let saving = cx.background_spawn(async move {
            host.settings_service()
                .set_setting(
                    &target,
                    &key,
                    value,
                    Actor::Desktop,
                    host.session_registry(),
                )
                .await
        });
        let binding = matches!(descriptor.kind, Kind::Bindings { .. });
        if binding {
            self.binding_editor.pending.push(ui_target.clone());
            cx.notify();
        }
        self.track_write(ui_target, binding, saving, cx);
    }

    pub(super) fn reset_card(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.target != target || !matches!(target, Target::Card(_)) || !saved_editable(self) {
            return;
        }
        let Some(host) = self.host.clone() else {
            return;
        };
        self.prefs.field_errors.clear();
        let saved = target.settings_target();
        let saving = cx.background_spawn(async move {
            host.settings_service()
                .reset_settings(&saved, Actor::Desktop, host.session_registry())
                .await
        });
        self.track_write(target, false, saving, cx);
    }

    pub(super) fn track_write(
        &self,
        ui_target: Target,
        binding: bool,
        saving: gpui::Task<std::io::Result<Vec<SettingChange>>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = saving.await;
            this.update(cx, |view, cx| {
                if binding {
                    view.binding_editor
                        .pending
                        .retain(|target| target != &ui_target);
                }
                if view.target == ui_target {
                    if binding {
                        view.binding_editor.layout = None;
                    }
                    view.error = match result {
                        Err(error) => Some(error.to_string()),
                        Ok(changes) => changes
                            .into_iter()
                            .find(|change| change.status == SettingStatus::Rejected)
                            .and_then(|change| change.reason)
                            .map(|reason| {
                                format!("Saved for the next start. Live update failed. {reason}")
                            }),
                    };
                    view.refresh(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Settings of `group` shown for the current target.
    pub(super) fn rows(&self, group: Group) -> Vec<&'static Descriptor> {
        let scope = self.target.scope();
        Registry::builtin()
            .descriptors()
            .iter()
            .filter(|d| d.group == group && d.scopes.allows(scope) && d.presentation().has_row())
            .filter(|d| scope != Scope::SecondaryRuntime || d.owner == Owner::Input)
            .collect()
    }

    /// Effective value and its source for one row.
    pub(super) fn value(&self, descriptor: &Descriptor, cx: &App) -> (Value, String) {
        match descriptor.owner {
            Owner::Desktop => {
                let stored = self.preferences.read(cx).value(&descriptor.key);
                let value = stored.clone().unwrap_or_else(|| descriptor.default.clone());
                let source = if value == descriptor.default {
                    "default"
                } else {
                    "desktop.json"
                };
                (value, source.into())
            }
            Owner::Host => (
                self.host
                    .as_ref()
                    .and_then(|host| host_value(host, &descriptor.key))
                    .unwrap_or_else(|| descriptor.default.clone()),
                "host.json".into(),
            ),
            Owner::Azahar | Owner::Input | Owner::Debugger => {
                let entry = self
                    .report_state
                    .report
                    .as_ref()
                    .map(|report| &report["settings"][&descriptor.key]);
                match entry {
                    Some(entry) if !entry.is_null() => (
                        entry["value"].clone(),
                        entry["source"].as_str().unwrap_or("default").to_string(),
                    ),
                    _ => (descriptor.default.clone(), "default".into()),
                }
            }
        }
    }

    pub(super) fn editable(
        &self,
        descriptor: &Descriptor,
        source: &str,
    ) -> Result<(), &'static str> {
        match descriptor.owner {
            Owner::Desktop => Ok(()),
            Owner::Host => {
                Err("Set in the host configuration (host.json); read when the host starts.")
            }
            Owner::Azahar | Owner::Input | Owner::Debugger => {
                if self.host.is_none() {
                    Err("No host configuration: start LOTUS with a host.json to change this.")
                } else if !self.control {
                    Err("This host is read-only (allow_control is off).")
                } else if self.report_state.report.is_none() {
                    Err("Saved settings are unavailable.")
                } else if saved_read_only(self) {
                    Err("The saved settings file is read-only until it can be repaired.")
                } else if source == "managed" {
                    Err("Managed by the host configuration profile.")
                } else if self.unavailable_on_mounted_worker(descriptor) {
                    Err("Unavailable on the mounted worker backend.")
                } else {
                    Ok(())
                }
            }
        }
    }

    pub(super) fn unavailable_on_mounted_worker(&self, descriptor: &Descriptor) -> bool {
        matches!(descriptor.availability, Availability::BranchOnly { .. })
            && self
                .report_state
                .report
                .as_ref()
                .and_then(|report| report["effective_settings"].as_object())
                .is_some_and(|settings| {
                    !settings.is_empty() && !settings.contains_key(&descriptor.key)
                })
    }

    /// Pending restarts for saved settings, and the limit in effect for an unset or zero
    /// host budget, which the field alone cannot show (`Policy::budget`, lotus#56).
    pub(super) fn pending_note(&self, key: &str) -> Option<String> {
        if let Some(note) = self.host.as_deref().and_then(|host| budget_note(host, key)) {
            return Some(note);
        }
        let report = self.report_state.report.as_ref()?;
        if let Some(cards) = report["pending_cards"][key].as_array() {
            return Some(if cards.len() == 1 {
                "Restart required on one mounted card.".into()
            } else {
                format!("Restart required on {} mounted cards.", cards.len())
            });
        }
        let details = &report["pending_details"][key];
        if details["status"] != "pending" {
            return None;
        }
        let effective = &details["effective"];
        if effective.is_null() {
            Some("Applies at the next start.".into())
        } else if details["apply"] == "live" {
            Some(format!("Saved. Current worker value is {effective}."))
        } else {
            Some(format!(
                "Restart required. Current worker value is {effective}."
            ))
        }
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain_control_side(cx);
        self.render_preferences(window, cx)
    }
}

/// A Lotus host setting's current value from the running host, if it reports one.
/// The limit the supervisor enforces for an optional host budget
/// (`lotus_session::policy::Policy`), as reported under `policy` by `lotus_status`.
fn budget_note(host: &Supervisor, key: &str) -> Option<String> {
    let policy = &host.config().policy;
    let limit = match key.strip_prefix("lotus.host.policy.")? {
        "rewind_sessions" => policy.rewind_limit(),
        "rewind_memory_mib" => policy.rewind_memory_limit(),
        "gpu_capture_sessions" => policy.gpu_capture_limit(),
        "snapshot_slots" => policy.snapshot_limit(),
        _ => return None,
    };
    Some(limit.map_or_else(
        || "In effect: unlimited.".into(),
        |limit| format!("In effect: {limit}."),
    ))
}

fn host_value(host: &Supervisor, key: &str) -> Option<Value> {
    let config = serde_json::to_value(host.config()).ok()?;
    let mut value = &config;
    for part in key.strip_prefix("lotus.host.")?.split('.') {
        value = value.get(part)?;
    }
    Some(value.clone())
}

/// Allowed values of a choice setting.
/// A nullable choice offers null ("unset") first.
pub(super) fn choices(kind: &Kind) -> Option<Vec<Value>> {
    let (nullable, list): (bool, Vec<Value>) = match kind {
        Kind::Integer {
            choices: Some(list),
            nullable,
            ..
        } => (*nullable, list.iter().map(|c| Value::from(*c)).collect()),
        Kind::String {
            choices: Some(list),
            nullable,
            ..
        } => (
            *nullable,
            list.iter().map(|c| Value::from(c.clone())).collect(),
        ),
        _ => return None,
    };
    Some(
        nullable
            .then_some(Value::Null)
            .into_iter()
            .chain(list)
            .collect(),
    )
}

/// Label of a choice; null on a debugger default leaves the request field to the worker.
pub(super) fn choice_text(descriptor: &Descriptor, value: &Value) -> String {
    if value.is_null() {
        return if descriptor.owner == Owner::Debugger {
            "Worker default".into()
        } else {
            "Unset".into()
        };
    }
    descriptor
        .choice_label(value)
        .map_or_else(|| display(value), str::to_string)
}

/// Step, bounds and integer-ness of a numeric setting.
pub(super) fn stepper(kind: &Kind) -> Option<(f64, Option<f64>, Option<f64>, bool)> {
    match kind {
        Kind::Integer {
            min,
            max,
            choices: None,
            ..
        } => Some((1.0, min.map(|v| v as f64), max.map(|v| v as f64), true)),
        Kind::Float { min, max } => {
            let step = match (min, max) {
                (Some(low), Some(high)) => nice_step((high - low) / 100.0),
                _ => 0.1,
            };
            Some((step, *min, *max, false))
        }
        _ => None,
    }
}

/// `raw` rounded up to 1, 2 or 5 times a power of ten.
fn nice_step(raw: f64) -> f64 {
    if raw <= 0.0 || !raw.is_finite() {
        return 0.1;
    }
    let power = 10f64.powf(raw.log10().floor());
    let mantissa = raw / power;
    let nice = if mantissa <= 1.0 {
        1.0
    } else if mantissa <= 2.0 {
        2.0
    } else if mantissa <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * power
}

pub(super) fn display(value: &Value) -> String {
    match value {
        Value::Bool(true) => "On".into(),
        Value::Bool(false) => "Off".into(),
        Value::Null => "—".into(),
        Value::String(text) if text.is_empty() => "(empty)".into(),
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        other => {
            let text = other.to_string();
            if text.len() > 48 {
                format!("{}…", &text[..text.floor_char_boundary(47)])
            } else {
                text
            }
        }
    }
}

pub(super) fn reset_label(target: &Target, descriptor: &Descriptor) -> &'static str {
    match (target, descriptor.owner) {
        (_, Owner::Desktop) => "Reset to default",
        (Target::Global, _) => "Reset to default",
        (Target::Card(_), _) => "Reset to Global",
        (Target::Secondary(_), _) => "Use inherited binding",
    }
}

pub(super) fn saved_editable(view: &SettingsWindow) -> bool {
    view.control && view.report_state.report.is_some() && !saved_read_only(view)
}

pub(super) fn saved_read_only(view: &SettingsWindow) -> bool {
    let name = match view.target {
        Target::Global => "global.json",
        Target::Card(_) => "lotus-settings.json",
        Target::Secondary(_) => return false,
    };
    view.report_state
        .report
        .as_ref()
        .and_then(|report| report["read_only"].as_array())
        .is_some_and(|paths| {
            paths.iter().filter_map(Value::as_str).any(|path| {
                std::path::Path::new(path)
                    .file_name()
                    .is_some_and(|file| file == name)
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lotus_window::test_preview;
    use crate::theme;
    use gpui::px;

    fn test_settings(
        host: Option<Arc<Supervisor>>,
        control: bool,
        target: Target,
        window: &mut Window,
        cx: &mut Context<'_, SettingsWindow>,
    ) -> SettingsWindow {
        SettingsWindow::new(
            crate::desktop_preferences::ensure(cx),
            host,
            control,
            RootInputs::new(None, RootStatus::default()),
            target,
            window,
            cx,
        )
    }

    #[test]
    fn shared_checkbox_writes_only_its_setting_and_read_only_boolean_cannot_activate() {
        use gpui::{Modifiers, TestAppContext, VisualTestContext};
        use silvestris::{ThemeId, ThemePreference};
        struct Row {
            settings: gpui::Entity<SettingsWindow>,
            descriptor: &'static Descriptor,
        }
        impl Render for Row {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let row = self.settings.update(cx, |settings, cx| {
                    settings.form_row(self.descriptor, window, cx)
                });
                silvestris::preferences::Form::new(200.0).row(row)
            }
        }
        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
        for theme in ThemeId::ALL {
            let mut app = TestAppContext::single();
            app.update(|cx| cx.set_reduce_motion(true));
            app.update(|cx| {
                silvestris::test_support::initialize(ThemePreference::explicit(theme), cx)
            });
            let (main, _) = app.add_window_view(test_preview);
            let key = "lotus.desktop.sessions_open";
            let descriptor = Registry::builtin()
                .descriptors()
                .iter()
                .find(|d| d.key == key)
                .unwrap();
            let (row, cx) = app.add_window_view(|window, cx| Row {
                settings: cx.new(|cx| test_settings(None, false, Target::Global, window, cx)),
                descriptor,
            });
            draw(cx);
            let checkbox = cx
                .debug_bounds("toggle-lotus.desktop.sessions_open")
                .unwrap();
            cx.simulate_click(checkbox.center(), Modifiers::default());
            draw(cx);
            cx.update(|_, cx| {
                assert_eq!(
                    crate::lotus_window::preferences_of(&main, cx)
                        .read(cx)
                        .value(key)
                        .unwrap_or_default(),
                    Value::Bool(false)
                );
                assert_eq!(
                    crate::lotus_window::preferences_of(&main, cx)
                        .read(cx)
                        .value("lotus.desktop.inspector_open")
                        .unwrap_or_default(),
                    Value::Bool(false)
                );
            });
            cx.simulate_keystrokes("space");
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
            });
            draw(cx);
            cx.update(|_, cx| {
                assert_eq!(
                    crate::lotus_window::preferences_of(&main, cx)
                        .read(cx)
                        .value(key)
                        .unwrap_or_default(),
                    Value::Bool(true)
                )
            });
            let locked = Registry::builtin()
                .descriptors()
                .iter()
                .find(|d| d.key == "use_hw_shader")
                .unwrap();
            cx.update(|_, cx| {
                row.update(cx, |row, cx| {
                    row.descriptor = locked;
                    cx.notify();
                })
            });
            draw(cx);
            let checkbox = cx.debug_bounds("toggle-use_hw_shader").unwrap();
            cx.simulate_click(checkbox.center(), Modifiers::default());
            cx.simulate_keystrokes("space");
            cx.simulate_event(gpui::KeyUpEvent {
                keystroke: gpui::Keystroke::parse("space").unwrap(),
            });
            draw(cx);
            cx.update(|window, cx| {
                assert!(window.focused(cx).is_none());
                assert!(row.read(cx).settings.read(cx).error.is_none());
                assert_eq!(
                    crate::lotus_window::preferences_of(&main, cx)
                        .read(cx)
                        .value(key)
                        .unwrap_or_default(),
                    Value::Bool(true)
                );
            });
        }
    }

    /// The section's callback is the only write path: it applies the framework
    /// value and stores the same value, including independent text modes.
    #[test]
    fn scale_section_edits_persist_linked_and_independent_modes() {
        use silvestris::core::scale_preferences::{FontScaleMode, ScalePercent, ScalePreferences};

        let app = gpui::TestAppContext::single();
        let path =
            std::env::temp_dir().join(format!("lotus-scale-section-{}.json", std::process::id()));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let store = crate::desktop_preferences::install(Some(path.clone()), cx);
            let percent = |value| ScalePercent::try_from(value).unwrap();

            let linked = ScalePreferences::default().with_ui_percent(percent(130));
            persist_scale(linked, cx);
            assert_eq!(
                silvestris::scaling::preferences(cx).font_mode(),
                FontScaleMode::FollowInterface
            );
            assert_eq!(store.read(cx).ui().scale, linked);

            let independent = linked.with_font_percent(percent(90));
            persist_scale(independent, cx);
            assert_eq!(
                silvestris::scaling::preferences(cx)
                    .effective()
                    .font_percent(),
                percent(90)
            );
            assert_eq!(store.read(cx).ui().scale, independent);
            assert_eq!(
                store.read(cx).ui().scale.font_mode(),
                FontScaleMode::Independent(percent(90))
            );

            let reset = independent.reset_all();
            persist_scale(reset, cx);
            assert_eq!(
                silvestris::scaling::preferences(cx),
                ScalePreferences::default()
            );
            assert_eq!(store.read(cx).ui().scale, ScalePreferences::default());
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// A ScaleSection edit survives closing Settings and a fresh process: the
    /// serialized mode is independent, not just the two effective percentages.
    #[test]
    fn a_settings_scale_edit_restarts_in_the_same_linked_or_independent_mode() {
        use silvestris::core::scale_preferences::{FontScaleMode, ScalePercent, ScalePreferences};

        let path =
            std::env::temp_dir().join(format!("lotus-scale-restart-{}.json", std::process::id()));
        let percent = |value| ScalePercent::try_from(value).unwrap();
        let independent = ScalePreferences::default()
            .with_ui_percent(percent(130))
            .with_font_percent(percent(90));

        let first = gpui::TestAppContext::single();
        first.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let store = crate::desktop_preferences::install(Some(path.clone()), cx);
            persist_scale(independent, cx);
            store.update(cx, |prefs, cx| prefs.flush_now(cx)).unwrap();
        });

        let second = gpui::TestAppContext::single();
        second.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            );
            let store = crate::desktop_preferences::install(Some(path.clone()), cx);
            let saved = store.read(cx).ui().scale;
            assert_eq!(saved, independent, "the document keeps the mode");
            assert_eq!(saved.font_mode(), FontScaleMode::Independent(percent(90)));
            silvestris::scaling::set_preferences(saved, cx);
            let runtime = silvestris::scaling::preferences(cx);
            assert_eq!(runtime, independent);
            assert_eq!(runtime.effective().ui_percent(), percent(130));
            assert_eq!(runtime.effective().font_percent(), percent(90));
        });
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// Typing into a Settings field without pressing Enter or leaving it leaves
    /// the text dirty. Quit publishes it before the one writer flushes, so the
    /// last edit is not replaced by the previously committed value.
    #[test]
    fn a_dirty_settings_field_is_published_before_quit_flushes() {
        use gpui::{size, Focusable, Modifiers, TestAppContext, VisualTestContext};
        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let path =
            std::env::temp_dir().join(format!("lotus-dirty-field-{}.json", std::process::id()));
        // Install the file-backed entity first; the window adopts the global.
        let _store = app.update(|cx| crate::desktop_preferences::install(Some(path.clone()), cx));
        let (main, main_cx) = app.add_window_view(test_preview);
        main_cx.simulate_resize(size(px(1280.), px(880.)));
        draw(main_cx);
        let (settings, settings_cx) =
            app.add_window_view(|window, cx| test_settings(None, true, Target::Global, window, cx));
        draw(settings_cx);
        let general = settings_cx
            .debug_bounds("preference-pane-general")
            .expect("overview icon");
        settings_cx.simulate_click(general.center(), Modifiers::default());
        draw(settings_cx);

        let key = "lotus.desktop.inspector_width";
        settings_cx.update(|window, cx| {
            settings.update(cx, |view, cx| {
                assert!(
                    view.prefs.fields.contains_key(key),
                    "the General pane mounts the inspector width field"
                );
                let field = view.prefs.fields.get(key).unwrap().clone();
                // A controlled field only keeps typed text while focused.
                let focus = field.read(cx).focus_handle(cx);
                window.focus(&focus, cx);
                field.update(cx, |field, cx| field.set_text("512".to_string(), cx));
                assert_eq!(field.read(cx).text(), "512", "field holds the typed text");
                view.prefs.dirty.insert(key.into());
            });
        });
        let handle = settings_cx.update(|window, _| {
            window
                .window_handle()
                .downcast::<SettingsWindow>()
                .expect("Settings window handle")
        });
        settings_cx.cx.update(|cx| cx.set_global(Opened(handle)));
        settings_cx
            .cx
            .update(crate::desktop_preferences::flush_on_quit);
        settings_cx.cx.update(|cx| {
            assert_eq!(
                crate::lotus_window::preferences_of(&main, cx)
                    .read(cx)
                    .value(key)
                    .unwrap_or_default(),
                serde_json::json!(512.0),
                "Quit published the typed value"
            );
        });
        assert_eq!(
            crate::preferences::Store::load(Some(path.clone()))
                .values
                .inspector_width,
            512.0
        );
        crate::cleanup::remove_if_present(path).expect("remove the test file");
    }

    /// A card scope edits that card's saved overrides; the application-wide
    /// scale section stays on the Global target only.
    #[test]
    fn the_scale_section_is_not_mounted_for_a_card_target() {
        use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(
                silvestris::ThemePreference::explicit(silvestris::ThemeId::AQUA_LIGHT),
                cx,
            )
        });
        let (_main, main_cx) = app.add_window_view(test_preview);
        main_cx.simulate_resize(size(px(1280.), px(880.)));
        draw(main_cx);
        let (_settings, cx) = app.add_window_view(|window, cx| {
            test_settings(None, true, Target::Card("dev".into()), window, cx)
        });
        draw(cx);
        let general = cx
            .debug_bounds("preference-pane-general")
            .expect("overview icon");
        cx.simulate_click(general.center(), Modifiers::default());
        draw(cx);
        assert!(
            cx.debug_bounds("scale-interface-percent").is_none(),
            "a card target must not change the application scale"
        );
    }

    #[test]
    fn appearance_controls_switch_both_dimensions_in_open_main_and_settings_windows() {
        use gpui::{size, Modifiers, TestAppContext, VisualTestContext};
        use silvestris::{ActiveTheme, ThemeFamily, ThemeId, ThemePreference};
        fn draw(cx: &mut VisualTestContext) {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
        }
        let mut app = TestAppContext::single();
        app.update(|cx| cx.set_reduce_motion(true));
        app.update(|cx| {
            silvestris::test_support::initialize(ThemePreference::explicit(ThemeId::AQUA_LIGHT), cx)
        });
        let (main, main_cx) = app.add_window_view(test_preview);
        main_cx.simulate_resize(size(px(1280.), px(880.)));
        draw(main_cx);
        let main_handle = main_cx.update(|window, _| window.window_handle());
        let (_, cx) = app
            .add_window_view(|window, cx| test_settings(None, false, Target::Global, window, cx));
        draw(cx);
        // Opens on the overview (HIG p. 244); its General icon shows the pane.
        let general = cx
            .debug_bounds("preference-pane-general")
            .expect("overview icon");
        cx.simulate_click(general.center(), Modifiers::default());
        draw(cx);
        assert!(
            cx.debug_bounds("scale-interface-percent").is_some(),
            "global Appearance hosts the retained scale section"
        );

        let mut main_cx = VisualTestContext::from_window(main_handle, &cx.cx);
        let workspace = main_cx.debug_bounds("shell-workspace").unwrap();
        for (selector, expected) in [
            ("segment-geist", ThemeId::GEIST_LIGHT),
            ("segment-dark", ThemeId::GEIST_DARK),
            ("segment-aqua", ThemeId::AQUA_DARK),
            ("segment-light", ThemeId::AQUA_LIGHT),
        ] {
            let segment = cx
                .debug_bounds(selector)
                .expect("appearance choice mounted");
            cx.simulate_click(segment.center(), Modifiers::default());
            let focus = cx.update(|window, cx| window.focused(cx));
            draw(cx);
            draw(&mut main_cx);
            cx.update(|window, cx| {
                assert_eq!(cx.theme().id, expected);
                assert_eq!(
                    crate::lotus_window::preferences_of(&main, cx)
                        .read(cx)
                        .theme_id(),
                    expected
                );
                assert_eq!(theme::palette(cx), theme::from_theme(cx.theme()));
                assert_eq!(
                    window.focused(cx),
                    focus,
                    "switch preserves the choice responder"
                );
            });
            let bounds = main_cx.debug_bounds("shell-workspace").unwrap();
            let toolbar = main_cx.debug_bounds("silvestris-toolbar-band").unwrap();
            let status = main_cx.debug_bounds("lotus-status").unwrap();
            assert_eq!(
                (bounds.left(), bounds.size.width),
                (workspace.left(), workspace.size.width)
            );
            assert_eq!(bounds.top(), toolbar.bottom());
            assert_eq!(bounds.bottom(), status.top());
            let style = if expected.family == ThemeFamily::Geist {
                "segment-geist"
            } else {
                "segment-aqua"
            };
            assert!(
                cx.debug_bounds(style).is_some(),
                "{expected:?} lost the appearance control"
            );
        }
    }

    #[test]
    fn steps_are_round_and_bounded() {
        assert_eq!(nice_step(0.0099), 0.01);
        assert_eq!(nice_step(0.019), 0.02);
        assert_eq!(nice_step(0.03), 0.05);
        assert_eq!(nice_step(3.0), 5.0);
        let (step, min, max, integer) = stepper(&Kind::Float {
            min: Some(0.0),
            max: Some(0.99),
        })
        .unwrap();
        assert_eq!(
            (step, min, max, integer),
            (0.01, Some(0.0), Some(0.99), false)
        );
    }

    #[test]
    fn every_target_scope_has_rows_and_hides_window_state() {
        let registry = Registry::builtin();
        assert!(
            registry.get(lotus_settings::SETTINGS_BOUNDS_KEY).is_some(),
            "bounds key registered"
        );
        for scope in [Scope::Global, Scope::Primary] {
            let shown = registry
                .descriptors()
                .iter()
                .filter(|d| d.scopes.allows(scope) && d.presentation().has_row())
                .count();
            assert!(shown > 0);
        }
        // A card never offers host or desktop settings: they are not per card.
        assert!(registry
            .for_scope(Scope::Primary)
            .all(|d| d.owner.saved_in_layers()));
    }

    #[test]
    fn saved_bounds_accept_the_fixed_overview_and_reject_invalid_geometry() {
        assert!(bounds_from(&serde_json::json!([10.0, 20.0, 900.0, 640.0])).is_some());
        // The Silvestris Settings window accepts the compact overview size.
        assert!(bounds_from(&serde_json::json!([10.0, 20.0, 668.0, 368.0])).is_some());
        assert!(bounds_from(&serde_json::json!([10.0, 20.0, 100.0, 0.0])).is_none());
        assert!(bounds_from(&serde_json::json!([1e100, 20.0, 900.0, 640.0])).is_none());
        assert!(bounds_from(&serde_json::json!(null)).is_none());
    }

    /// A report for the target the window left must never replace the new
    /// target's report, even when it arrives last.
    #[test]
    fn a_late_report_for_the_previous_target_is_dropped() {
        use gpui::TestAppContext;

        let mut app = TestAppContext::single();
        app.update(|cx| {
            silvestris::test_support::initialize(silvestris::ThemePreference::default(), cx)
        });
        let (_main, _) = app.add_window_view(test_preview);
        let (settings, cx) =
            app.add_window_view(|window, cx| test_settings(None, true, Target::Global, window, cx));
        cx.update(|_, cx| {
            settings.update(cx, |view, cx| {
                // Switching targets advances the generation; A's response
                // still carries the old one.
                view.report_state.generation = 2;
                view.apply_report(
                    1,
                    Ok(serde_json::json!({"target": "a"})),
                    Ok(vec!["a".into()]),
                    Vec::new(),
                    None,
                    cx,
                );
                assert!(
                    view.report_state.report.is_none(),
                    "a delayed response for A was painted into B"
                );
                view.apply_report(
                    2,
                    Ok(serde_json::json!({"target": "b"})),
                    Ok(vec!["b".into()]),
                    Vec::new(),
                    None,
                    cx,
                );
                assert_eq!(view.report_state.report.as_ref().unwrap()["target"], "b");
            });
        });
    }
}
