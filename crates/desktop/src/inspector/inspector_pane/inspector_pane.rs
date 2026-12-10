//! The inspector pane: the heading, the view rail body and the retained
//! reply state shared by every panel.
//!
//! The pane owns the per-target panel states, the retained snapshot, the
//! debug request/history, the result surface image and the ten panel
//! entities. Panels talk to it through `InspectorIntent`; it answers what
//! it can itself (page offsets, CPU query, draw selection) and forwards
//! the rest to the window. `Reveal` asks the window to open the pane.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use gpui::{AppContext, Context, Entity, EventEmitter, IntoElement, Render, Subscription, Window};
use lotus_protocol::debug::DebugCommand;

use crate::desktop_controller::{ControllerHandle, DebugRequest, DebugStatus};
use crate::desktop_preferences::DesktopPreferences;
use crate::inspection::{
    self, CpuQuery, InspectionSelection, InspectionSnapshot, InspectorState, Panel, PanelState,
    SessionTarget,
};
use crate::inspector::builds_panel::BuildsPanel;
use crate::inspector::cpu_panel::CpuPanel;
use crate::inspector::event_timeline::EventTimelinePanel;
use crate::inspector::gdb_panel::GdbPanel;
use crate::inspector::gpu_capture::GpuPanel;
use crate::inspector::inspector_intent::InspectorIntent;
use crate::inspector::memory_panel::MemoryPanel;
use crate::inspector::panel_input::{ControlState, PanelInput};
use crate::inspector::snapshots_panel::SnapshotsPanel;

/// What the pane asks of the window after choosing a view.
pub(crate) enum InspectorPaneIntent {
    /// Open the inspector pane showing this view (shell work, H4).
    Reveal(Panel),
}

/// Everything the window pushes into the pane each update.
pub(crate) struct InspectorInput {
    pub(crate) target: Option<SessionTarget>,
    /// The shell's effective inspector session id, if any.
    pub(crate) effective: Option<String>,
    pub(crate) inspected: String,
    pub(crate) sessions: Arc<[lotus_session::supervisor::SessionSummary]>,
    pub(crate) control: bool,
    pub(crate) registers: Option<crate::desktop_controller::RegisterSnapshot>,
    pub(crate) history: Arc<VecDeque<DebugRequest>>,
    pub(crate) background: Option<InspectionSnapshot>,
    pub(crate) assets: Arc<[String]>,
    pub(crate) gdb_status: BTreeMap<SessionTarget, lotus_gdb::Status>,
    pub(crate) gdb_feedback: BTreeMap<SessionTarget, crate::desktop_controller::GdbFeedback>,
    pub(crate) controller: Option<ControllerHandle>,
}

impl InspectorInput {
    fn empty() -> Self {
        Self {
            target: None,
            effective: None,
            inspected: String::new(),
            sessions: Arc::default(),
            control: false,
            registers: None,
            history: Arc::default(),
            background: None,
            assets: Arc::default(),
            gdb_status: BTreeMap::new(),
            gdb_feedback: BTreeMap::new(),
            controller: None,
        }
    }
}

/// One button in a panel's command row. `disruptive` marks a command that
/// replaces or rewinds guest state.
pub(super) struct PanelCommand {
    pub(super) label: &'static str,
    pub(super) command: DebugCommand,
    pub(super) disruptive: bool,
}

impl From<(&'static str, DebugCommand, bool)> for PanelCommand {
    fn from((label, command, disruptive): (&'static str, DebugCommand, bool)) -> Self {
        Self {
            label,
            command,
            disruptive,
        }
    }
}

/// Commands that belong to the selected view. `true` marks a command that
/// replaces or rewinds guest state.
pub(super) fn panel_commands(panel: Panel) -> Vec<PanelCommand> {
    // `draws` snapshots registers and shader state of the next 8 draws without resource
    // copies; `full` copies every draw's resources (lotus#24).
    let commands = match panel {
        Panel::Gpu => vec![
            ("Record CiTrace", DebugCommand::CitraceStart, false),
            ("Finish trace", DebugCommand::CitraceStop, false),
            ("Replay trace", DebugCommand::CitraceReplay, true),
        ],
        Panel::Audio => vec![
            (
                "Focus audio",
                DebugCommand::AudioFocus { enabled: true },
                false,
            ),
            ("Mute", DebugCommand::AudioFocus { enabled: false }, false),
            (
                "Record WAV",
                DebugCommand::AudioCapture { enabled: true },
                false,
            ),
            (
                "Finish WAV",
                DebugCommand::AudioCapture { enabled: false },
                false,
            ),
        ],
        _ => vec![],
    };
    commands.into_iter().map(PanelCommand::from).collect()
}

/// The ten panel entities and their intent subscriptions, grouped so the
/// pane itself stays a composition root.
/// Clone an intent the pane forwards unchanged to the window.
fn forwarded(intent: &InspectorIntent) -> InspectorIntent {
    match intent {
        InspectorIntent::Controller(command) => InspectorIntent::Controller(command.clone()),
        InspectorIntent::OpenTrace => InspectorIntent::OpenTrace,
        InspectorIntent::SetWatchpoint { target, address } => InspectorIntent::SetWatchpoint {
            target: target.clone(),
            address: *address,
        },
        InspectorIntent::JumpToMemory { target, address } => InspectorIntent::JumpToMemory {
            target: target.clone(),
            address: *address,
        },
        InspectorIntent::OpenUtilities(point) => InspectorIntent::OpenUtilities(*point),
        other => match other {
            InspectorIntent::Debug {
                target,
                panel,
                command,
            } => InspectorIntent::Debug {
                target: target.clone(),
                panel: *panel,
                command: command.clone(),
            },
            InspectorIntent::DebugConfirm {
                target,
                panel,
                command,
            } => InspectorIntent::DebugConfirm {
                target: target.clone(),
                panel: *panel,
                command: command.clone(),
            },
            InspectorIntent::SelectInspection(selection) => {
                InspectorIntent::SelectInspection(selection.clone())
            }
            InspectorIntent::ShowPanel(panel) => InspectorIntent::ShowPanel(*panel),
            InspectorIntent::ChangeInspectionPage {
                target,
                panel,
                offset,
                next,
            } => InspectorIntent::ChangeInspectionPage {
                target: target.clone(),
                panel: *panel,
                offset: *offset,
                next: *next,
            },
            _ => unreachable!("forwarded() covers the forwarded variants"),
        },
    }
}

pub(super) struct Panels {
    pub(super) builds: Entity<BuildsPanel>,
    pub(super) gdb: Entity<GdbPanel>,
    pub(super) snapshots: Entity<SnapshotsPanel>,
    pub(super) kernel: Entity<crate::inspector::kernel_panel::KernelPanel>,
    pub(super) timeline: Entity<EventTimelinePanel>,
    pub(super) memory: Entity<MemoryPanel>,
    pub(super) gpu: Entity<GpuPanel>,
    pub(super) breakpoints: Entity<crate::inspector::breakpoints_panel::BreakpointsPanel>,
    pub(super) cpu: Entity<CpuPanel>,
    pub(super) palette: Entity<crate::inspector::command_palette::CommandPalette>,
    pub(super) _subscriptions: Vec<Subscription>,
}

/// The inspector pane entity.
pub(crate) struct InspectorPane {
    pub(super) tab: Panel,
    pub(super) preferences: Entity<DesktopPreferences>,
    pub(super) input: InspectorInput,
    pub(super) inspector_state: InspectorState,
    pub(super) inspection: Option<InspectionSnapshot>,
    pub(super) debug_request: Option<DebugRequest>,
    pub(super) registers: Option<crate::desktop_controller::RegisterSnapshot>,
    pub(super) toggled_debug_details: BTreeSet<u64>,
    pub(super) surface_image: Option<Arc<gpui::RenderImage>>,
    pub(super) surface_target: Option<SessionTarget>,
    pub(super) width: f32,
    pub(super) docked: bool,
    pub(super) panels: Panels,
}

/// The pane's retained history for one panel, newest first.
fn history_for<'a>(
    history: &'a VecDeque<DebugRequest>,
    target: &'a SessionTarget,
    panel: Panel,
) -> impl Iterator<Item = &'a DebugRequest> + 'a {
    history
        .iter()
        .rev()
        .filter(move |request| request.panel == panel && &request.target == target)
}

impl InspectorPane {
    pub(crate) fn new(
        initial: Panel,
        preferences: Entity<DesktopPreferences>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let mut pane = Self {
            tab: initial,
            preferences,
            input: InspectorInput::empty(),
            inspector_state: InspectorState::default(),
            inspection: None,
            debug_request: None,
            registers: None,
            toggled_debug_details: BTreeSet::new(),
            surface_image: None,
            surface_target: None,
            width: 320.0,
            docked: false,
            panels: Panels {
                builds: cx.new(|_| BuildsPanel::default()),
                gdb: cx.new(|_| GdbPanel::default()),
                snapshots: cx.new(|_| SnapshotsPanel::default()),
                kernel: cx.new(|_| crate::inspector::kernel_panel::KernelPanel::default()),
                timeline: cx.new(|_| EventTimelinePanel::default()),
                memory: cx.new(|_| MemoryPanel::default()),
                gpu: cx.new(|_| GpuPanel::default()),
                breakpoints: cx
                    .new(|_| crate::inspector::breakpoints_panel::BreakpointsPanel::default()),
                cpu: cx.new(|_| CpuPanel::default()),
                palette: cx
                    .new(|cx| crate::inspector::command_palette::CommandPalette::new(window, cx)),
                _subscriptions: Vec::new(),
            },
        };
        pane.panels._subscriptions = vec![
            Self::subscribe(&pane.panels.builds, cx),
            Self::subscribe(&pane.panels.gdb, cx),
            Self::subscribe(&pane.panels.snapshots, cx),
            Self::subscribe(&pane.panels.kernel, cx),
            Self::subscribe(&pane.panels.timeline, cx),
            Self::subscribe(&pane.panels.memory, cx),
            Self::subscribe(&pane.panels.gpu, cx),
            Self::subscribe(&pane.panels.breakpoints, cx),
            Self::subscribe(&pane.panels.cpu, cx),
            Self::subscribe(&pane.panels.palette, cx),
        ];
        pane
    }

    fn subscribe<T: EventEmitter<InspectorIntent> + 'static>(
        entity: &Entity<T>,
        cx: &mut Context<'_, Self>,
    ) -> Subscription {
        cx.subscribe(entity, |pane, _, intent, cx| {
            pane.apply_panel_intent(intent, cx)
        })
    }

    /// The view currently shown.
    #[must_use]
    pub(crate) fn tab(&self) -> Panel {
        self.tab
    }

    /// Mutable access to the retained panel states (tests drive draw selection).
    #[cfg(test)]
    pub(crate) fn inspector_state_mut(&mut self) -> &mut InspectorState {
        &mut self.inspector_state
    }

    /// Validate a debug command against the presented target and prepare it:
    /// returns the controller command, or `None` when the target moved.
    pub(crate) fn prepare_debug(
        &mut self,
        target: Option<&SessionTarget>,
        panel: Panel,
        command: DebugCommand,
        sessions: &[lotus_session::supervisor::SessionSummary],
        inspection_target: Option<&SessionTarget>,
        cx: &mut Context<'_, Self>,
    ) -> Option<crate::desktop_controller::Command> {
        let target = target.filter(|target| {
            target.resolve(sessions).is_some() && inspection_target == Some(*target)
        })?;
        if let (Panel::Gpu, DebugCommand::GpuDraw { draw }) = (panel, &command) {
            self.inspector_state.panel_mut(target, panel).selected_draw = Some(*draw);
        }
        if panel == Panel::Result {
            self.choose(Panel::Result, cx);
        }
        Some(crate::desktop_controller::Command::DebugAt {
            target: target.clone(),
            panel,
            command,
        })
    }

    /// The retained debug history.
    #[cfg(test)]
    pub(crate) fn history(&self) -> &Arc<VecDeque<DebugRequest>> {
        &self.input.history
    }

    /// Whether `history` is the history this pane last saw.
    pub(crate) fn history_is(&self, history: &Arc<VecDeque<DebugRequest>>) -> bool {
        Arc::ptr_eq(&self.input.history, history)
    }

    /// The breakpoints panel entity.
    pub(crate) fn breakpoints_panel(
        &self,
    ) -> Entity<crate::inspector::breakpoints_panel::BreakpointsPanel> {
        self.panels.breakpoints.clone()
    }

    /// The memory panel entity.
    pub(crate) fn memory_panel(&self) -> Entity<MemoryPanel> {
        self.panels.memory.clone()
    }

    /// Set the layout the window measured for this frame.
    pub(crate) fn set_layout(&mut self, width: f32, docked: bool) {
        self.width = width;
        self.docked = docked;
    }

    /// Choose a view without opening the pane (commands that merely target
    /// the current panel do not persist).
    pub(crate) fn choose(&mut self, panel: Panel, cx: &mut Context<'_, Self>) {
        self.tab = panel;
        self.sync_selection(cx);
        cx.notify();
    }

    /// Choose a view from a user gesture and persist it, without asking
    /// the window to reveal (the window reveals itself in that path, so
    /// no intent is emitted into an update already in progress).
    pub(crate) fn choose_and_persist(&mut self, panel: Panel, cx: &mut Context<'_, Self>) {
        self.choose(panel, cx);
        self.persist(cx);
    }

    /// Choose a view from a panel gesture: persist it and ask to reveal.
    pub(crate) fn show(&mut self, panel: Panel, cx: &mut Context<'_, Self>) {
        self.choose_and_persist(panel, cx);
        cx.emit(InspectorPaneIntent::Reveal(panel));
    }

    fn persist(&mut self, cx: &mut Context<'_, Self>) {
        let panel = self.tab;
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| store.ui.inspector_panel = panel.id().into());
        });
    }

    /// The resolved inspection target from the last input.
    #[must_use]
    pub(crate) fn target(&self) -> Option<SessionTarget> {
        if self.input.effective.as_deref() != Some(self.input.inspected.as_str()) {
            return None;
        }
        self.input
            .sessions
            .iter()
            .find(|summary| summary.info.id == self.input.inspected)
            .map(SessionTarget::from_summary)
    }

    pub(crate) fn inspection_offset(&self, target: Option<&SessionTarget>, panel: Panel) -> u64 {
        target
            .and_then(|target| self.inspector_state.panel(target, panel))
            .map_or(0, PanelState::offset)
    }

    pub(crate) fn cpu_query(&self, target: &SessionTarget) -> CpuQuery {
        self.inspector_state
            .panel(target, Panel::Cpu)
            .map_or_else(CpuQuery::default, |panel| panel.cpu)
    }

    pub(super) fn sync_selection(&self, _cx: &mut Context<'_, Self>) {
        if let Some(controller) = &self.input.controller {
            let target = self.input.target.clone();
            let selection = target.as_ref().map_or_else(
                || InspectionSelection::first_page(self.tab),
                |target| {
                    InspectionSelection::with_offset(
                        self.tab,
                        target,
                        self.inspection_offset(Some(target), self.tab),
                    )
                    .with_cpu(target, self.cpu_query(target))
                },
            );
            controller.select_inspection(selection);
        }
    }

    pub(crate) fn change_inspection_page(
        &mut self,
        target: &SessionTarget,
        panel: Panel,
        offset: u64,
        next: Option<u64>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tab != panel
            || self.target().as_ref() != Some(target)
            || self.inspection_offset(Some(target), panel) != offset
        {
            return;
        }
        let state = self.inspector_state.panel_mut(target, panel);
        if let Some(next) = next {
            state.advance(next);
        } else {
            state.back();
        }
        self.sync_selection(cx);
    }

    pub(super) fn debug_details_visible(&self, request: &DebugRequest) -> bool {
        let show_by_default = !matches!(
            (request.panel, request.native_command()),
            (Panel::Gpu, Some(DebugCommand::GpuConfigure { .. }))
                | (Panel::Breakpoints | Panel::Cpu | Panel::Memory, _)
        ) && !matches!(
            request.panel,
            Panel::States | Panel::Timeline | Panel::Ipc | Panel::Threads
        );
        let show_by_default = show_by_default
            || matches!(
                (request.panel, request.native_command()),
                (Panel::Cpu, Some(DebugCommand::Backtrace { .. }))
            );
        show_by_default != self.toggled_debug_details.contains(&request.id)
    }

    /// Whether a mutating command for `panel` may run for `target` now.
    pub(super) fn inspector_control(&self, target: &SessionTarget, panel: Panel) -> bool {
        self.input.control
            && target
                .resolve(&self.input.sessions)
                .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked)
            && !history_for(&self.input.history, target, panel)
                .any(|request| matches!(request.status, DebugStatus::Running))
    }

    pub(super) fn control_state(&self) -> ControlState {
        let Some(target) = &self.input.target else {
            return ControlState::Denied;
        };
        if self.inspector_control(target, self.tab) {
            return ControlState::Allowed;
        }
        let running = history_for(&self.input.history, target, self.tab)
            .any(|request| matches!(request.status, DebugStatus::Running));
        let lease_blocked = target
            .resolve(&self.input.sessions)
            .is_some_and(|summary| summary.telemetry.desktop_debug_lease_blocked);
        if lease_blocked {
            ControlState::LeaseBlocked
        } else if running && self.input.control {
            ControlState::Busy
        } else {
            ControlState::Denied
        }
    }

    pub(super) fn panel_input(&self) -> PanelInput {
        PanelInput {
            target: self.input.target.clone(),
            control: self.control_state(),
            sessions: self.input.sessions.clone(),
            history: self.input.history.clone(),
        }
    }

    /// The finished result to show for the current request, if its
    /// details are visible, with its surface image.
    fn finished_details(
        &self,
    ) -> Option<(
        InspectionSnapshot,
        Option<Arc<crate::desktop_controller::DebugImage>>,
    )> {
        let request = self.debug_request.as_ref()?;
        if !self.debug_details_visible(request) {
            return None;
        }
        let DebugStatus::Finished { view, image } = &request.status else {
            return None;
        };
        Some((
            InspectionSnapshot {
                target: Some(request.target.clone()),
                panel: request.panel,
                offset: None,
                cpu: CpuQuery::default(),
                view: view.clone(),
            },
            image.clone(),
        ))
    }

    pub(crate) fn set_inspection(
        &mut self,
        snapshot: Option<InspectionSnapshot>,
        cx: &mut Context<'_, Self>,
    ) {
        // Polls clone the same immutable Arc. A new result must not inherit a
        // previous command's image, even when both belong to the same epoch.
        let old = self.inspection.as_ref().map(|s| Arc::as_ptr(&s.view));
        let new = snapshot.as_ref().map(|s| Arc::as_ptr(&s.view));
        if old != new {
            self.surface_target = None;
            if let Some(image) = self.surface_image.take() {
                cx.drop_image(image, None);
            }
        }
        self.inspection = snapshot;
    }

    pub(crate) fn retain_current_inspection(&mut self, cx: &mut Context<'_, Self>) {
        let inspected = &self.input.inspected;
        let sessions = &self.input.sessions;
        self.registers = self
            .registers
            .take()
            .filter(|snapshot| snapshot.target.is_current(inspected, sessions));
        self.inspection = self
            .inspection
            .take()
            .filter(|snapshot| inspection::snapshot_current(snapshot, inspected, sessions));
        let local_trace = self
            .inspection
            .as_ref()
            .is_some_and(|snapshot| snapshot.target.is_none());
        if local_trace
            || self
                .surface_target
                .as_ref()
                .is_none_or(|target| !target.is_current(inspected, sessions))
        {
            self.surface_target = None;
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
        }
    }

    /// Apply one window update. Returns whether the retained view changed.
    pub(crate) fn set_snapshot(
        &mut self,
        input: InspectorInput,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let inspected_changed =
            self.input.inspected != input.inspected && !self.input.inspected.is_empty();
        let old_view = self.inspection.as_ref().map(|s| Arc::as_ptr(&s.view));
        self.debug_request = {
            input
                .history
                .iter()
                .rev()
                .find(|request| {
                    request.panel == self.tab
                        && request.target.is_current(&input.inspected, &input.sessions)
                        && !matches!(request.status, DebugStatus::Expired)
                        && !(self.tab == Panel::Result
                            && input
                                .background
                                .as_ref()
                                .is_some_and(|item| item.target.is_none()))
                })
                .cloned()
        };
        self.toggled_debug_details
            .retain(|id| input.history.iter().any(|request| request.id == *id));
        self.registers = input.registers.clone();
        if inspected_changed {
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
            self.surface_target = None;
        }
        let details = self.finished_details();
        let (snapshot, surface) = match details {
            Some((snapshot, image)) => {
                let changed = self
                    .inspection
                    .as_ref()
                    .is_none_or(|old| !Arc::ptr_eq(&old.view, &snapshot.view));
                (Some(snapshot), image.filter(|_| changed))
            }
            None => (input.background.clone(), None),
        };
        self.input = input;
        self.set_inspection(snapshot, cx);
        self.retain_current_inspection(cx);
        self.inspector_state.retain(&self.input.sessions);
        if let Some(surface) = surface.filter(|surface| {
            surface
                .target
                .is_current(&self.input.inspected, &self.input.sessions)
        }) {
            if let Some(old) = self.surface_image.take() {
                cx.drop_image(old, None);
            }
            self.surface_target = Some(surface.target.clone());
            self.surface_image = Some(surface.pixels.clone());
        }
        self.push_to_children(cx);
        self.sync_selection(cx);
        let new_view = self.inspection.as_ref().map(|s| Arc::as_ptr(&s.view));
        let changed = old_view != new_view;
        if changed {
            cx.notify();
        }
        changed
    }

    fn push_to_children(&mut self, cx: &mut Context<'_, Self>) {
        super::push::push_to_children(self, cx);
    }

    fn apply_selection(&mut self, selection: &InspectionSelection, cx: &mut Context<'_, Self>) {
        if let Some(target) = &self.input.target {
            if selection.panel == Panel::Cpu {
                self.inspector_state.panel_mut(target, Panel::Cpu).cpu = selection.cpu_for(target);
            }
            let offset = selection.offset_for(target);
            let state = self.inspector_state.panel_mut(target, selection.panel);
            if selection.panel == Panel::Memory {
                state.set_memory_address(inspection::memory_address(offset));
            } else if offset != state.offset() {
                state.set_offset(offset);
            }
        }
        self.sync_selection(cx);
    }

    fn apply_panel_intent(&mut self, intent: &InspectorIntent, cx: &mut Context<'_, Self>) {
        match intent {
            InspectorIntent::Debug {
                target,
                panel,
                command,
            } => {
                if let (Panel::Gpu, DebugCommand::GpuDraw { draw }) = (panel, command) {
                    self.inspector_state.panel_mut(target, *panel).selected_draw = Some(*draw);
                }
                cx.emit(InspectorIntent::Debug {
                    target: target.clone(),
                    panel: *panel,
                    command: command.clone(),
                });
            }
            InspectorIntent::SelectInspection(selection) => {
                self.apply_selection(selection, cx);
            }
            InspectorIntent::ChangeInspectionPage {
                target,
                panel,
                offset,
                next,
            } => {
                self.change_inspection_page(target, *panel, *offset, *next, cx);
            }
            InspectorIntent::ShowPanel(panel) => self.show(*panel, cx),
            InspectorIntent::DebugConfirm { .. } => {
                if let InspectorIntent::DebugConfirm {
                    target,
                    panel,
                    command,
                } = intent
                {
                    cx.emit(InspectorIntent::DebugConfirm {
                        target: target.clone(),
                        panel: *panel,
                        command: command.clone(),
                    });
                }
            }
            InspectorIntent::Controller(_)
            | InspectorIntent::OpenTrace
            | InspectorIntent::SetWatchpoint { .. }
            | InspectorIntent::JumpToMemory { .. }
            | InspectorIntent::OpenUtilities(_) => {
                cx.emit(forwarded(intent));
            }
        }
    }
}

#[cfg(test)]
impl InspectorPane {
    /// The palette panel entity.
    #[cfg(test)]
    pub(crate) fn palette_panel(
        &self,
    ) -> Entity<crate::inspector::command_palette::CommandPalette> {
        self.panels.palette.clone()
    }
    #[cfg(test)]
    pub(crate) fn input_sessions(&self) -> &[lotus_session::supervisor::SessionSummary] {
        &self.input.sessions
    }
    #[cfg(test)]
    pub(crate) fn registers(&self) -> &Option<crate::desktop_controller::RegisterSnapshot> {
        &self.registers
    }
    #[cfg(test)]
    pub(crate) fn inspector_state(&self) -> &InspectorState {
        &self.inspector_state
    }
    /// Install a result surface directly (tests).
    #[cfg(test)]
    pub(crate) fn set_surface_for_test(
        &mut self,
        target: SessionTarget,
        image: Arc<gpui::RenderImage>,
    ) {
        self.surface_target = Some(target);
        self.surface_image = Some(image);
    }
    #[cfg(test)]
    pub(crate) fn has_surface(&self) -> bool {
        self.surface_image.is_some()
    }
    #[cfg(test)]
    pub(crate) fn snapshot(&self) -> Option<&InspectionSnapshot> {
        self.inspection.as_ref()
    }
    #[cfg(test)]
    pub(crate) fn debug_request(&self) -> Option<&DebugRequest> {
        self.debug_request.as_ref()
    }
    /// The CPU panel entity (jump targets from the row table and tests).
    #[cfg(test)]
    pub(crate) fn cpu_panel(&self) -> Entity<CpuPanel> {
        self.panels.cpu.clone()
    }
    /// The GPU panel entity.
    #[cfg(test)]
    pub(crate) fn gpu_panel(&self) -> Entity<GpuPanel> {
        self.panels.gpu.clone()
    }
    /// The panel input for `host_control`, used by test accessors after
    /// they toggle the window's control flag directly.
    #[cfg(test)]
    pub(crate) fn panel_input_for(&self, host_control: bool, panel: Panel) -> PanelInput {
        let target = self.input.target.clone();
        let control = match &target {
            Some(target)
                if host_control
                    && target
                        .resolve(&self.input.sessions)
                        .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked)
                    && !history_for(&self.input.history, target, panel)
                        .any(|request| matches!(request.status, DebugStatus::Running)) =>
            {
                ControlState::Allowed
            }
            Some(target)
                if target
                    .resolve(&self.input.sessions)
                    .is_some_and(|summary| summary.telemetry.desktop_debug_lease_blocked) =>
            {
                ControlState::LeaseBlocked
            }
            _ => ControlState::Denied,
        };
        PanelInput {
            target,
            control,
            sessions: self.input.sessions.clone(),
            history: self.input.history.clone(),
        }
    }
    /// The retained reply data for a finished request.
    #[cfg(test)]
    pub(crate) fn reply_data(request: &DebugRequest) -> Option<&serde_json::Value> {
        match &request.status {
            DebugStatus::Finished { view, .. } => view.data.as_deref(),
            _ => None,
        }
    }
}

impl EventEmitter<InspectorIntent> for InspectorPane {}
impl EventEmitter<InspectorPaneIntent> for InspectorPane {}

impl Render for InspectorPane {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        super::render::render_inspector(self, cx)
    }
}
