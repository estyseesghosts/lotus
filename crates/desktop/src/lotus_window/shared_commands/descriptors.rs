//! Command descriptor assembly: what each command is called, which shortcut
//! runs it and why it is disabled. No handler lives here.

use gpui::App;
use silvestris::core::command::CommandDescriptor;
use silvestris::core::command::MenuEntry;
use silvestris::core::command::MenuModel;

use crate::inspection::SessionTarget;
use crate::lotus_window::LotusWindow;
use crate::lotus_window::{ScreenLayout, Zoom};

#[derive(Clone, Copy)]
pub(in crate::lotus_window) enum GlobalCommand {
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
}
impl GlobalCommand {
    pub(in crate::lotus_window) const ALL: [Self; 18 + 3 * cfg!(windows) as usize] = [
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
    ];
    pub fn id(self) -> &'static str {
        match self {
            Self::Sidebar => "view.sidebar",
            Self::Inspector => "view.inspector",
            Self::Settings => "app.settings",
            Self::Quit => "app.quit",
            Self::Open => "file.open",
            Self::OpenTrace => "debug.trace.open",
            Self::DebuggerCommands => "debug.commands",
            Self::Gdb => "debug.gdb",
            #[cfg(windows)]
            Self::Investigations => "debug.investigations",
            #[cfg(windows)]
            Self::RegressionHistory => "debug.regressions",
            #[cfg(windows)]
            Self::RecordTest => "debug.record-test",
            Self::Minimize => "window.minimize",
            Self::ZoomWindow => "window.zoom",
            Self::Keyboard => "help.keyboard",
            Self::ZoomNext => "view.zoom.next",
            Self::ScreensNext => "view.screens.next",
            Self::Zoom(Zoom::Fit) => "view.zoom.fit",
            Self::Zoom(Zoom::Native) => "view.zoom.native",
            Self::Zoom(Zoom::Double) => "view.zoom.double",
            Self::Screens(ScreenLayout::Stacked) => "view.screens.stacked",
            Self::Screens(ScreenLayout::SideBySide) => "view.screens.side-by-side",
        }
    }
    pub(in crate::lotus_window) fn descriptor(
        self,
        view: &LotusWindow,
        cx: &App,
    ) -> CommandDescriptor {
        let started = view.controller.is_some();
        let descriptor = match self {
            Self::Sidebar => CommandDescriptor::toggle(
                self.id(),
                "Sidebar",
                view.preferences.read(cx).values().sessions_open,
            )
            .shortcut("secondary-b"),
            Self::Inspector => CommandDescriptor::toggle(
                self.id(),
                "Inspector",
                view.preferences.read(cx).values().inspector_open,
            )
            .shortcut("secondary-i"),
            Self::Settings => CommandDescriptor::action(self.id(), "Settings")
                .needs_input()
                .shortcut("secondary-,"),
            Self::Quit => CommandDescriptor::action(self.id(), "Quit Lotus"),
            Self::Open => CommandDescriptor::action(self.id(), "Open")
                .needs_input()
                .shortcut("secondary-o")
                .enabled(started && view.control),
            Self::OpenTrace => CommandDescriptor::action(self.id(), "Open JSONL Trace")
                .needs_input()
                .enabled(started),
            Self::DebuggerCommands => CommandDescriptor::action(self.id(), "Debugger Commands")
                .needs_input()
                .enabled(started && view.inspection_target().is_some()),
            #[cfg(windows)]
            Self::Investigations => CommandDescriptor::action(self.id(), "Investigations")
                .needs_input()
                .shortcut("secondary-shift-i")
                .enabled(started),
            #[cfg(windows)]
            Self::RegressionHistory => CommandDescriptor::action(self.id(), "Regression History")
                .needs_input()
                .shortcut("secondary-shift-r")
                .enabled(started),
            #[cfg(windows)]
            Self::RecordTest => CommandDescriptor::action(self.id(), "Record Test")
                .needs_input()
                .enabled(started && view.inspection_target().is_some()),
            Self::Gdb => CommandDescriptor::action(self.id(), "GDB")
                .enabled(started && view.inspection_target().is_some()),
            Self::Minimize => CommandDescriptor::action(self.id(), "Minimize Window"),
            Self::ZoomWindow => CommandDescriptor::action(self.id(), "Zoom Window"),
            Self::Keyboard => CommandDescriptor::action(self.id(), "Keyboard Shortcuts"),
            Self::ZoomNext => CommandDescriptor::action(self.id(), view.zoom.label()),
            Self::ScreensNext => {
                CommandDescriptor::action(self.id(), view.focused_screens().label())
            }
            Self::Zoom(zoom) => {
                CommandDescriptor::radio(self.id(), zoom.label(), "zoom", view.zoom == zoom)
            }
            Self::Screens(layout) => CommandDescriptor::radio(
                self.id(),
                layout.label(),
                "screens",
                view.focused_screens() == layout,
            ),
        };
        // A window whose controller failed to start has no host behind any
        // command; view/window-cosmetic commands disable with the rest.
        let mut descriptor = descriptor;
        descriptor.enabled = descriptor.enabled && started;
        descriptor
    }
}

#[derive(Clone, Copy)]
pub(in crate::lotus_window) enum SessionCommand {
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
        view: &LotusWindow,
        target: Option<&SessionTarget>,
    ) -> CommandDescriptor {
        // The target is already the captured row or the focused presentation; the
        // sidebar selection is a separate fact and must not disable either.
        let summary = target.and_then(|t| t.resolve(&view.sessions));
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
        let enabled = view.controller.is_some()
            && view.control
            && summary.is_some()
            && match self {
                Self::Run | Self::Reset => active && loaded,
                Self::Step => active && loaded && !playing,
                Self::Load => active,
                Self::Stop => true,
            };
        let mut d = CommandDescriptor::action(self.id(target).as_str(), label).enabled(enabled);
        match self {
            Self::Run => d = d.shortcut("space"),
            Self::Step => d = d.shortcut("."),
            Self::Load => d = d.needs_input(),
            Self::Reset | Self::Stop => d = d.destructive(),
        }
        d
    }
}

impl LotusWindow {
    pub(in crate::lotus_window) fn command_menus(&self) -> Vec<MenuModel> {
        let session = |command| MenuEntry::Command(self.session_command_id(command));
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
}
