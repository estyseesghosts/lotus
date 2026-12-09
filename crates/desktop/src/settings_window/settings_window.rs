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

use gpui::prelude::FluentBuilder;
use gpui::{
    div, AnyElement, App, AppContext, Context, Entity, FocusHandle, InteractiveElement,
    IntoElement, Keystroke, ParentElement, Render, SharedString, Styled, Window, WindowHandle,
};
use lotus_session::supervisor::{SettingChange, SettingStatus, Supervisor};
use lotus_session::telemetry::Actor;
use lotus_settings::{Descriptor, Group, Kind, Owner, Registry, Scope};
use serde_json::Value;
use silvestris::controls::Segment;
use silvestris::preferences::{
    self as prefs, Form, FormRow, FormRowLayout, PreferenceCategory, PreferencesHost,
    PreferencesSizing, TabView,
};
use silvestris::ActiveTheme;

use crate::desktop_preferences::DesktopPreferences;
use crate::theme;

use super::appearance::ControlSideBridge;
use super::assets::AssetsState;
use super::report::ReportState;
use super::shared::{
    closing, group_from, group_id, subgroup_label, subgroups, RootInputs, RootStatus, Target,
    LABEL_WIDTH, OVERVIEW_TITLE,
};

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
            view.root_status.mcp_status = status.mcp_status;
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
        build_settings_window(window, cx, &preferences, host, control, inputs, target)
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
    pub(super) preferences: Entity<DesktopPreferences>,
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
    pub(super) preferences_host: Entity<PreferencesHost>,
    pub(super) controllers: super::controllers::Panel,
    pub(super) binding_editor: super::bindings::Editor,
    /// One retained entity: rebuilding it per render would lose field focus
    /// and drag state. It reads the runtime scale every frame.
    pub(super) scale_section: Entity<silvestris::preferences::ScaleSection>,
    /// Bridge from `WindowControlsSetting`'s callback, which has no `App`, to
    /// the preferences entity. The callback never touches storage itself.
    pub(super) control_side: ControlSideBridge,
}

impl SettingsWindow {
    pub(super) fn new(
        preferences: Entity<DesktopPreferences>,
        host: Option<Arc<Supervisor>>,
        control: bool,
        inputs: RootInputs,
        target: Target,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let wake: std::rc::Rc<dyn Fn(&mut App)> = {
            let this = cx.entity().downgrade();
            std::rc::Rc::new(move |cx: &mut App| {
                this.update(cx, |_, cx| cx.notify()).ok();
            })
        };
        let scale_section = super::appearance::scale_section(window, cx);
        let host_owner = cx.entity().downgrade();
        let assets_panel = super::assets::initial_panel(&preferences, cx);
        let mut view = Self {
            preferences,
            root_status: inputs.status,
            host,
            control,
            target,
            group: Group::General,
            report_state: ReportState::default(),
            assets: AssetsState::new(assets_panel),
            error: None,
            focus: cx.focus_handle(),
            prefs: super::shared::PreferencesState::default(),
            preferences_host: cx.new(|_| make_preferences_host(host_owner, Vec::new(), 0.0)),
            controllers: super::controllers::Panel::default(),
            binding_editor: super::bindings::Editor::default(),
            scale_section,
            control_side: ControlSideBridge::new(),
        };
        view.prefs.set_wake(wake.clone());
        view.controllers.set_wake(wake.clone());
        view.binding_editor.set_wake(wake.clone());
        view.assets.set_wake(wake);
        view.controllers.routing = inputs.routing;
        view.spawn_host_watcher(window, cx);
        view.refresh_controllers(cx);
        view.init_binding_editor(window, cx);
        let this = cx.entity().downgrade();
        let categories = crate::settings_window::catalog::categories();
        let chrome_height = cx.theme().metrics.titlebar_height;
        view.preferences_host = cx.new(|_| make_preferences_host(this, categories, chrome_height));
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
    pub(super) fn set_target(&mut self, target: Target, cx: &mut Context<'_, Self>) {
        if self.target != target {
            self.target = target;
            self.prefs.fields.clear();
            self.prefs.field_errors.clear();
            self.prefs.reset_card = None;
            self.binding_editor.clear_scope();
            if self.binding_editor.cancel_capture() {
                cx.notify();
            }
            let owner = cx.entity().downgrade();
            let categories = crate::settings_window::catalog::categories();
            let chrome_height = cx.theme().metrics.titlebar_height;
            let group = self.group;
            self.preferences_host =
                cx.new(|_| make_preferences_host(owner, categories, chrome_height));
            self.preferences_host.update(cx, |host, cx| {
                host.controller_mut()
                    .set_current(Some(group_id(group).into()));
                cx.notify();
            });
            self.report_state.clear();
            self.error = None;
        }
        self.refresh(cx);
    }

    /// Reload the target's report and the card list.
    pub(super) fn refresh(&mut self, cx: &mut Context<'_, Self>) {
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
                apply_report(view, generation, report, cards, presets, layout, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Save (`Some`) or remove (`None`) one value at the current target.
    pub(super) fn write(
        &mut self,
        descriptor: &Descriptor,
        value: Option<Value>,
        cx: &mut Context<'_, Self>,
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

    pub(super) fn reset_card(&mut self, target: Target, cx: &mut Context<'_, Self>) {
        if self.target != target
            || !matches!(target, Target::Card(_))
            || !self.report_state.saved_editable(&self.target, self.control)
        {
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
        cx: &mut Context<'_, Self>,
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

    pub(super) fn value(&self, descriptor: &Descriptor, cx: &App) -> (Value, String) {
        super::shared::value(
            descriptor,
            &self.preferences,
            self.host.as_deref(),
            &self.report_state,
            cx,
        )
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
                } else if self.report_state.saved_read_only(&self.target) {
                    Err("The saved settings file is read-only until it can be repaired.")
                } else if source == "managed" {
                    Err("Managed by the host configuration profile.")
                } else if self.report_state.unavailable_on_mounted_worker(descriptor) {
                    Err("Unavailable on the mounted worker backend.")
                } else {
                    Ok(())
                }
            }
        }
    }

    pub(super) fn pending_note(&self, key: &str) -> Option<String> {
        self.report_state.pending_note(self.host.as_deref(), key)
    }
}

impl SettingsWindow {
    pub(super) fn show_group(
        &mut self,
        group: Group,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let host = self.preferences_host.clone();
        host.update(cx, |host, cx| {
            host.select(Some(group_id(group).into()), window, cx);
        });
        self.after_navigation(cx);
    }

    fn after_navigation(&mut self, cx: &mut Context<'_, Self>) {
        if self.binding_editor.cancel_capture() {
            cx.notify();
        }
        self.prefs.pane_scroll = gpui::ScrollHandle::new();
        self.prefs.reveal = None;
        if let Some(search) = &self.prefs.search {
            search.update(cx, |field, cx| field.set_text("", cx));
        }
        self.sync_selected_group(cx);
        cx.notify();
    }

    pub(super) fn sync_selected_group(&mut self, cx: &mut Context<'_, Self>) {
        let host = self.preferences_host.clone();
        let current = host.read(cx).current().cloned();
        if let Some(group) = current.as_deref().and_then(group_from) {
            self.group = group;
            if group == Group::Controls {
                self.refresh_controllers(cx);
            }
        }
    }

    pub(super) fn refresh_controllers(&mut self, cx: &mut Context<'_, Self>) {
        if self.controllers.refresh(self.host.as_deref()) {
            cx.notify();
        }
    }

    /// Install the key interceptor and the live-preview poll.
    pub(super) fn init_binding_editor(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        let handle = window.window_handle();
        let this = cx.entity().downgrade();
        let on_key: super::bindings::KeyHandler = std::rc::Rc::new(move |keystroke, cx| {
            this.update(cx, |view, cx| view.capture_key(keystroke, cx))
                .ok();
        });
        super::bindings::intercept_keys(&mut self.binding_editor, handle, on_key, cx);

        if self.controllers.routing.is_some() {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(33))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        let visible = view
                            .preferences_host
                            .read_with(cx, |host, _| host.current().cloned())
                            .and_then(|id| group_from(&id))
                            == Some(Group::Controls)
                            && view.prefs.tabs.get(&Group::Controls) == Some(&"Bindings");
                        if visible {
                            let target = view.target.clone();
                            let sessions = view.controllers.sessions.clone();
                            let routing = view.controllers.routing.clone();
                            if view.binding_editor.refresh_preview(
                                &target,
                                &sessions,
                                routing.as_deref(),
                            ) {
                                cx.notify();
                            }
                        }
                    })
                    .is_err()
                {
                    break;
                }
            })
            .detach();
        }
    }

    fn capture_key(&mut self, keystroke: &Keystroke, cx: &mut Context<'_, Self>) {
        use super::bindings::Capture;
        match self.binding_editor.capture_key(keystroke) {
            Capture::Held => cx.stop_propagation(),
            Capture::Ignored => {}
            Capture::Hinted | Capture::Cancelled => {
                cx.stop_propagation();
                cx.notify();
            }
            Capture::Bound {
                descriptor,
                binding,
            } => {
                cx.stop_propagation();
                self.add_binding(descriptor, binding, cx);
            }
        }
    }

    fn add_binding(
        &mut self,
        descriptor: &'static Descriptor,
        binding: lotus_input::layout::Binding,
        cx: &mut Context<'_, Self>,
    ) {
        let mut bindings = self.binding_editor.bindings(descriptor).to_vec();
        if !bindings.contains(&binding) {
            bindings.push(binding);
            self.write(descriptor, Some(serde_json::json!(bindings)), cx);
        }
    }

    /// Apply what the binding editor queued during the last frame.
    fn apply_binding_intents(&mut self, cx: &mut Context<'_, Self>) {
        use super::bindings::EditorIntent;
        for intent in self.binding_editor.drain() {
            match intent {
                EditorIntent::StartCapture(descriptor) => {
                    self.binding_editor.start_capture(descriptor);
                    cx.notify();
                }
                EditorIntent::CancelCapture => {
                    if self.binding_editor.cancel_capture() {
                        cx.notify();
                    }
                }
                EditorIntent::AddBinding {
                    descriptor,
                    binding,
                } => self.add_binding(descriptor, binding, cx),
                EditorIntent::RemoveBinding {
                    descriptor,
                    binding,
                } => {
                    let mut entries = self.binding_editor.bindings(descriptor).to_vec();
                    if let Some(index) = entries.iter().position(|entry| *entry == binding) {
                        entries.remove(index);
                        self.write(descriptor, Some(serde_json::json!(entries)), cx);
                    }
                }
                EditorIntent::SelectPreviewSession(session) => {
                    self.binding_editor.set_preview_session(session);
                    let target = self.target.clone();
                    let sessions = self.controllers.sessions.clone();
                    let routing = self.controllers.routing.clone();
                    if self
                        .binding_editor
                        .refresh_preview(&target, &sessions, routing.as_deref())
                    {
                        cx.notify();
                    }
                    cx.notify();
                }
                EditorIntent::Reveal(descriptor) => {
                    if self.binding_editor.cancel_capture() {
                        cx.notify();
                    }
                    self.prefs.reveal = Some(descriptor);
                    cx.notify();
                }
            }
        }
    }

    /// Apply what the preference editors queued during the last frame.
    fn apply_preference_intents(&mut self, cx: &mut Context<'_, Self>) {
        use super::editors::PreferenceIntent;
        for intent in self.prefs.drain() {
            match intent {
                PreferenceIntent::Changed(key) => {
                    if !self.prefs.fields.contains_key(&key) {
                        continue;
                    }
                    self.prefs.dirty.insert(key.clone());
                    if self.prefs.field_errors.remove(&key).is_some() {
                        cx.notify();
                    }
                }
                PreferenceIntent::Submitted { key, text, field } => {
                    if self.prefs.fields.get(&key) != Some(&field) {
                        continue;
                    }
                    self.prefs.dirty.remove(&key);
                    let Some(descriptor) = Registry::builtin().get(&key) else {
                        continue;
                    };
                    let (current, source) = self.value(descriptor, cx);
                    if self.editable(descriptor, &source).is_err() {
                        continue;
                    }
                    match super::shared::parse_field(descriptor, &text) {
                        Ok(next) if next != current => self.write(descriptor, Some(next), cx),
                        Ok(_) => {}
                        Err(error) => {
                            self.prefs.field_errors.insert(key, error);
                            cx.notify();
                        }
                    }
                }
                PreferenceIntent::Write { descriptor, value } => {
                    self.write(descriptor, value, cx);
                }
                PreferenceIntent::Override(descriptor) => {
                    let (value, source) = self.value(descriptor, cx);
                    if matches!(self.target, Target::Card(_)) && source != self.target.layer() {
                        let value = if matches!(descriptor.kind, Kind::Bindings { .. }) {
                            serde_json::json!(self.binding_editor.bindings(descriptor))
                        } else {
                            value
                        };
                        self.write(descriptor, Some(value), cx);
                    }
                }
                PreferenceIntent::ConfirmResetCard(target) => {
                    if self.target == target {
                        self.prefs.reset_card = Some(target);
                        cx.notify();
                    }
                }
                PreferenceIntent::CancelResetCard => {
                    self.prefs.reset_card = None;
                    cx.notify();
                }
                PreferenceIntent::ResetCard => {
                    if let Some(target) = self.prefs.reset_card.take() {
                        self.reset_card(target, cx);
                    }
                    cx.notify();
                }
            }
        }
    }

    /// One registry row, with the window facts its control and note need.
    pub(super) fn form_row(
        &mut self,
        descriptor: &'static Descriptor,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> FormRow {
        let (value, source) = self.value(descriptor, cx);
        let editable = self.editable(descriptor, &source);
        let binding = matches!(descriptor.kind, Kind::Bindings { .. });
        let ready = !binding
            || (self.binding_editor.layout.is_some()
                && !self.binding_editor.pending.contains(&self.target));
        let overridden = match descriptor.owner {
            Owner::Desktop => value != descriptor.default,
            _ => source == self.target.layer(),
        };
        let card_value = matches!(self.target, Target::Card(_))
            && descriptor.owner.saved_in_layers()
            && source != "managed";
        let enabled = ready && editable.is_ok() && (!card_value || overridden);
        let state = super::editors::RowState {
            value,
            editable,
            binding,
            ready,
            overridden,
            card_value,
            enabled,
        };
        let facts = super::editors::RowFacts {
            target: &self.target,
            host_present: self.host.is_some(),
            control: self.control,
            report_present: self.report_state.report.is_some(),
            pending: self.pending_note(&descriptor.key),
        };
        let presets = self.report_state.presets.clone();
        let row = self.prefs.form_row(
            &super::editors::RowInput {
                descriptor,
                state,
                presets: &presets,
                bindings: &self.binding_editor,
                facts,
            },
            window,
            cx,
        );
        // A row can be mounted outside the window's render (tests, panels);
        // apply what its controls queued as soon as the row is rebuilt.
        self.apply_preference_intents(cx);
        row
    }

    /// Publish every field whose text changed but whose submit or blur never
    /// ran. Quit calls this before the preferences queues flush.
    fn commit_pending(&mut self, cx: &mut Context<'_, Self>) {
        let dirty: Vec<String> = self.prefs.dirty.drain().collect();
        for key in dirty {
            let Some(descriptor) = Registry::builtin().get(&key) else {
                continue;
            };
            let Some(field) = self.prefs.fields.get(&key).cloned() else {
                continue;
            };
            let (current, source) = self.value(descriptor, cx);
            if self.editable(descriptor, &source).is_err() {
                continue;
            }
            match super::shared::parse_field(descriptor, field.read(cx).text()) {
                Ok(next) if next != current => self.write(descriptor, Some(next), cx),
                Ok(_) => {}
                Err(error) => {
                    self.prefs.field_errors.insert(key, error);
                }
            }
        }
        cx.notify();
    }

    /// Apply what the asset section queued during the last frame.
    fn apply_asset_intents(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        use super::assets::AssetIntent;
        for intent in self.assets.drain() {
            match intent {
                AssetIntent::Refresh => {
                    if let Some(host) = &self.host {
                        host.asset_service().refresh_assets();
                    }
                    cx.notify();
                }
                AssetIntent::AddFile => self.assets.add(self.host.clone(), false, window, cx),
                AssetIntent::AddFolder => self.assets.add(self.host.clone(), true, window, cx),
                AssetIntent::Remove(target) => self.assets.remove(self.host.clone(), target, cx),
                AssetIntent::Error(error) => {
                    self.prefs.asset_error = error;
                    cx.notify();
                }
            }
        }
    }

    fn apply_controller_intents(&mut self, cx: &mut Context<'_, Self>) {
        for intent in self.controllers.drain() {
            match intent {
                super::controllers::PanelIntent::Refresh => self.refresh_controllers(cx),
                super::controllers::PanelIntent::Assign { device, session } => {
                    if self
                        .controllers
                        .assign(self.control, device, session.as_deref())
                    {
                        self.refresh_controllers(cx);
                        cx.notify();
                    }
                }
            }
        }
    }

    pub(super) fn find_setting(
        &mut self,
        setting: &'static Descriptor,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.show_group(setting.group, window, cx);
        self.prefs.tabs.insert(setting.group, setting.subgroup);
        self.prefs.reveal = Some(setting);
    }
}

/// Register `settings.close` (Escape, keymap-spec R8) in the application
/// registry, once. The handler runs inside this window's dispatch, so it
/// must work through its `&mut Window` parameter: a nested
/// `WindowHandle::update` on the same window fails because gpui has the
/// window taken out while dispatching.
pub(crate) fn register_close_command(
    registry: &Entity<silvestris::command::CommandRegistry>,
    cx: &mut App,
) {
    let id = silvestris::core::command::CommandId::new("settings.close");
    if registry.read(cx).descriptors().get(&id).is_some() {
        return;
    }
    registry.update(cx, |registry, cx| {
        registry
            .register(
                silvestris::core::command::CommandDescriptor::action(
                    "settings.close",
                    "Close Settings",
                )
                .shortcut("escape"),
                |_, window, cx| {
                    if let Some(Some(view)) = window.root::<SettingsWindow>() {
                        let preferences = view.read(cx).preferences.clone();
                        closing(&preferences, window, cx);
                        view.update(cx, |_, cx| cx.emit(SettingsEvent::Closed));
                        window.remove_window();
                    }
                },
                cx,
            )
            .expect("unique settings.close command");
    });
}

/// Build the Settings window entity and its close hook.
pub(super) fn build_settings_window(
    window: &mut Window,
    cx: &mut App,
    preferences: &Entity<DesktopPreferences>,
    host: Option<Arc<Supervisor>>,
    control: bool,
    inputs: RootInputs,
    target: Target,
) -> Entity<SettingsWindow> {
    cx.new(|cx| {
        let view = SettingsWindow::new(
            preferences.clone(),
            host,
            control,
            inputs,
            target,
            window,
            cx,
        );
        let remember = preferences.clone();
        let this = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            closing(&remember, window, cx);
            drop(this.update(cx, |_, cx| cx.emit(SettingsEvent::Closed)));
            true
        });
        view
    })
}

/// Push the root's current status snapshots into the open Settings window.
pub(crate) fn update_open_status(status: RootStatus, cx: &mut App) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        drop(handle.update(cx, |view, _, cx| {
            view.root_status.mcp_status = status.mcp_status;
            if view.root_status.presence_status != status.presence_status {
                view.root_status.presence_status = status.presence_status;
                cx.notify();
            }
        }));
    }
}

/// Close the Settings window; the main window calls this when it closes.
pub(crate) fn close(cx: &mut App) {
    if let Some(Opened(handle)) = cx.try_global::<Opened>() {
        let handle = *handle;
        drop(handle.update(cx, |view, window, cx| {
            closing(&view.preferences, window, cx);
            cx.emit(SettingsEvent::Closed);
            window.remove_window();
        }));
    }
}

/// Build the single host that owns outer Settings navigation, measurement and
/// scroll state. The pane callback delegates to Lotus's one content builder.
pub(super) fn make_preferences_host(
    owner: gpui::WeakEntity<SettingsWindow>,
    categories: Vec<PreferenceCategory>,
    chrome_height: f32,
) -> PreferencesHost {
    PreferencesHost::new(
        OVERVIEW_TITLE,
        categories,
        PreferencesSizing::new(prefs::WINDOW_WIDTH, chrome_height),
        move |id, window, cx| {
            owner
                .update(cx, |view, cx| view.pane_content(id, window, cx))
                .unwrap_or_else(|_| div().into_any_element())
        },
    )
}

impl SettingsWindow {
    /// Reload on any settings change in this process (the window's own edits,
    /// MCP, presets: `Supervisor::settings_revision`, checked at the router's
    /// 250 ms) and on activation, which picks up edits another process saved
    /// meanwhile.
    pub(super) fn spawn_host_watcher(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if let Some(host) = self.host.clone() {
            cx.spawn(async move |this, cx| {
                let mut seen = host.settings_service().settings_revision();
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(250))
                        .await;
                    let now = host.settings_service().settings_revision();
                    let changed = now != seen;
                    seen = now;
                    let assets = host.asset_service().assets();
                    if this
                        .update(cx, |view, cx| {
                            if changed {
                                view.refresh(cx);
                            }
                            if view.assets.observe(assets) {
                                cx.notify();
                            }
                            view.refresh_controllers(cx);
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .detach();
        }
        cx.observe_window_activation(window, |view, window, cx| {
            if window.is_window_active() {
                view.refresh(cx);
            } else {
                if view.binding_editor.cancel_capture() {
                    cx.notify();
                }
                view.binding_editor.window_deactivated();
            }
        })
        .detach();
    }

    pub(super) fn render_preferences(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let search = self.prefs.search_field(window, cx);
        let query = search.read(cx).text().trim().to_lowercase();
        let host = self.preferences_host.clone();
        host.update(cx, |host, cx| {
            host.retain(window, cx);
        });
        self.sync_selected_group(cx);
        let title = host.read(cx).title();
        window.set_window_title(&title);
        // Search and scope are Lotus application behaviour. They are a plain
        // header inside the content area, not a second navigation toolbar.
        let header = div()
            .flex()
            .items_center()
            .gap(crate::ui_scale::ui_px(12.0, cx))
            .px(crate::ui_scale::ui_px(12.0, cx))
            .py(crate::ui_scale::ui_px(6.0, cx))
            .child({
                let this = cx.entity().downgrade();
                let on_choose = move |target, cx: &mut App| {
                    this.update(cx, |view, cx| view.set_target(target, cx)).ok();
                };
                crate::settings_window::scope::scope_popup(
                    &self.target,
                    &self.report_state.cards,
                    &self.controllers,
                    cx,
                    on_choose,
                )
            })
            .child(
                div()
                    .w(crate::ui_scale::ui_px(166.0, cx))
                    .child(search.clone()),
            );
        let content = if query.is_empty() {
            host.clone().into_any_element()
        } else {
            let rows: Vec<&'static Descriptor> = crate::settings_window::catalog::groups()
                .flat_map(|group| self.rows(group))
                .collect();
            let this = cx.entity().downgrade();
            let on_find = move |setting, window: &mut Window, cx: &mut App| {
                this.update(cx, |view, cx| view.find_setting(setting, window, cx))
                    .ok();
            };
            crate::settings_window::catalog::render_search(&rows, &query, on_find, cx)
        };
        let root = div()
            .id("settings-root")
            .debug_selector(|| "settings-root".into())
            .track_focus(&self.focus)
            .key_context(crate::keymap::SETTINGS)
            .size_full()
            .flex()
            .flex_col()
            .when(matches!(self.target, Target::Card(_)), |root| {
                let saved = self.report_state.saved_editable(&self.target, self.control);
                let target = self.target.clone();
                root.child(
                    div()
                        .px(crate::ui_scale::ui_px(16.0, cx))
                        .py(crate::ui_scale::ui_px(8.0, cx))
                        .child(self.prefs.card_reset_control(&target, saved, cx)),
                )
            })
            .child(header)
            .child(content);
        let this = cx.entity().downgrade();
        let on_key_up = move |key: &str, cx: &mut App| {
            this.update(cx, |view, _| view.binding_editor.release_captured(key))
                .unwrap_or(false)
        };
        silvestris::chrome::WindowFrame::new(title)
            .role(silvestris::window_role::WindowRole::Preferences)
            .child(super::bindings::release_captured_on_key_up(root, on_key_up))
            .into_any_element()
    }

    /// Lotus's one pane-content builder, called by `PreferencesHost` with the
    /// selected pane id. Unknown ids get a safe pane rather than a panic.
    fn pane_content(
        &mut self,
        id: &SharedString,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let Some(group) = group_from(id) else {
            return div().child("Unknown settings pane").into_any_element();
        };
        self.group = group;
        self.render_pane(group, window, cx)
    }

    fn render_pane(
        &mut self,
        group: Group,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let all_rows = self.rows(group);
        let pane_subgroups = subgroups(&all_rows);
        let rows = self.prefs.pane_rows(group, all_rows);
        let body = self.pane_body(group, &rows, window, cx);
        let mut tab_view = TabView::new(SharedString::from(format!("pane-{}", group_id(group))))
            // The preferences host measures the pane to fit the window. An
            // intrinsic tab view reports its natural height instead of the
            // fill height, and sizes its box to the pane width.
            .size_mode(silvestris::controls::TabSizeMode::Intrinsic)
            .scroll_handle(self.prefs.pane_scroll.clone());
        if rows.tabbed {
            let this = cx.entity().downgrade();
            let tabs = pane_subgroups
                .iter()
                .map(|s| Segment::new(*s, subgroup_label(s)))
                .collect();
            tab_view = tab_view.tabs(tabs, rows.tab).on_select(move |id, _, cx| {
                let id = id.clone();
                this.update(cx, |view, cx| {
                    if let Some(s) = subgroups(&view.rows(group))
                        .into_iter()
                        .find(|s| *s == id.as_ref())
                    {
                        if view.binding_editor.cancel_capture() {
                            cx.notify();
                        }
                        view.prefs.tabs.insert(group, s);
                        view.prefs.pane_scroll = gpui::ScrollHandle::new();
                        cx.notify();
                    }
                })
                .ok();
            });
        }
        tab_view.child(body).into_any_element()
    }

    /// Group-specific sections followed by the form rows, one form per subgroup.
    fn pane_body(
        &mut self,
        group: Group,
        rows: &super::editors::PaneRows,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let notes = super::editors::status_notes(
            group,
            &super::editors::StatusFacts {
                target: &self.target,
                error: self.error.as_deref(),
                report_error: self.report_state.report_error.as_deref(),
                host_present: self.host.is_some(),
                report_present: self.report_state.report.is_some(),
                control: self.control,
                preferences_writable: self.preferences.read(cx).writable(),
                mcp_status: self.root_status.mcp_status.as_str(),
                presence_status: &self.root_status.presence_status,
                discord_presence: self.preferences.read(cx).values().discord_presence,
                saved_read_only: self.report_state.saved_read_only(&self.target),
            },
            cx,
        );
        let mut body = div()
            .flex()
            .flex_col()
            .gap(crate::ui_scale::ui_px(12.0, cx))
            .children(notes);
        if group == Group::General && self.target == Target::Global {
            body = body.child(
                Form::new(LABEL_WIDTH)
                    .rows(self.control_side.appearance_rows(&self.preferences, cx)),
            );
            // Interface and text scale is application-wide; a card or live
            // secondary scope must never change it.
            body = body.child(
                Form::new(LABEL_WIDTH).separators(true).row(
                    FormRow::new("Interface and Text Size", self.scale_section.clone())
                        .layout(FormRowLayout::Stacked),
                ),
            );
        }
        if group == Group::SessionsStorage {
            if let Some(section) = self.assets.section(
                &self.target,
                self.host.as_deref(),
                self.prefs.asset_error.as_deref(),
                cx,
            ) {
                body = body.child(section);
            }
        }
        if group == Group::Controls {
            if rows.tab == "Bindings" {
                body = body.child(self.binding_editor.render_preview(
                    &self.target,
                    &self.controllers.sessions,
                    cx,
                ));
            } else {
                body = body.child(self.controllers.render(self.control, cx));
            }
        }
        let mut current: Option<&'static str> = None;
        let mut form_rows = Vec::new();
        for &descriptor in &rows.rows {
            if rows.grouped && current != Some(descriptor.subgroup) {
                if !form_rows.is_empty() {
                    body = body.child(Form::new(LABEL_WIDTH).rows(std::mem::take(&mut form_rows)));
                }
                current = Some(descriptor.subgroup);
                body = body.child(
                    div()
                        .pt(crate::ui_scale::ui_px(4.0, cx))
                        .font_weight(theme::palette(cx).heading_weight)
                        .text_size(crate::ui_scale::font_px(cx.theme().type_.size_small, cx))
                        .child(subgroup_label(descriptor.subgroup)),
                );
            }
            form_rows.push(self.form_row(descriptor, window, cx));
        }
        if !form_rows.is_empty() {
            body = body.child(Form::new(LABEL_WIDTH).rows(form_rows));
        }
        body.into_any_element()
    }
}

impl Render for SettingsWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.control_side.drain(&self.preferences, cx);
        self.apply_controller_intents(cx);
        self.apply_binding_intents(cx);
        self.apply_asset_intents(window, cx);
        self.apply_preference_intents(cx);
        self.render_preferences(window, cx)
    }
}

/// A Lotus host setting's current value from the running host, if it reports one.
fn apply_report(
    view: &mut SettingsWindow,
    generation: u64,
    report: Result<Value, std::io::Error>,
    cards: Result<Vec<String>, std::io::Error>,
    presets: Vec<String>,
    layout: Option<lotus_input::layout::Resolved>,
    cx: &mut Context<'_, SettingsWindow>,
) {
    if view.report_state.apply(generation, report, cards, presets) {
        view.binding_editor.layout = layout;
        cx.notify();
    }
}

#[cfg(test)]
#[expect(
    clippy::too_many_lines,
    reason = "test scenarios stay under S03's 120-line test limit"
)]
mod tests {
    use super::*;
    use crate::lotus_window::test_preview;
    use crate::settings_window::appearance::persist_scale;
    use crate::settings_window::editors::stepper;
    use crate::settings_window::row_support::nice_step;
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
            settings: Entity<SettingsWindow>,
            descriptor: &'static Descriptor,
        }
        impl Render for Row {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let row = self.settings.update(cx, |settings, cx| {
                    crate::settings_window::editors::form_row(settings, self.descriptor, window, cx)
                });
                Form::new(200.0).row(row)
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
                keystroke: Keystroke::parse("space").unwrap(),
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
                keystroke: Keystroke::parse("space").unwrap(),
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
        let stepper = stepper(&Kind::Float {
            min: Some(0.0),
            max: Some(0.99),
        })
        .unwrap();
        assert_eq!(stepper.step, 0.01);
        assert_eq!(stepper.min, Some(0.0));
        assert_eq!(stepper.max, Some(0.99));
        assert!(!stepper.integer);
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
                apply_report(
                    view,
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
                apply_report(
                    view,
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
