//! Pane-state operations: open/closed inspectors, tile inspectors and
//! panel reveals, applied to the owners they mutate. The root builds one
//! `PaneTargets` borrow per operation; nothing here names the root.

use gpui::App;
use gpui::Entity;
use std::sync::atomic::Ordering;

use crate::desktop_controller::Command;
use crate::desktop_controller::ControllerHandle;
use crate::desktop_preferences::DesktopPreferences;
use crate::inspector::InspectorPane;
use crate::layout::Pane;
use crate::layout::PaneState;
use crate::lotus_window::shared_commands::pane_state;
use crate::lotus_window::shared_commands::send;
use crate::lotus_window::shared_commands::PreferenceSnapshot;
use crate::lotus_window::shell_layout::Reveal;
use crate::lotus_window::shell_layout::RevealInputs;
use crate::lotus_window::shell_layout::ShellLayout;
use crate::lotus_window::status_model::StatusModel;
use crate::workspace_pane::WorkspacePane;

/// The owners one pane operation mutates, borrowed together.
pub(super) struct PaneTargets<'a> {
    pub(super) preferences: &'a Entity<DesktopPreferences>,
    pub(super) workspace: &'a mut Entity<WorkspacePane>,
    pub(super) inspector: &'a mut Entity<InspectorPane>,
    pub(super) shell: &'a mut ShellLayout,
    pub(super) controller: Option<&'a ControllerHandle>,
    pub(super) status: &'a mut StatusModel,
    pub(super) snapshot: &'a mut PreferenceSnapshot,
}

impl PaneTargets<'_> {
    /// Apply a pane state to preferences, the shell, the controller and
    /// the status bar.
    pub(super) fn set_pane(&mut self, pane: Pane, state: PaneState, cx: &mut App) {
        if pane == Pane::Inspector {
            if state.open {
                self.workspace
                    .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
            }
            if !state.open && self.shell.close_inspect_tile() {
                send(self.controller, self.status, Command::Inspect(None));
            }
        }
        let was_open = pane_state(self.preferences.read(cx), pane).open;
        self.preferences.update(cx, |prefs, cx| {
            prefs.mutate(cx, |store| {
                let values = &mut store.values;
                match pane {
                    Pane::Sessions => {
                        values.sessions_open = state.open;
                        values.sessions_width = state.width;
                    }
                    Pane::Inspector => {
                        values.inspector_open = state.open;
                        values.inspector_width = state.width;
                    }
                }
            });
        });
        if pane == Pane::Inspector {
            if let Some(controller) = self.controller {
                controller.inspector.store(state.open, Ordering::Release);
            }
            *self.snapshot = PreferenceSnapshot::from_values(self.preferences.read(cx).values());
        }
        if state.open && !was_open {
            self.shell.recent = pane;
        }
    }

    /// Toggle the saved pane preference, including when space hides it.
    pub(super) fn toggle_pane(&mut self, pane: Pane, cx: &mut App) {
        let current = pane_state(self.preferences.read(cx), pane);
        if current.open {
            self.set_pane(
                pane,
                PaneState {
                    open: false,
                    ..current
                },
                cx,
            );
        } else {
            self.set_pane(
                pane,
                PaneState {
                    open: true,
                    ..current
                },
                cx,
            );
            self.shell.recent = pane;
        }
    }

    /// Open (or close) the floating inspector of a tile's session. Never
    /// selects it, so audio focus and the gauges' selection stay put.
    pub(super) fn toggle_tile_inspector(&mut self, session: &str, cx: &mut App) {
        let inspector_open = self.preferences.read(cx).values().inspector_open;
        let next = self.shell.toggle_tile_inspector(session, inspector_open);
        send(self.controller, self.status, Command::Inspect(next.clone()));
        let state = PaneState {
            open: next.is_some(),
            ..pane_state(self.preferences.read(cx), Pane::Inspector)
        };
        self.set_pane(Pane::Inspector, state, cx);
    }

    /// Open the inspector pane for a view the pane has chosen.
    pub(super) fn reveal_inspector(&mut self, cx: &mut App) {
        let focused = self.workspace.read(cx).keyboard_target();
        let inspector_open = self.preferences.read(cx).values().inspector_open;
        let reveal = self.shell.reveal_inspector(&RevealInputs {
            in_split: crate::lotus_window::shared_commands::split(self.workspace.read(cx)),
            focused_tile: focused.as_deref(),
            inspector_open,
        });
        match reveal {
            Reveal::FloatingToggle(session) => {
                self.toggle_tile_inspector(&session, cx);
                let state = PaneState {
                    open: true,
                    ..pane_state(self.preferences.read(cx), Pane::Inspector)
                };
                self.set_pane(Pane::Inspector, state, cx);
            }
            Reveal::OpenPane => {
                let state = PaneState {
                    open: true,
                    ..pane_state(self.preferences.read(cx), Pane::Inspector)
                };
                self.set_pane(Pane::Inspector, state, cx);
            }
            Reveal::Nothing => {}
        }
    }

    /// Assign, unassign or replace from the controller list.
    pub(super) fn assign_controller(
        &mut self,
        device: lotus_input::DeviceId,
        session: &Option<String>,
        mode: lotus_input::router::AssignMode,
    ) {
        crate::lotus_window::shared_commands::assign_controller(
            self.controller,
            self.status,
            device,
            session,
            mode,
        );
    }

    /// Start an inspector divider drag from the saved width.
    pub(super) fn begin_inspector_divider(&mut self, cx: &mut App) {
        self.workspace
            .update(cx, |pane, _| crate::workspace_pane::release_input(pane));
        let width = pane_state(self.preferences.read(cx), Pane::Inspector).width;
        self.shell.begin_drag(Pane::Inspector, width);
    }

    /// Select an inspector view and make sure the panel shows it.
    pub(super) fn show_panel(&mut self, panel: crate::inspection::Panel, cx: &mut App) {
        self.inspector
            .update(cx, |pane, cx| pane.choose_and_persist(panel, cx));
        self.reveal_inspector(cx);
    }
}
