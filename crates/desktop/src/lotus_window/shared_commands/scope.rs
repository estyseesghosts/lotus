//! Scope and target resolution. A command ID names the session, card, panel or
//! global scope it applies to; resolving an id back to a live session checks
//! creation time and epoch so a stale projection cannot act on a replacement.

use gpui::{Context, IntoElement, Window};
use lotus_protocol::debug::DebugCommand as D;
use silvestris::core::command::CommandId;

use super::{GlobalCommand, SessionCommand};
use crate::desktop_controller::{DebugRequest, DebugStatus};
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;
use crate::lotus_window::{small_button, Tone};
use lotus_session::supervisor::SessionKind;
use serde_json::Value;

impl SessionCommand {
    /// Stable keyboard-bound identity for the focused-session command (R1):
    /// resolves its target at invoke time, unlike the per-target IDs.
    pub(in crate::lotus_window) fn focused_id(self) -> CommandId {
        CommandId::new(format!("session.focused.{}", self.key()))
    }

    /// Descriptor for the focused command: same label/enabled resolution as
    /// the per-target descriptor for the currently focused session.
    pub(in crate::lotus_window) fn focused_descriptor(
        self,
        view: &LotusWindow,
    ) -> silvestris::core::command::CommandDescriptor {
        let target = view.focused_summary().map(SessionTarget::from_summary);
        let mut descriptor = self.descriptor(view, target.as_ref());
        descriptor.id = self.focused_id();
        if matches!(self, Self::Run | Self::Step) {
            descriptor.shortcut = Some(match self {
                Self::Run => "space".into(),
                _ => ".".into(),
            });
        }
        descriptor
    }

    pub fn id(self, target: Option<&SessionTarget>) -> CommandId {
        CommandId::new(match target {
            Some(t) => format!(
                "session.{}.{}:{}:{}:{}",
                self.key(),
                t.id.len(),
                t.id,
                t.created_unix_ms,
                t.epoch
            ),
            None => format!("session.{}.none", self.key()),
        })
    }
}

impl LotusWindow {
    pub(in crate::lotus_window) fn panel_history<'a>(
        &'a self,
        target: &'a SessionTarget,
        panel: Panel,
    ) -> impl Iterator<Item = &'a DebugRequest> {
        self.debug_history
            .iter()
            .rev()
            .filter(move |request| request.panel == panel && &request.target == target)
    }

    pub(in crate::lotus_window) fn reply_data(request: &DebugRequest) -> Option<&Value> {
        match &request.status {
            DebugStatus::Finished { view, .. } => view.data.as_deref(),
            _ => None,
        }
    }

    pub(in crate::lotus_window) fn inspector_action(
        target: &SessionTarget,
        panel: Panel,
        id: &'static str,
        label: &'static str,
        command: D,
        permitted: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = target.clone();
        let enabled = permitted && command.validate().is_ok();
        small_button(id, label, Tone::Plain, enabled).on_click(cx.listener(
            move |view, _, window, cx| {
                if enabled
                    && view.inspection_panel == panel
                    && view.inspection_target().as_ref() == Some(&target)
                {
                    view.dispatch_inspector_command(&target, panel, command.clone(), window, cx);
                    cx.notify();
                }
            },
        ))
    }

    pub(in crate::lotus_window) fn inspector_control(
        &self,
        target: &SessionTarget,
        panel: Panel,
    ) -> bool {
        self.control
            && target
                .resolve(&self.sessions)
                .is_some_and(|summary| !summary.telemetry.desktop_debug_lease_blocked)
            && !self
                .panel_history(target, panel)
                .any(|request| matches!(request.status, DebugStatus::Running))
    }

    pub(in crate::lotus_window) fn sync_shared_commands(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = self.focused_summary().map(SessionTarget::from_summary);
        let registry = self.shared_commands.registry.clone();
        if self.shared_commands.target != target || self.shared_commands.session_ids.is_empty() {
            // menus.md: the consumer invalidates an open menu whose target was
            // replaced; its rows would otherwise name removed command IDs.
            let menu = self.shared_commands.menu.clone();
            if menu.read(cx).is_open() {
                menu.update(cx, |menu, cx| menu.dismiss(window, cx, true));
            }
            for id in self
                .shared_commands
                .session_ids
                .drain(..)
                .chain(self.shared_commands.popup_ids.drain(..))
            {
                registry.update(cx, |r, cx| r.remove(&id, cx));
            }
            for command in SessionCommand::ALL {
                let snapshot = target.clone();
                let owner = cx.weak_entity();
                let descriptor = command.descriptor(self, snapshot.as_ref());
                self.shared_commands.session_ids.push(descriptor.id.clone());
                registry.update(cx, |r, cx| {
                    r.register(
                        descriptor,
                        move |_, window, cx| {
                            let _ = owner.update(cx, |view, cx| {
                                view.invoke_session(command, snapshot.as_ref(), window, cx)
                            });
                        },
                        cx,
                    )
                    .expect("unique scoped session command")
                });
            }
            self.shared_commands.target = target.clone();
        }
        for command in GlobalCommand::ALL {
            let descriptor = command.descriptor(self, cx);
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered global UI command")
            });
        }
        for command in SessionCommand::ALL {
            let descriptor = command.descriptor(self, target.as_ref());
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered session UI command")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let descriptor = command.focused_descriptor(self);
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered focused session UI command")
            });
        }
        if !self.shared_commands.bound {
            self.shared_commands.bound = true;
            // Installed once from the registry snapshot (keymap R7).
            crate::keymap::install(&registry, cx).expect("keymap installs");
        }
        if cfg!(target_os = "macos") {
            let descriptors = registry.read(cx).descriptors();
            let state: Vec<_> = descriptors
                .iter()
                .filter(|descriptor| !self.shared_commands.popup_ids.contains(&descriptor.id))
                .cloned()
                .collect();
            if self.shared_commands.native_menu_state != state {
                self.shared_commands.native_menu_state = state;
                let mut menus = silvestris::menu::native_menus(&self.command_menus(), descriptors);
                menus.insert(2, silvestris::menu::native_edit_menu());
                cx.set_menus(menus);
            }
        }
    }

    pub(in crate::lotus_window) fn session_command_id(&self, command: SessionCommand) -> CommandId {
        command.id(self
            .focused_summary()
            .map(SessionTarget::from_summary)
            .as_ref())
    }

    pub(in crate::lotus_window) fn card_is_mounted(&self, name: &str) -> bool {
        self.sessions.iter().any(
            |summary| matches!(&summary.info.kind, SessionKind::Primary { card } if card == name),
        )
    }
}
