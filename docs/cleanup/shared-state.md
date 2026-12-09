# Shared state: Rc, Arc, RefCell, Cell and Mutex (I5)

Scope: production fields in `crates/*/src`, cut at each file's `#[cfg(test)]`
module. Test fixtures and function parameters are not listed. Counts come from
field declarations grouped by owner type.

## Summary

| Crate | Arc | Mutex | Rc | RefCell |
|---|---|---|---|---|
| debugger | 4 | 1 | | |
| desktop | 172 | 12 | 12 | 2 |
| gdb | 7 | 1 | | |
| input | 8 | | | |
| mcp | 6 | | | |
| session | 27 | 48 | | |

## `Rc`, `RefCell` and `Cell`

Every production one is on the GPUI UI thread. `Weak` is the console view's
back reference to the map its provider owns.

| Field | File | Shared with | Reason |
|---|---|---|---|
| `ConsoleProvider.views`, `ConsoleView.views`, `WorkspacePane.views` | `workspace_pane/console.rs`, `console_view.rs`, `workspace_pane.rs` | pane, provider, console views | framework: the `ViewProvider` cannot borrow the pane while rendering |
| `OpenContent.provider`, `.open_state`, `.trace_state`, panel `state` | `lotus_window/open_content.rs` | file panel and its two state stores | framework: the panel takes `Rc<StdFsProvider>` and `Rc<dyn PanelStateStore>` |
| `AssetPanelStore.state`, `SettingsWindow.panel` | `settings_window/assets.rs`, `settings_window.rs` | asset panel and its store | framework: same file-panel API |
| `LotusApp.shutdown`, `QuitCoordinatorGlobal.0`, `ShutdownGlobal.0` | `lotus_app.rs`, `shutdown.rs` | app delegate, quit coordinator, quit guard | framework: GPUI globals and the delegate need `'static` shared ownership |
| `ConsoleView.touch` | `workspace_pane/console_view.rs` | paint callback and click handler | `'static` paint closure writes the drawn rect the handler reads; `TouchTransform` is `Copy`, so `Rc<Cell<_>>` |
| `WorkspacePane.split_held`, `.resolved_sent` | `workspace_pane/workspace_pane.rs` | one pane entity | UI-thread interior mutability for values set during render |

`Rc<Cell<i32>>` in `settings_window/bindings.rs` and the `Rc<RefCell<...>>`
slots in `shutdown.rs`, `palette_tests.rs` and `gpu_capture.rs` are test-only.

## `Arc` and `Mutex`

`Arc` owners are the services, handles and snapshots shared by the UI,
controller and worker threads; `Mutex` fields are the locks inside them.
Owner lists are `Owner (fields)`.

**debugger** (`Arc` 4, `Mutex` 1) — shared with the loader and debug
consumers: `ElfImage (2)`, `ImageSections (1)`, `Symbols (1)`,
`Symbols (1)`.

**desktop** (`Arc` 172, `Mutex` 12) — shared between the UI thread, the
controller thread and its pollers:
`Assembled (11)`, `AudioFocusFollower (1)`, `BreakpointSettings (1)`,
`CommandExecutor (11)`, `CommandInputs (1)`, `CommandPalette (2)`,
`ConsoleData (1)`, `ControllerHandle (10)`, `Controllers (4)`,
`DebugImage (1)`, `DebugRequest (1)`, `DebugStatus (2)`,
`DesktopController (12)`, `Editor (2)`, `Endpoint (4)`, `HostFacts (2)`,
`HostView (3)`, `InputRouting (1)`, `InspectRequest (2)`, `Inspection (4)`,
`InspectionSnapshot (1)`, `InspectorInput (4)`, `InspectorKeys (1)`,
`InspectorPane (2)`, `InspectorPoller (8)`, `InvestigationWindow (3)`,
`LayoutStatus (1)`, `LoopShared (11)`, `NavigationInput (2)`, `Opened (1)`,
`OperationSlots (2)`, `Panel (3)`, `PanelInput (2)`, `Presence (1)`,
`PreviewScheduler (5)`, `RecordTestWindow (2)`, `RootInputs (1)`,
`RowContext (1)`, `ScreenSpike (1)`, `SettingsWindow (2)`, `Shutdown (1)`,
`ShutdownSignal (3)`, `ShutdownState (2)`, `StartChannels (20)`,
`StatusModel (1)`, `StatusTicker (10)`, `Update (5)`; `Mutex`:
`InputRouting (4)`, `InspectRequest (5)`, `Shared (2)`, `UiMetrics (1)`.

**gdb** (`Arc` 7, `Mutex` 1) — shared by the GDB listener and session
tasks: `Failure (1)`, `Lifetime (2)`, `Manager (1)`, `Registry (1)`,
`Server (2)`, `Manager (1)`.

**input** (`Arc` 8) — shared by the input thread and the UI:
`ControllerService (4)`, `Router (2)`, `Worker (2)`.

**mcp** (`Arc` 6) — shared by MCP server tasks: `LotusServer (6)`.

**session** (`Arc` 27, `Mutex` 48) — shared by the supervisor, worker tasks
and the host: `Affected (1)`, `AssetService (3)`, `Builds (1)`,
`Containment (7)`, `ControlledWorker (2)`, `Guest (1)`, `NativeSession (1)`,
`Registry (1)`, `SessionHandle (2)`, `SessionHandleInput (2)`, `Started (1)`,
`Supervisor (2)`, `SymbolSlot (1)`, `Telemetry (2)`; `Mutex`:
`AssetCatalog (1)`, `AssetIndex (4)`, `AssetService (1)`, `Budgets (1)`,
`Builds (1)`, `GuestMemory (1)`, `Job (3)`, `PresentationFocus (3)`,
`Presented (2)`, `ProcessGroup (1)`, `RootOwnership (1)`,
`SessionHandle (11)`, `SessionRegistry (1)`, `SettingsService (1)`,
`SettingsStore (1)`, `SourceBreakpoints (10)`, `Supervisor (2)`, `View (1)`,
`WorkspaceAuthority (2)`.

## Exceptions

`xtask/exceptions.toml` carries one GSG entry per framework-forced share:
`ConsoleViews`, `HostView` and `OpenContent`, plus `LotusApp`,
`ShutdownGlobal`, `SettingsWindow` and `AssetPanelStore` added here.
