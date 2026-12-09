//! Inspector panel catalog: stable ids, display order, group and icons.

use lotus_protocol::debug::DebugCommand;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
#[repr(usize)]
/// Inspector panel catalog.
pub enum Panel {
    #[default]
    /// CPU registers and disassembly.
    Cpu,
    /// Guest threads and processes.
    Threads,
    /// Breakpoints and their conditions.
    Breakpoints,
    /// Memory map and search.
    Memory,
    /// Worker and host settings.
    Settings,
    /// IPC events.
    Ipc,
    /// Worker log.
    Logs,
    /// GPU draws and captures.
    Gpu,
    /// Audio state.
    Audio,
    /// Saved snapshots.
    States,
    /// Event timeline.
    Timeline,
    /// Last command result.
    Result,
    /// Command palette.
    Commands,
    /// GDB server.
    Gdb,
    /// Build jobs and their logs.
    Builds,
}
impl Panel {
    /// Stable preference IDs (handbook 19); independent of display/order/index.
    pub fn id(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Threads => "threads",
            Self::Breakpoints => "breakpoints",
            Self::Memory => "memory",
            Self::Settings => "settings",
            Self::Ipc => "ipc",
            Self::Logs => "logs",
            Self::Gpu => "gpu",
            Self::Audio => "audio",
            Self::States => "states",
            Self::Timeline => "timeline",
            Self::Result => "result",
            Self::Commands => "commands",
            Self::Gdb => "gdb",
            Self::Builds => "builds",
        }
    }

    /// Panel with this stable preference ID.
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id)
    }
    /// Every panel, in index order.
    pub const ALL: [Self; 15] = [
        Self::Cpu,
        Self::Threads,
        Self::Breakpoints,
        Self::Memory,
        Self::Settings,
        Self::Ipc,
        Self::Logs,
        Self::Gpu,
        Self::Audio,
        Self::States,
        Self::Timeline,
        Self::Result,
        Self::Commands,
        Self::Gdb,
        Self::Builds,
    ];
    /// Order of the inspector's view pop-up: grouped as `group` lists them.
    /// Twelve views exceed a tab view's 2 to about 6 tabs, so the panel uses
    /// a pop-up menu at its top instead (HIG pp. 338, 341).
    pub const MENU: [Self; 15] = [
        Self::Cpu,
        Self::Threads,
        Self::Breakpoints,
        Self::Memory,
        Self::Gpu,
        Self::Audio,
        Self::Logs,
        Self::Ipc,
        Self::Timeline,
        Self::States,
        Self::Settings,
        Self::Result,
        Self::Commands,
        Self::Gdb,
        Self::Builds,
    ];
    /// Panel at an index; CPU when out of range.
    pub fn at(index: usize) -> Self {
        Self::ALL.get(index).copied().unwrap_or(Self::Cpu)
    }
    /// Name shown in the window.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU",
            Self::Threads => "Threads",
            Self::Breakpoints => "Breakpoints",
            Self::Memory => "Memory",
            Self::Settings => "Settings",
            Self::Ipc => "IPC",
            Self::Logs => "Logs",
            Self::Gpu => "GPU",
            Self::Audio => "Audio",
            Self::States => "Snapshots",
            Self::Timeline => "Timeline",
            Self::Result => "Result",
            Self::Commands => "Commands",
            Self::Gdb => "GDB",
            Self::Builds => "Builds",
        }
    }
    /// Destinations on the inspector rail, most used first; Ctrl+1..7 select them.
    /// Execution views lead, then memory, GPU, logs and snapshots.
    pub const RAIL: [Self; 7] = [
        Self::Cpu,
        Self::Breakpoints,
        Self::Threads,
        Self::Memory,
        Self::Gpu,
        Self::Logs,
        Self::States,
    ];
    /// The rest, behind the rail's overflow menu, grouped by `group`.
    pub const OVERFLOW: [Self; 8] = [
        Self::Ipc,
        Self::Timeline,
        Self::Audio,
        Self::Settings,
        Self::Commands,
        Self::Gdb,
        Self::Builds,
        Self::Result,
    ];
    /// Group heading in the view menu.
    pub fn group(self) -> &'static str {
        match self {
            Self::Cpu | Self::Threads | Self::Breakpoints => "EXECUTION",
            Self::Memory => "MEMORY",
            Self::Gpu | Self::Audio => "MEDIA",
            Self::Logs | Self::Ipc | Self::Timeline => "TRACE",
            Self::States | Self::Settings | Self::Result | Self::Builds => "SESSION",
            Self::Commands | Self::Gdb => "SESSION",
        }
    }
    /// Icon for the rail and menu.
    pub fn icon(self) -> crate::icons::Icon {
        use crate::icons::Icon;
        match self {
            Self::Cpu => Icon::Cpu,
            Self::Threads => Icon::Threads,
            Self::Breakpoints => Icon::Breakpoints,
            Self::Memory => Icon::Memory,
            Self::Settings => Icon::Settings,
            Self::Ipc => Icon::Ipc,
            Self::Logs => Icon::Logs,
            Self::Gpu => Icon::Gpu,
            Self::Audio => Icon::Audio,
            Self::States => Icon::Snapshots,
            Self::Timeline => Icon::Timeline,
            Self::Result => Icon::Result,
            Self::Commands => Icon::Result,
            Self::Gdb => Icon::Breakpoints,
            Self::Builds => Icon::Result,
        }
    }
    /// Next or previous panel in rail-then-overflow order (Ctrl+] / Ctrl+[).
    pub fn cycle(self, forward: bool) -> Self {
        let order: Vec<Self> = Self::RAIL.into_iter().chain(Self::OVERFLOW).collect();
        let here = order.iter().position(|p| *p == self).unwrap_or(0);
        let len = order.len();
        order[if forward {
            (here + 1) % len
        } else {
            (here + len - 1) % len
        }]
    }
    /// Refreshed on a cadence while shown. The others (settings, memory map) are fetched when
    /// the view, the session or the paused frame changes.
    pub fn live(self) -> bool {
        if matches!(self, Self::Commands | Self::Gdb) {
            return false;
        }
        !matches!(self, Self::Settings | Self::Memory | Self::Result)
    }
    /// The refresh command for this panel, if it has one.
    pub fn command(self, offset: u64) -> Option<DebugCommand> {
        Some(match self {
            Self::Cpu => DebugCommand::Registers { core: 0 },
            Self::Threads => DebugCommand::Threads,
            Self::Breakpoints => DebugCommand::Breakpoints,
            Self::Memory => DebugCommand::MemoryMap,
            Self::Settings => DebugCommand::SettingsList {
                offset: offset.try_into().ok()?,
                limit: 32,
            },
            Self::Ipc | Self::Timeline => DebugCommand::Events {
                after: offset,
                limit: 128,
            },
            Self::Logs => DebugCommand::Logs {
                after: offset,
                limit: 128,
            },
            Self::Gpu => DebugCommand::GpuDraws,
            Self::Audio => DebugCommand::DspInspect,
            Self::States => DebugCommand::Status,
            Self::Builds => DebugCommand::BuildStatus {
                job: None,
                log_from: 0,
            },
            Self::Result => return None,
            Self::Commands | Self::Gdb => return None,
        })
    }
}
