//! What a panel asks of the window. A panel owns no controller, no window
//! state and no other panel; it emits one of these and the window answers.
//! Each variant replaces a window method call a panel used to make:
//! `debug_command`/`dispatch_inspector_command` -> `Debug`,
//! `send` -> `Controller`, `sync_inspection_selection` -> `SelectInspection`,
//! `show_panel` -> `ShowPanel`, `open_trace` -> `OpenTrace`,
//!
use lotus_protocol::debug::DebugCommand;

use crate::desktop_controller::Command;
use crate::inspection::{InspectionSelection, Panel, SessionTarget};

/// One request from an inspector panel to its window.
pub(crate) enum InspectorIntent {
    /// A debugger command for a resolved session target.
    Debug {
        target: SessionTarget,
        panel: Panel,
        command: DebugCommand,
    },
    /// A controller command that is not a debugger command (GDB, inspect,
    /// cancel): search, cancel a running debug request, preview a texture.
    Controller(Command),
    /// A debugger command the window must dispatch with confirmation
    /// (the old `dispatch_inspector_command` path).
    DebugConfirm {
        target: SessionTarget,
        panel: Panel,
        command: DebugCommand,
    },
    /// A change of the selected inspection page (F4).
    SelectInspection(InspectionSelection),
    /// A request to show another inspector view.
    ShowPanel(Panel),
    /// Open the event-trace file picker.
    OpenTrace,
    /// Change the inspection page through the pane's offset history.
    ChangeInspectionPage {
        target: SessionTarget,
        panel: Panel,
        offset: u64,
        next: Option<u64>,
    },
    /// Open the inspector utilities menu at this window point.
    OpenUtilities(gpui::Point<gpui::Pixels>),
    /// Jump to a hardware watchpoint address in the breakpoints view.
    SetWatchpoint { target: SessionTarget, address: u32 },
    /// Open a memory address in the sibling Memory panel.
    JumpToMemory { target: SessionTarget, address: u32 },
}
