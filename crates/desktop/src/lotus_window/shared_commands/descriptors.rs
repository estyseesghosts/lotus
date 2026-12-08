//! Command descriptor assembly: what each command is called, which shortcut
//! runs it and why it is disabled. No handler lives here.

use gpui::App;
use silvestris::core::command::CommandDescriptor;
use silvestris::core::command::CommandId;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;

use super::command_inputs::{CommandFacts, CommandInputs};
use crate::inspection::Panel;
use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;
use crate::lotus_window::ScreenLayout;
use crate::workspace_pane::Zoom;

/// Inspector rail/cycle descriptors share one checked-state rule.
fn inspector_descriptor(command: GlobalCommand, inputs: &CommandInputs) -> CommandDescriptor {
    match command {
        GlobalCommand::InspectorView(n) => {
            let panel = Panel::RAIL
                .get(usize::from(n.wrapping_sub(1)))
                .copied()
                .unwrap_or(Panel::Cpu);
            CommandDescriptor::radio(
                command.id(),
                panel.label(),
                "inspector-view",
                inputs.inspector_tab == panel,
            )
        }
        GlobalCommand::InspectorPrev => {
            CommandDescriptor::action(command.id(), inputs.inspector_tab.cycle(false).label())
        }
        GlobalCommand::InspectorNext => {
            CommandDescriptor::action(command.id(), inputs.inspector_tab.cycle(true).label())
        }
        _ => CommandDescriptor::action(command.id(), command.id()),
    }
}

/// Split-operation descriptors share one enabled rule (D3 table).
fn split_descriptor(
    command: GlobalCommand,
    inputs: &CommandInputs,
    label: &'static str,
) -> CommandDescriptor {
    CommandDescriptor::action(command.id(), label).enabled(
        inputs.facts.contains(CommandFacts::IN_SPLIT)
            && inputs.facts.contains(CommandFacts::CONTROL),
    )
}

#[derive(Clone, Copy)]
pub(crate) enum GlobalCommand {
    Sidebar,
    Inspector,
    Settings,
    Quit,
    Open,
    OpenTrace,
    DebuggerCommands,
    Gdb,
    #[cfg(windows)]
    Investigations,
    #[cfg(windows)]
    RegressionHistory,
    #[cfg(windows)]
    RecordTest,
    Minimize,
    ZoomWindow,
    Keyboard,
    ZoomNext,
    ScreensNext,
    Zoom(Zoom),
    Screens(ScreenLayout),
    InspectorView(u8),
    InspectorPrev,
    InspectorNext,
    SplitColumns,
    SplitRows,
    SplitSwap,
    SplitUntileUnfocused,
    SplitShrink,
    SplitGrow,
    SplitEqualize,
    FocusNext,
    FocusPrevious,
    FocusConsole,
}
impl GlobalCommand {
    pub(in crate::lotus_window) const ALL: [Self; 37 + 3 * cfg!(windows) as usize] = [
        Self::Sidebar,
        Self::Inspector,
        Self::Settings,
        Self::Quit,
        Self::Open,
        Self::OpenTrace,
        Self::DebuggerCommands,
        Self::Gdb,
        #[cfg(windows)]
        Self::Investigations,
        #[cfg(windows)]
        Self::RegressionHistory,
        #[cfg(windows)]
        Self::RecordTest,
        Self::Minimize,
        Self::ZoomWindow,
        Self::Keyboard,
        Self::ZoomNext,
        Self::ScreensNext,
        Self::Zoom(Zoom::Fit),
        Self::Zoom(Zoom::Native),
        Self::Zoom(Zoom::Double),
        Self::Screens(ScreenLayout::Stacked),
        Self::Screens(ScreenLayout::SideBySide),
        Self::InspectorView(1),
        Self::InspectorView(2),
        Self::InspectorView(3),
        Self::InspectorView(4),
        Self::InspectorView(5),
        Self::InspectorView(6),
        Self::InspectorView(7),
        Self::InspectorPrev,
        Self::InspectorNext,
        Self::SplitColumns,
        Self::SplitRows,
        Self::SplitSwap,
        Self::SplitUntileUnfocused,
        Self::SplitShrink,
        Self::SplitGrow,
        Self::SplitEqualize,
        Self::FocusNext,
        Self::FocusPrevious,
        Self::FocusConsole,
    ];
    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Sidebar => "view.sidebar",
            Self::Inspector => "view.inspector",
            Self::Settings => silvestris::standard_menus::ids::PREFERENCES,
            Self::Quit => silvestris::standard_menus::ids::QUIT,
            Self::Open => silvestris::standard_menus::ids::OPEN,
            Self::OpenTrace => "debug.trace.open",
            Self::DebuggerCommands => "debug.commands",
            Self::Gdb => "debug.gdb",
            #[cfg(windows)]
            Self::Investigations => "debug.investigations",
            #[cfg(windows)]
            Self::RegressionHistory => "debug.regressions",
            #[cfg(windows)]
            Self::RecordTest => "debug.record-test",
            Self::Minimize => silvestris::standard_menus::ids::MINIMIZE,
            Self::ZoomWindow => silvestris::standard_menus::ids::ZOOM,
            Self::Keyboard => "help.keyboard",
            Self::ZoomNext => "view.zoom.next",
            Self::ScreensNext => "view.screens.next",
            Self::Zoom(Zoom::Fit) => "view.zoom.fit",
            Self::Zoom(Zoom::Native) => "view.zoom.native",
            Self::Zoom(Zoom::Double) => "view.zoom.double",
            Self::Screens(ScreenLayout::Stacked) => "view.screens.stacked",
            Self::Screens(ScreenLayout::SideBySide) => "view.screens.side-by-side",
            Self::InspectorView(1) => "inspector.view.1",
            Self::InspectorView(2) => "inspector.view.2",
            Self::InspectorView(3) => "inspector.view.3",
            Self::InspectorView(4) => "inspector.view.4",
            Self::InspectorView(5) => "inspector.view.5",
            Self::InspectorView(6) => "inspector.view.6",
            Self::InspectorView(7) => "inspector.view.7",
            Self::InspectorView(_) => "inspector.view.1",
            Self::InspectorPrev => "inspector.view.previous",
            Self::InspectorNext => "inspector.view.next",
            Self::SplitColumns => "workspace.split.columns",
            Self::SplitRows => "workspace.split.rows",
            Self::SplitSwap => "workspace.split.swap",
            Self::SplitUntileUnfocused => "workspace.split.untile_unfocused",
            Self::SplitShrink => "workspace.split.shrink",
            Self::SplitGrow => "workspace.split.grow",
            Self::SplitEqualize => "workspace.split.equalize",
            Self::FocusNext => "focus.next",
            Self::FocusPrevious => "focus.previous",
            Self::FocusConsole => "workspace.focus_console",
        }
    }
    /// The startup chord for this command, if any (R3/R4 in keymap-spec.md).
    pub(in crate::lotus_window) fn shortcut(self) -> Option<&'static str> {
        Some(match self {
            Self::Sidebar => "secondary-b",
            Self::Inspector => "secondary-i",
            Self::Settings => "secondary-,",
            Self::Open => "secondary-o",
            #[cfg(windows)]
            Self::Investigations => "secondary-shift-i",
            #[cfg(windows)]
            Self::RegressionHistory => "secondary-shift-r",
            Self::InspectorView(1) => "ctrl-1",
            Self::InspectorView(2) => "ctrl-2",
            Self::InspectorView(3) => "ctrl-3",
            Self::InspectorView(4) => "ctrl-4",
            Self::InspectorView(5) => "ctrl-5",
            Self::InspectorView(6) => "ctrl-6",
            Self::InspectorView(7) => "ctrl-7",
            Self::InspectorPrev => "ctrl-[",
            Self::InspectorNext => "ctrl-]",
            Self::SplitColumns => "ctrl-shift-h",
            Self::SplitRows => "ctrl-shift-v",
            Self::SplitSwap => "ctrl-shift-r",
            Self::SplitUntileUnfocused => "ctrl-shift-w",
            Self::SplitShrink => "ctrl-shift-left",
            Self::SplitGrow => "ctrl-shift-right",
            Self::SplitEqualize => "ctrl-shift-d",
            Self::FocusNext => "tab",
            Self::FocusPrevious => "shift-tab",
            Self::FocusConsole => "escape",
            _ => return None,
        })
    }
    pub(in crate::lotus_window) fn descriptor(self, inputs: &CommandInputs) -> CommandDescriptor {
        let started = inputs.facts.contains(CommandFacts::STARTED);
        let descriptor = match self {
            Self::Sidebar => CommandDescriptor::toggle(
                self.id(),
                "Sidebar",
                inputs.facts.contains(CommandFacts::SESSIONS_OPEN),
            ),
            Self::Inspector => CommandDescriptor::toggle(
                self.id(),
                "Inspector",
                inputs.facts.contains(CommandFacts::INSPECTOR_OPEN),
            ),
            Self::Settings => CommandDescriptor::action(self.id(), "Settings").needs_input(),
            Self::Quit => CommandDescriptor::action(self.id(), "Quit Lotus"),
            Self::Open => CommandDescriptor::action(self.id(), "Open")
                .needs_input()
                .enabled(started && inputs.facts.contains(CommandFacts::CONTROL)),
            Self::OpenTrace => CommandDescriptor::action(self.id(), "Open JSONL Trace")
                .needs_input()
                .enabled(started),
            Self::DebuggerCommands => CommandDescriptor::action(self.id(), "Debugger Commands")
                .needs_input()
                .enabled(started && inputs.facts.contains(CommandFacts::HAS_INSPECTION_TARGET)),
            #[cfg(windows)]
            Self::Investigations => CommandDescriptor::action(self.id(), "Investigations")
                .needs_input()
                .enabled(started),
            #[cfg(windows)]
            Self::RegressionHistory => CommandDescriptor::action(self.id(), "Regression History")
                .needs_input()
                .enabled(started),
            #[cfg(windows)]
            Self::RecordTest => CommandDescriptor::action(self.id(), "Record Test")
                .needs_input()
                .enabled(started && inputs.facts.contains(CommandFacts::HAS_INSPECTION_TARGET)),
            Self::Gdb => CommandDescriptor::action(self.id(), "GDB")
                .enabled(started && inputs.facts.contains(CommandFacts::HAS_INSPECTION_TARGET)),
            Self::Minimize => CommandDescriptor::action(self.id(), "Minimize Window"),
            Self::ZoomWindow => CommandDescriptor::action(self.id(), "Zoom Window"),
            Self::Keyboard => CommandDescriptor::action(self.id(), "Keyboard Shortcuts"),
            Self::ZoomNext => CommandDescriptor::action(self.id(), inputs.zoom.label()),
            Self::ScreensNext => {
                CommandDescriptor::action(self.id(), inputs.focused_screens.label())
            }
            Self::Zoom(zoom) => {
                CommandDescriptor::radio(self.id(), zoom.label(), "zoom", inputs.zoom == zoom)
            }
            Self::Screens(layout) => CommandDescriptor::radio(
                self.id(),
                layout.label(),
                "screens",
                inputs.focused_screens == layout,
            ),
            Self::InspectorView(_) | Self::InspectorPrev | Self::InspectorNext => {
                inspector_descriptor(self, inputs)
            }
            Self::SplitColumns => split_descriptor(self, inputs, "Columns"),
            Self::SplitRows => split_descriptor(self, inputs, "Rows"),
            Self::SplitSwap => split_descriptor(self, inputs, "Swap Tiles"),
            Self::SplitUntileUnfocused => split_descriptor(self, inputs, "Untile Unfocused"),
            Self::SplitShrink => split_descriptor(self, inputs, "Shrink Split"),
            Self::SplitGrow => split_descriptor(self, inputs, "Grow Split"),
            Self::SplitEqualize => split_descriptor(self, inputs, "Equalize Split"),
            Self::FocusNext => CommandDescriptor::action(self.id(), "Next Control"),
            Self::FocusPrevious => CommandDescriptor::action(self.id(), "Previous Control"),
            Self::FocusConsole => CommandDescriptor::action(self.id(), "Focus Console"),
        };
        // A window whose controller failed to start has no host behind any
        // command; view/window-cosmetic commands disable with the rest.
        let mut descriptor = descriptor;
        if let Some(shortcut) = self.shortcut() {
            descriptor = descriptor.shortcut(shortcut);
        }
        descriptor.enabled = descriptor.enabled && started;
        descriptor
    }
}

#[derive(Clone, Copy)]
pub(crate) enum SessionCommand {
    Run,
    Step,
    Load,
    Reset,
    Stop,
}
impl SessionCommand {
    pub(in crate::lotus_window) const ALL: [Self; 5] =
        [Self::Run, Self::Step, Self::Load, Self::Reset, Self::Stop];
    pub(in crate::lotus_window) fn key(self) -> &'static str {
        match self {
            Self::Run => "run",
            Self::Step => "step",
            Self::Load => "load",
            Self::Reset => "reset",
            Self::Stop => "stop",
        }
    }

    pub(in crate::lotus_window) fn descriptor(
        self,
        inputs: &CommandInputs,
        target: Option<&SessionTarget>,
    ) -> CommandDescriptor {
        // The target is already the captured row or the focused presentation; the
        // sidebar selection is a separate fact and must not disable either.
        let summary = target.and_then(|t| t.resolve(&inputs.sessions));
        let active = summary.is_some_and(|s| s.telemetry.state.is_active());
        let loaded = summary.is_some_and(|s| s.info.asset.is_some());
        let playing = summary.is_some_and(|s| s.telemetry.playing);
        let label = match self {
            Self::Run if playing => "Pause",
            Self::Run => "Run",
            Self::Step => "Step One Frame",
            Self::Load => "Load Content",
            Self::Reset => "Reset",
            Self::Stop => "Stop",
        };
        let enabled = inputs.facts.contains(CommandFacts::STARTED)
            && inputs.facts.contains(CommandFacts::CONTROL)
            && summary.is_some()
            && match self {
                Self::Run | Self::Reset => active && loaded,
                Self::Step => active && loaded && !playing,
                Self::Load => active,
                Self::Stop => true,
            };
        let mut d = CommandDescriptor::action(self.id(target).as_str(), label).enabled(enabled);
        match self {
            Self::Load => d = d.needs_input(),
            Self::Reset | Self::Stop => d = d.destructive(),
            Self::Run | Self::Step => {}
        }
        d
    }
}

pub(crate) fn command_menus(view: &LotusWindow, cx: &App) -> Vec<MenuModel> {
    let session = |command| MenuEntry::Command(session_command_id(view, command, cx));
    let global = |command: GlobalCommand| MenuEntry::Command(command.id().into());
    let mut view_entries = vec![
        global(GlobalCommand::Sidebar),
        global(GlobalCommand::Inspector),
        MenuEntry::Submenu {
            label: "Zoom".into(),
            entries: [Zoom::Fit, Zoom::Native, Zoom::Double]
                .map(|value| global(GlobalCommand::Zoom(value)))
                .into(),
        },
        MenuEntry::Submenu {
            label: "Screens".into(),
            entries: [ScreenLayout::Stacked, ScreenLayout::SideBySide]
                .map(|value| global(GlobalCommand::Screens(value)))
                .into(),
        },
    ];
    // The framework's scale commands live in the same registry the rest
    // of View uses, so menu and keyboard edits reach one handler.
    view_entries.push(MenuEntry::Separator);
    view_entries.extend(silvestris::scale_commands::menu_entries());
    vec![
        MenuModel {
            label: "Lotus".into(),
            entries: vec![global(GlobalCommand::Settings), global(GlobalCommand::Quit)],
        },
        MenuModel {
            label: "File".into(),
            entries: vec![global(GlobalCommand::Open), session(SessionCommand::Load)],
        },
        MenuModel {
            label: "View".into(),
            entries: view_entries,
        },
        MenuModel {
            label: "Session".into(),
            entries: vec![
                session(SessionCommand::Run),
                session(SessionCommand::Step),
                MenuEntry::Separator,
                session(SessionCommand::Reset),
                session(SessionCommand::Stop),
            ],
        },
        MenuModel {
            label: "Debug".into(),
            entries: vec![
                global(GlobalCommand::DebuggerCommands),
                global(GlobalCommand::Gdb),
                #[cfg(windows)]
                global(GlobalCommand::Investigations),
                #[cfg(windows)]
                global(GlobalCommand::RegressionHistory),
                #[cfg(windows)]
                global(GlobalCommand::RecordTest),
                global(GlobalCommand::OpenTrace),
            ],
        },
        MenuModel {
            label: "Window".into(),
            entries: vec![
                global(GlobalCommand::Minimize),
                global(GlobalCommand::ZoomWindow),
            ],
        },
        MenuModel {
            label: "Help".into(),
            entries: vec![global(GlobalCommand::Keyboard)],
        },
    ]
}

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
    ) -> CommandDescriptor {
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

/// The focused session command's ID against the view's current target.
pub(crate) fn session_command_id(
    view: &LotusWindow,
    command: SessionCommand,
    cx: &App,
) -> CommandId {
    command.id(view.workspace.read(cx).focused_target().as_ref())
}
