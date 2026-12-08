//! What a panel asks of the window. A panel owns no controller, no window
//! state and no other panel; it emits one of these and the window answers.
//! Each variant replaces a window method call a panel used to make:
//! `debug_command`/`dispatch_inspector_command` -> `Debug`,
//! `send` -> `Controller`, `sync_inspection_selection` -> `SelectInspection`,
//! `show_panel` -> `ShowPanel`, `open_trace` -> `OpenTrace`,
//! `self.error = …` -> `ReportError`.

use lotus_protocol::debug::DebugCommand as D;

use crate::desktop_controller::Command;
use crate::inspection::{InspectionSelection, Panel, SessionTarget};

/// One request from an inspector panel to its window.
pub(crate) enum InspectorIntent {
    /// A debugger command for a resolved session target.
    Debug {
        target: SessionTarget,
        panel: Panel,
        command: D,
    },
    /// A controller command that is not a debugger command (GDB, inspect,
    /// cancel): search, cancel a running debug request, preview a texture.
    Controller(Command),
    /// A change of the selected inspection page (F4).
    SelectInspection(InspectionSelection),
    /// A request to show another inspector view.
    ShowPanel(Panel),
    /// Open the event-trace file picker.
    OpenTrace,
    /// A user-visible error the panel cannot post itself.
    ReportError(String),
    /// A destructive debugger command. The window presents it through the
    /// modal confirmation sheet (D5) and only then runs it.
    Confirm { command: D },
    /// Jump to a hardware watchpoint address in the breakpoints view.
    SetWatchpoint { target: SessionTarget, address: u32 },
    /// Open a memory address in the sibling Memory panel.
    JumpToMemory { target: SessionTarget, address: u32 },
}
