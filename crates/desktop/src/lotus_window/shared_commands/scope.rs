//! Scope and target resolution. A command ID names the session, card, panel or
//! global scope it applies to; resolving an id back to a live session checks
//! creation time and epoch so a stale projection cannot act on a replacement.

use gpui::{
    div, AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, Window,
};
use silvestris::core::command::CommandId;

use super::command_inputs::{CommandFacts, CommandInputs};
use super::{GlobalCommand, SessionCommand};
use crate::inspection::SessionTarget;
use crate::lotus_window::small_button_helper;
use crate::lotus_window::{LotusWindow, Tone};
use crate::theme;
use lotus_session::supervisor::SessionKind;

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
        inputs: &CommandInputs,
        target: Option<&SessionTarget>,
    ) -> silvestris::core::command::CommandDescriptor {
        let mut descriptor = self.descriptor(inputs, target);
        descriptor.id = self.focused_id();
        if matches!(self, Self::Run | Self::Step) {
            descriptor.shortcut = Some(match self {
                Self::Run => "space".into(),
                _ => ".".into(),
            });
        }
        descriptor
    }

    pub(crate) fn id(self, target: Option<&SessionTarget>) -> CommandId {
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
    /// Gather one sync's descriptor facts from the host snapshot, child
    /// panes and preference values.
    pub(in crate::lotus_window) fn command_inputs(&self, cx: &App) -> CommandInputs {
        let values = self.preferences.read(cx).values();
        let mut facts = CommandFacts::default();
        if self.host.connected {
            facts.insert(CommandFacts::STARTED);
        }
        if self.host.control {
            facts.insert(CommandFacts::CONTROL);
        }
        if values.sessions_open {
            facts.insert(CommandFacts::SESSIONS_OPEN);
        }
        if values.inspector_open {
            facts.insert(CommandFacts::INSPECTOR_OPEN);
        }
        if self.inspection_target(cx).is_some() {
            facts.insert(CommandFacts::HAS_INSPECTION_TARGET);
        }
        if self.split(cx) {
            facts.insert(CommandFacts::IN_SPLIT);
        }
        CommandInputs {
            facts,
            zoom: self.workspace.read(cx).zoom(),
            focused_screens: self.focused_screens(cx),
            inspector_tab: self.inspector.read(cx).tab(),
            sessions: self.host.sessions.clone(),
        }
    }

    pub(in crate::lotus_window) fn sync_shared_commands(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let target = self.workspace.read(cx).focused_target();
        let inputs = self.command_inputs(cx);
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
                let descriptor = command.descriptor(&inputs, snapshot.as_ref());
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
            let descriptor = command.descriptor(&inputs);
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered global UI command")
            });
        }
        for command in SessionCommand::ALL {
            let descriptor = command.descriptor(&inputs, target.as_ref());
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered session UI command")
            });
        }
        for command in [SessionCommand::Run, SessionCommand::Step] {
            let descriptor = command.focused_descriptor(&inputs, target.as_ref());
            registry.update(cx, |r, cx| {
                r.publish(descriptor, cx)
                    .expect("registered focused session UI command")
            });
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
                let mut menus =
                    silvestris::menu::native_menus(&self.command_menus(cx), descriptors);
                menus.insert(2, silvestris::menu::native_edit_menu());
                cx.set_menus(menus);
            }
        }
    }

    pub(in crate::lotus_window) fn session_command_id(
        &self,
        command: SessionCommand,
        cx: &App,
    ) -> CommandId {
        command.id(self.workspace.read(cx).focused_target().as_ref())
    }

    pub(in crate::lotus_window) fn card_is_mounted(&self, name: &str) -> bool {
        self.sessions.iter().any(
            |summary| matches!(&summary.info.kind, SessionKind::Primary { card } if card == name),
        )
    }
}

/// A failed `desktop.json` write that the user has not dismissed.
pub(crate) fn preferences_error(view: &LotusWindow, cx: &App) -> Option<SharedString> {
    let prefs = view.preferences.read(cx);
    prefs.error_visible().then(|| {
        SharedString::from(format!(
            "Could not save desktop.json: {}",
            prefs.last_error().unwrap_or_default()
        ))
    })
}

pub(crate) fn render_preferences_error(
    message: SharedString,
    cx: &mut Context<'_, LotusWindow>,
) -> AnyElement {
    let theme = theme::palette(cx);
    div()
        .id("preferences-save-error")
        .debug_selector(|| "preferences-save-error".into())
        .flex_none()
        .flex()
        .items_center()
        .gap(crate::ui_scale::ui_px(8.0, cx))
        .px(crate::ui_scale::ui_px(12.0, cx))
        .py(crate::ui_scale::ui_px(6.0, cx))
        .bg(theme.error)
        .text_color(theme.primary_text)
        .child(
            div()
                .flex_1()
                .text_size(crate::ui_scale::font_px(12.0, cx))
                .child(message),
        )
        .child(
            small_button_helper("preferences-save-dismiss", "Dismiss", Tone::Plain, true).on_click(
                cx.listener(|view, _, _, cx| {
                    view.preferences
                        .update(cx, |prefs, cx| prefs.dismiss_error(cx));
                    cx.notify();
                }),
            ),
        )
        .into_any_element()
}
