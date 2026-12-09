# Ownership

Decisions about which component owns which invariant, recorded where
the state-owner map would otherwise be ambiguous. Newest first.

Every section names the owner's file, state, invariants, inputs, outputs
and kind (Phase 0.3 step 2). A path marked `(planned)` does not exist yet;
task H0's link check (`cargo xtask check`, rule H06) resolves it against the
real module tree, so a typo in a future file's name fails the commit that
writes it. Remove the marker in the commit that creates the file.

Module naming uses the inception layout from the plan's Phase H preamble:
a parent named after its type holds `mod` lines and re-exports, and the type
lives in `<parent>/<parent>.rs`. A3 turns `clippy::module_inception` off
for exactly this layout.

Numbers are measured at `46f7244`'s successor at phase G
(`cargo xtask structure --report`) unless a line is cited.

## Target: state owners of `LotusWindow`

`LotusWindow` holds 66 stateful fields and 182 methods across 18 impl
blocks (S04, measured at phase G). Phase H moves each group below onto an
owner with a narrow input. The root keeps composition only.

| Field(s) | Owner (file) | Kind |
|---|---|---|
| `command_palettes`, `gdb_panel`, `gpu_capture`, `registers`, `inspection`, `debug_request`, `debug_history`, `snapshot_forms`, `timeline_forms`, `kernel_panels`, `toggled_debug_details`, `inspection_panel`, `inspector_state`, `memory_panels`, `cpu_forms`, `breakpoint_panels`, `surface_image`, `surface_target`, `Selection::inspected` | `InspectorPane` (`crates/desktop/src/inspector/inspector_pane/inspector_pane.rs`) | `Entity` |
| `workspace_bridge`, `tiled`, `_tiled_events`, `tiled_stale`, `consoles`, `tiles`, `split_held`, `tile_over_sidebar`, `console_visibility`, `visibility_measured`, `cancel_active_drag`, `workspace_rejection_seen`, `resolved_sent`, `zoom`, `input` | `WorkspacePane` (`crates/desktop/src/workspace_pane/workspace_pane.rs`) | `Entity` |
| `workspace` (duplicate snapshot) | deleted; callers read `WorkspaceBinding::acknowledged()` | — |
| `shared_sources`, `navigation`, `source_branches`, `source_context`, `Selection::selected` | `NavigationPane` (`crates/desktop/src/navigation_pane/navigation_pane.rs`) | `Entity` |
| `shared_plan`, `shared_plan_key`, `overlay_width`, `overlay_drag`, `recent`, `drag`, `Selection::inspect_tile` | `ShellLayout` (`crates/desktop/src/lotus_window/shell_layout.rs`) | plain struct |
| `error`, `dismissed_error`, `mcp`, `pending`, `waiting`, `artifacts`, `gauges_expanded`, `startup_error` | `StatusModel` (`crates/desktop/src/lotus_window/status_model.rs`) | plain struct |
| `sessions`, `cards`, `assets`, `max_sessions`, `control`, `controllers` | `HostView` (`crates/desktop/src/lotus_window/host_view.rs`) | plain data, `Arc<HostView>` |
| `modals` | `OpenContent` (`crates/desktop/src/lotus_window/open_content.rs`) | plain struct |
| `shared_commands` | `SharedCommands` (stays in place); descriptors read `CommandInputs`, not `&LotusWindow` | plain struct |
| `focus`, `window_handle`, `controller`, `preferences`, `_scale_observation` | `LotusWindow` (composition root) | — |

`selection.rs` disappears: its three fields belong to three owners. Grouping
them by "things about which session" is not an invariant.

The root ends at 13 fields: `focus`, `window_handle`, `controller`, `host`,
`preferences`, `commands`, `navigation`, `workspace`, `inspector`, `shell`,
`status`, `open_content`, `_subscriptions`.

## Records the last task writes

The "measured" line under each section from H5 on is filled in by that
task's last commit, with `cargo xtask structure --report` numbers pasted
verbatim.

## H2: `WorkspacePane`

`WorkspacePane` (`crates/desktop/src/workspace_pane/workspace_pane.rs`;
parent `workspace_pane.rs` holds child mods and re-exports) is an
`Entity`. It owns the mounted tiled workspace, the console entities,
guest input and the workspace gesture state. Measured after H2:
7 fields; method clusters live as free functions in sibling modules
(`sync.rs`, `gestures.rs`, `publish.rs`, `routing.rs`) so the inherent
impl stays at the 30-method cap. `LotusWindow` drops 52 fields / 129
methods to 38 / 101 at this step (report counts include test-only
accessors); H3-H5 take it to the 16/30 targets.

State: `bridge` (the `workspace_bridge` authority), `mounted`
(widget + subscription + stale/cancel flags), `console_set`
(`Rc<RefCell<ConsoleViews>>`, tiles, measured visibility,
sidebar-hover flag), `gesture` (split-held plan, rejection sequence,
last resolved sent), `zoom`, `guest` (`GuestInput`), and the pushed
`WorkspaceInput`.

Invariants unchanged from the plan: install-then-reconcile-then-stop-drag
on acknowledgement; revision-only application (F1); visibility events
filtered by stable `ViewInstanceId`; guest input belongs to the console
it was pressed on; framework drag state is never mutated with a commit
pending.

Inputs: `WorkspaceInput { controller, sessions, controllers, control,
selected, inspected, inspecting_tile, inspector_open }`, pushed by the
root from poll (and again at render staging so detached previews stage
identically), plus `apply_snapshot`/`apply_previews` for the published
workspace and frames.

Outputs: `WorkspaceIntent` (`workspace_pane/workspace_intent.rs`):
`Controller(Command)`, `VisibleSessions(Vec<String>)`,
`ToggleTileInspector(String)`, `ReportError(String)`,
`FocusedConsoleChanged(Option<String>)`. Guest-input publishing stays
direct through the pushed controller handle (the D4 key path cannot
round-trip an intent per keystroke). The planned `PreviewVisible`
variant is omitted: preview visibility is a window-visibility fact the
root already publishes to the controller, and the pane has no
independent knowledge to contribute.

Exception, `exceptions.toml`, GSG §Avoid `Rc` and `Arc`: `ConsoleViews`
stays `Rc<RefCell<_>>` because the framework's `ViewProvider` cannot
borrow the pane while it renders
(`silvestris:crates/silvestris-tiling/src/provider.rs:82`).

Takes over: the `WorkspacePane` rows of the root table (the duplicate
`LotusWindow::workspace` snapshot is deleted; callers read
`acknowledged()`), `lotus_window/input.rs` (renamed `GuestInput` in
`guest_input.rs`), and `console.rs`/`console_policy.rs`/`targeting.rs`
moved under `workspace_pane/` (`ConsoleView` split to
`console_view.rs`). `ConsoleView.parent` is now
`WeakEntity<WorkspacePane>`.

## H1: inspector panels and `InspectorPane`

`InspectorPane` (`crates/desktop/src/inspector/inspector_pane/inspector_pane.rs`;
parent `inspector_pane.rs` holds the child mods and re-exports) is an
`Entity`. It owns the shared reply state and the ten panel entities
(grouped in `Panels`); each inner panel is its own `Entity` holding only
its per-target form state. Measured after H1: 13 fields, 30 production
methods (the `cargo xtask structure --report` count also lists the
`#[cfg(test)]` accessors). `LotusWindow` drops 66 fields / 182 methods to
52 / 129 at this step; H4/H5 take it to the 16/30 targets.

State (pane): `tab: Panel`, `inspector_state: InspectorState`, `inspection:
Option<InspectionSnapshot>`, `debug_request`, `debug_history: Arc<VecDeque<_>>`,
`registers`, `toggled_debug_details`, `surface_image`, `surface_target`,
`inspected: String` (published target), `panels: PanelEntities`.

Invariants:

- A delayed result for target A never paints into target B: every snapshot
  is checked against the target and its creation/epoch at the pane boundary.
- A replaced `surface_image` is released with `cx.drop_image` exactly once.
- The inspected target follows the controller's published target, not the
  sidebar selection.

Inputs: the pane takes `InspectorInput` (target, effective/inspected,
sessions, control, registers, history, background snapshot, assets, GDB
status/feedback, controller handle) pushed from the root's poll after the
selection is published. Panels take `PanelInput { target, control:
ControlState, sessions: Arc<[SessionSummary]>, history }` from the pane.

Outputs: `InspectorIntent` (`inspector/inspector_intent.rs`): `Debug`,
`DebugConfirm`, `Controller(Command)`, `SelectInspection`,
`ChangeInspectionPage`, `ShowPanel`, `OpenUtilities(Point)`, `OpenTrace`,
`SetWatchpoint`, `JumpToMemory`. The pane emits `InspectorPaneIntent::Reveal`
when a panel gesture asks the window to open it. (The planned
`ReportError`/`Confirm` variants were removed as dead code: nothing
constructs them.)

Panel leaves (each `crates/desktop/src/inspector/<x>_panel.rs`): builds,
gdb, snapshots, kernel (+ `kernel_view.rs` model), event timeline, memory
(+ `memory_search.rs`), GPU capture, breakpoints (+ `breakpoints_form.rs`),
CPU, command palette. Panel state is its form map only; a panel reads
another panel's data only through `PanelInput`. Pure `*_view_model`
functions beside some panels are tested without a window.

Takes over: the 18 inspector fields of the root table, the 12 panel impl
blocks (756 + 531 + 515 + 503 + 483 + 433 + 428 + 418 + 274 + 270 + 187 + 124
lines), and the pane methods `debug_details_visible`, `choose_inspection`,
`persist_inspection_panel`, `inspection_offset`, `cpu_query`,
`sync_inspection_selection`, `change_inspection_page`, `set_inspection`,
`retain_current_inspection`, `inspection_target`, `panel_history`,
`reply_data`, `inspector_action`, `inspector_control`, `show_panel`.

## H3: `NavigationPane`

`NavigationPane` (`crates/desktop/src/navigation_pane/navigation_pane.rs`;
parent `navigation_pane.rs` holds child mods and re-exports) is an
`Entity`. Measured after H3: 6 fields. `LotusWindow` drops from
38 fields / 101 methods to 31 / 96 (report counts include test-only
accessors); H4/H5 take it to the 16/30 targets.

State: `source_list: Entity<SourceList>`, `rows: Navigation`,
`branches: BTreeSet<String>`, `selected: String`, `context:
SourceContext`, plus the pushed `NavigationInput`.

Decision (H3 instruction 2): `crate::navigation::Navigation` stays as
the pure row builder in its own file; `NavigationPane` owns the
instance. Its invariant is a pure projection from cards+summaries with
no window state, so there is nothing to merge beyond ownership.

`SourceContext { revision: u64, control: bool, selected: String }`
(`navigation_pane/source_context.rs`) replaces the `(u64, bool, String)`
tuple. The middle field is the host control bool the old comparison
actually compared (not a controllers-changed flag).

Invariants unchanged: selection survives a rescale by stable row id; a
row action keeps its captured `SessionTarget`; the sidebar highlights
exactly the presented session.

Inputs: `NavigationInput { sessions, cards, controllers, control,
revision, drag_views, widget_revision, tile_ops, sidebar_hover }`,
pushed by the root from poll and at render staging (after workspace
staging allocates view ids, so row drags exist on the first frame).

Outputs: `NavigationIntent` (`navigation_pane/navigation_intent.rs`):
`Select`, `RowCommand { target, command }`, `OpenSettings`,
`StartCard`, `Fork`, `Tile`, `BeginRowGesture`, `FinishRowGesture`,
`SidebarHover`, `ReturnTileToSidebar`, `OpenRowMenu`. The last six
extend the plan's list where the old root code needed a channel
(tile ops, row-drag gestures, sidebar hover, menu opening); the pane
never holds a `WeakEntity<WorkspacePane>`.

Takes over: `shared_sources`, `navigation`, `source_branches`,
`source_context`, `Selection::selected` (Selection keeps `inspected`
and `inspect_tile`), and `shared_navigation.rs`'s impl block (the file
retains the root-side row-menu opener and the mounted tests).
`render_sidebar`'s frame (width, new-session button, controllers
section) stays root-side as shell composition; the pane owns the list
element and the drop-target wrapper. `session_name` moved to
`session_tree.rs` as specified.

## H4: `ShellLayout`, `StatusModel`, `HostView`, `OpenContent`, `CommandInputs`

`ShellLayout` (`crates/desktop/src/lotus_window/shell_layout.rs`) is a
plain struct. State: `measured: Option<MeasuredPlan>` where `MeasuredPlan
{ key: PlanKey, plan: ShellPlan }` and `PlanKey { scale_revision: u64,
viewport_width_bits: u32 }`; `overlay_width`; `overlay_drag`; `recent`;
`drag`; `inspect_tile` (moved from `Selection`, which now holds only the
published inspector target). Invariants: the measured plan is reused only
while its key matches; a divider drag persists the baseline width computed
by `baseline_length` (`9618fe3`) — `drag_to` returns `ShellChange::Live`
(applied via `set_pane` as before) and `end_drag` returns
`ShellChange::Persist` with the last computed baseline state, which the
root applies on release (extra private field `last_drag_state` carries it).
Inputs: `&ShellInputs` (scale revision, viewport width, sidebar/inspector
preferences). Outputs: `Plan` from `plan`/`record`; `ShellChange` from
drags. Deviations from the plan, recorded: Silvestris still measures
during its layout pass, so `record` stores the drawn plan from the
`Shell::measured` callback (through `owner.update`, no `Cell`) and
`plan` consults it; `toggle_tile_inspector`/`reveal_inspector` return the
next target / a `Reveal` decision and the root applies `send`/`set_pane`,
since S17 forbids naming `LotusWindow` here. `overlay_width`/`overlay_drag`
have no writer that sets `overlay_drag` true today (pre-existing); the
fields and `drag_overlay` are preserved as specified.

`StatusModel` (`crates/desktop/src/lotus_window/status_model.rs`) is a
plain struct. State: `error`, `dismissed_error`, `mcp`, `pending`,
`waiting`, `artifacts`, `gauges_expanded`, `startup_error`. Invariants: a
dismissed error stays dismissed until the next distinct error (`visible_error`
is `None` while the current error equals the dismissed one). Inputs:
`&Update` (`apply` copies the poll fields; poll's changed-computation reads
the fields before `apply`, in the same order as before). Outputs: errors via
`report_error`/`dismiss_error`, the bottom bar from `render`. Deviations
from the plan signature, recorded: `render` also takes the focused summary
borrow, a `toggle_details` callback and returns `BottomBar` (the type
`shared_status::status` already returned), because the bar's details toggle
mutates the window and S17 forbids naming `LotusWindow` in this file; the
root builds the callback in `render_shared_window`. `status_value` moved
here from `shared_shell.rs` as specified. `shared_status.rs` is deleted.
`Startup error` seeds both `error` and `startup_error` in `StatusModel::new`.

`HostView` (`crates/desktop/src/lotus_window/host_view.rs`) is immutable
data built once per update: `sessions`, `cards`, `assets`, `connected`
(added for the status bar's host label; the plan's field list predates it),
`control`, `controllers`. Invariant: its fields never change after
construction; each update builds a new one. It is shared as `Arc<HostView>`
(exception, GSG §Avoid `Rc` and `Arc`: one read-only `Arc` per update). List
fields are `Arc<[T]>` (clippy `rc_buffer`); the root keeps `Arc<Vec<...>>`
fields until H5, so `refresh_host` copies each list once per poll, and the
poll's card-change check compares contents instead of `Arc` identity.
`max_sessions` returns to `HostView` in H5 with its readers.

`OpenContent` (`crates/desktop/src/lotus_window/open_content.rs`) is a
plain struct holding the file provider and both panels' resumed state
(open content and trace open; `modal.rs` is deleted, `ConfirmationAction`
moved to `shared_commands/dispatch.rs`, its only user). Invariant: a modal
Open result is re-resolved against the current session before it dispatches
`Load` — that re-resolution and the trace panel's choose+send stay in the
root's `open_file`/`open_trace` adapters (S17 forbids naming `LotusWindow`
here); `OpenContent` owns panel construction and `run_modal` and returns
the chosen path through an `on_finish` callback. Panel-state stores write
through `WeakEntity<DesktopPreferences>` plus a root-built notify
callback (a preferences write alone does not repaint the window), which
also keeps `LotusWindow` unnamed here. `Rc` fields carry a GSG exception:
the framework takes `Rc<dyn PanelStateStore>`
(silvestris-files/src/file_panel/open.rs:135 at cb3fd8a).

`CommandInputs`
(`crates/desktop/src/lotus_window/shared_commands/command_inputs.rs`) is
built once per sync by `LotusWindow::command_inputs` (in `scope.rs`) from
the `HostView` (`started`/`control`/`sessions`), preference values
(`sessions_open`/`inspector_open`), the workspace pane (`zoom`,
`focused_screens` via its focused target, `in_split`) and the inspector
pane's tab. The six booleans pack into a `CommandFacts` bitflags word
(clippy `max-struct-bools`). `GlobalCommand::descriptor` and
`SessionCommand::descriptor` take `&CommandInputs` instead of
`&LotusWindow`; `focused_descriptor` takes the inputs plus the focused
target the sync already resolved. `route_global`/`route_session` in
`routing.rs` are pure mappings to `RootAction`; `invoke_global`/
`invoke_session` in `dispatch.rs` became descriptor gate + release input
+ apply, preserving the old guard order (an unresolvable session target
returns before input is released). Exhaustive routing tests cover every
`GlobalCommand::ALL` and `SessionCommand` variant. `LotusWindow` is at
24 fields after H4; the ≤16 target lands in H5 with the reducer (which
deletes the retained root host fields) and the single `_subscriptions`
vec.

## H5: the root and the reducer

`LotusWindow` (`crates/desktop/src/lotus_window/lotus_window.rs`) is the
composition root: 15 fields, 15 inherent methods, no `impl LotusWindow`
outside its owner file (S01/S02/S04/S17 clean for it; xtask S17 exempts
the inception parent `lotus_window.rs`, which keeps only mod lines and
re-exports — a recorded deviation from "only mod lines and pub use",
following the `workspace_pane.rs` precedent, because descendants import
helpers through the parent). It creates the children
(`create_children`/`subscribe_children`/`install_window_hooks` free
functions, each under 80 lines, original creation order preserved),
subscribes to their intents (every intent handler is one `match` over
free functions; variant callees are at most ~28 lines), and applies each
`Update` (`apply_update`, 57 lines: controllers refresh, changed
computation, host facts, activation, preference saves, child inputs,
previews, in that order). Fields are `pub(super)` and cross-module
methods `pub(super)`/`pub(crate)` as the inception layout requires —
sibling modules can no longer see private items. Retained host fields
are deleted; children read the `HostView` snapshot built per poll.
Deviations from the plan signature, recorded: `apply_update` takes
`&mut Update` plus the preview-visibility fact instead of a `Window`
(the wake loop has none; preview extraction mutates the locked map),
and `poll` remains as the thin locking wrapper the wake loop calls.
All five child subscriptions live in one `_subscriptions` Vec held for
the window's lifetime; blur-release behaviour is covered by the
existing keymap guest-key tests.

## H6: controller loops

`Loops` (21 fields at deletion, `impl`ed in desktop_controller.rs, commands.rs
and debug.rs) is deleted. Five loop structs in
`crates/desktop/src/desktop_controller/` own the controller thread:

| Struct | Fields |
|---|---|
| `AudioFocusFollower` (`audio_focus_follower.rs`) | `host`, `selected` (watch receiver), `slots` |
| `PreviewScheduler` (`preview_scheduler.rs`) | `host`, `preview_visible`, `published`, `visible`, `preview_sequence`, `slots`, `window_updates` |
| `InspectorPoller` (`inspector_poller.rs`) | `host`, `published`, `window_updates`, `preview_visible`, `inspected` (watch receiver), `inspection_selection` (watch receiver), `generation`, `active_debug`, `inspector`, `slots` |
| `CommandExecutor` (`command_executor.rs`) | `host`, `gdb`, `published`, `window_updates`, `preview_visible`, `pending`, `result_generation`, `debug_sequence`, `active_debug`, `reveal`, `inspection_selection` (watch receiver clone) |
| `StatusTicker` (`status_ticker.rs`) | `shared` (`LoopShared`), `gdb`, `controllers`, `presence`, `active_debug`, `shutdown` (`ShutdownState` bundle), `activation`, `pending`, `selected`/`inspected` (watch senders), `reveal`, `generation`, `preview_sequence`, `ui` |

`StatusTicker` embeds the shared-handle bundle and a shutdown bundle to stay
at 14 fields (S04 cap 16). `LoopShared` (`host`, `published`,
`window_updates`, `preview_visible`, `visible`, `slots`) is the pre-existing
construction grouping for the background loops, not a new context type.

Shared handles and their sharers: `host` and `published` — ticker (via
`LoopShared`), executor, scheduler, poller (and the `DesktopController`
handle); `window_updates` sender — ticker (via `LoopShared`), executor,
scheduler, poller (receivers: `DesktopController`, detached controller);
`preview_visible` — ticker (via `LoopShared`), executor, scheduler, poller,
`DesktopController`; `visible` — scheduler, `DesktopController`;
`slots` — ticker (via `LoopShared`), follower, scheduler, poller;
`pending` — ticker, executor; `active_debug` — ticker, executor, poller;
`debug_sequence` and `result_generation` — executor only; `generation` —
ticker, poller; `preview_sequence` — ticker, scheduler; `reveal` — ticker,
executor; `selected` — ticker sends, follower receives; `inspected` —
ticker sends, poller receives; `inspection_selection` — poller and executor
(cloned receivers); `activation` — ticker only; shutdown flag and completion
— ticker bundle plus `DesktopController` clones; `gdb` — ticker, executor,
`DesktopController`; `inspector` flag — poller, `DesktopController`.

Deviations from the H6 instructions, recorded: (1) `CommandExecutor` has no
`run(self, shutdown)`; the ticker drains the queue each tick because the
executor is cloned into a spawned task per operation and
`mpsc::Receiver` is not `Clone`, so the receiver stays with the ticker.
(2) `InspectorPoller::run` and `StatusTicker::run` keep their whole loop
bodies (S03-baselined at 181 and 177 lines) instead of splitting to 60-line
`run` methods; the ticker's tick locals (`catalog_at`, `content_names`,
metrics times) would become fields. (3) The parent `desktop_controller.rs`
keeps its import block because leaves import through `super::` (the H5
precedent); every type nonetheless lives in the leaf named after it, and
`DesktopController` uses inception layout. (4) `tick()` lives in `update.rs`
so poller, scheduler and ticker share one interval helper.

Lock order, written in `desktop_controller/desktop_controller.rs`'s module
doc: `published` before `active_debug`, and `slots.metrics` before
`slots.in_flight`, are the only pairs held together; `operation::lock`
asserts no re-entry and no inverted order per thread in debug builds
(learned ordering set, guard type `HeldLock`).

## H7: `Supervisor` and its owners

`Supervisor` (`crates/session/src/supervisor/supervisor.rs`, planned) stays
one file at 16 fields or fewer and 40 methods or fewer (facade exception,
`exceptions.toml`, GSG §Apply API design rules in context). Eight owners, one
per commit:

| Owner (file) | Fields | Notes |
|---|---|---|
| `SessionRegistry` (`crates/session/src/supervisor/registry.rs`) | `registry` | `handle`, `sessions`, `summary`, reservations |
| `WorkspaceAuthority` (`crates/session/src/supervisor/workspace_authority.rs`, planned) | `workspace`, `workspace_resolved`, `workspace_available` | documents registry → workspace lock order |
| `SettingsService` (`crates/session/src/supervisor/settings_service.rs`, planned) | `settings`, `settings_edits`, `settings_revision` | everything in `settings_dispatch.rs` |
| `PresentationFocus` (`crates/session/src/supervisor/presentation_focus.rs`, planned) | `focus_request`, `audio_focus`, `focused` | focus and audio focus |
| `RootOwnership` (`crates/session/src/supervisor/root_ownership.rs`, planned) | `ownership`, `ownership_path` | `release_root`, `owns_root` |
| `AssetService` (`crates/session/src/supervisor/asset_service.rs`, planned) | `catalog`, `asset_index` | approvals, refresh, resolve |
| `ProfileComparison` (`crates/session/src/supervisor/profile_comparison.rs`, planned) | — | `experiments.rs` |
| `RecordingService` (`crates/session/src/supervisor/recording_service.rs`, planned) | — | `recording.rs` |

Debug dispatch moves to `crates/session/src/debug_router/` (planned) with an
exhaustive `classify()` and one handler per route. `Supervisor::debug_inner`
shrinks to at most 60 lines and applies preconditions in this fixed order:
scoped-target check, closed/inactive check, pause, required feature, scan
generation. The order test is mandatory because a reordering changes which
error a client sees.

## H8: `SettingsWindow`

`SettingsWindow` (`crates/desktop/src/settings_window/settings_window.rs`)
stops naming `LotusWindow` in production code; the one remaining mention is
a test-only downcast in `settings_window/shared.rs` (S17 exempts test code).
It holds `preferences: Entity<DesktopPreferences>` and reads and writes
desktop values through `DesktopPreferences` (`value`/`set_value`,
`theme_id`/`set_theme`, `set_window_control_side`, the typed
`settings_bounds` field). The root observes the preferences entity and
diffs a `PreferenceSnapshot` to apply inspector-pane and Discord-presence
effects exactly once, wherever the write came from; `mutate` notifies
observers on change. MCP text and the presence snapshot are pushed in
`RootStatus` (`set_mcp_status` / `update_open_status` from the root poll);
the input-routing handle is passed at open in `RootInputs` and refreshed on
reopen. It emits `SettingsEvent::Closed` on all three close paths. Report
state (`report`, `report_error`, `generation`, `cards`, `presets`) sits in
`ReportState` with the stale-report guard
(`a_late_report_for_the_previous_target_is_dropped` passes); assets and the
control-side channel are grouped likewise. `form_row` dispatches by
descriptor kind to `preset_row`, `bool_row`, `enum_row`, `number_row`,
`text_row` (free functions in `editors.rs` taking descriptor, value and
enabled state) and `binding_row` (`bindings.rs`, formerly `render_binding`);
there is no path kind in `lotus-settings`. The scale section stays unmounted
for card targets (`the_scale_section_is_not_mounted_for_a_card_target`
passes). 16 fields; the parent `settings_window.rs` holds only declarations
and re-exports.

Deviation from instruction 5: S17 and S01 still list `SettingsWindow` in
the eight pane files, whose `impl SettingsWindow` blocks name the type.
Zeroing them would require converting every pane into a separate
intent-emitting entity, which the LotusWindow decomposition (H1–H5) also
did not do: `LotusWindow` remains baselined in ten files. The entries stay
explicit in `xtask/baseline.toml` rather than being hidden.


## H9: `lotus-debugger::variables`

Leaves import from their real module (`std::collections::BTreeMap`,
`serde_json::Value`, `gimli::…`, or a sibling leaf by path); the four
`pub(crate) use …::*` glob imports are deleted. `variables.rs` keeps `mod`
declarations and re-exports only. `Symbols::inspect` is now
`VariableInspector<'a> { symbols: &'a Symbols }` in `variable_inspector.rs`,
with frame listing in the free functions `describe_frame` and
`listed_frames`; the session caller was updated in the same commit.
`pub(crate)` falls from 116 to 3: `Debug`, `Debug::parse` and their
re-export, all used by `crate::symbols` (`symbols.rs:34` field,
`symbols.rs:158` construction). Leaf-local items are private; items shared
between leaves are `pub(super)`, visible only inside the variables tree.

The former `Cx::node` is the free function `node` in the new leaf
`node.rs`, dispatching on `Shape` to one function per DWARF tag family
(`bits_node`, `base_node`, `enum_node`, `pointer_node`, `composite_node`,
`array_node`). Free functions rather than `Cx` methods: `Cx` inherent
impls already live in two files (S01 baselined), and a third would be a new
baseline entry. The `MAX_*` budget constants live in `dwarf.rs` and keep
their check points; `corrupt_type_chains_are_bounded` passes unchanged.
The five production `unwrap`s are `expect`s naming the proven invariant
(one lexical-block arm was restructured instead).

Tests: `cargo test -p lotus-debugger` passes 8. The planned synthetic
per-branch `node` tests were not built: the `gimli::write` feature is not
enabled (`crates/debugger/Cargo.toml`), and JSON rendering needs a bound
image plus guest memory. Instead, `scalar_shapes_resolve` and
`composite_and_array_shapes_resolve` (hand-assembled DWARF over the shared
`synthetic_debug` builder, executed) pin every `Shape` variant `node`
dispatches on — base, enum, composite with members, array, function, void;
pointer was already covered by the corrupt-chains test. The depth-8 and
depth-9 `record.ring` fixture cases from `decomposition.md:103` are not
executed: there is no J1 fixture or `LOTUS_*` environment here
(`tests/fixtures/` holds only a README) and J1 is Phase J work, outside
Phase H. They remain for J1, as `decomposition.md:105` already recorded.

## H10: remaining non-leaf modules

As built, `78d5cb4` through `449f666`. S02 (`xtask/src/structure/s02.rs`)
allows a module file that declares child modules to hold only `mod`, `use`,
`const` and `type` declarations. The baseline held 66 S02 entries before this
phase and holds none now; the report shows no S02 findings.

The four planned modules:

- `shared_commands` (`crates/desktop/src/lotus_window/shared_commands.rs`):
  the root keeps its doc comment, `mod` declarations and re-exports. The
  planned `scope.rs` rename to `session_command_id.rs` did not happen; the
  residue split into `descriptors.rs` (stable ids, `SessionCommand` and
  descriptor assembly; `session_command_id` is re-exported from there) and
  `intents.rs` (workspace and inspector intent application), beside the
  `dispatch`, `routing` and `command_inputs` handler leaves (`da2404a`).
- `native_session` (`crates/session/src/native_session.rs`): leaves `frame`
  (frame leases and input state), `path` (worker executable path
  normalization), `preview` (acquisition and metrics), `profile` (bootstrap
  profile, Vulkan admission, software fallback) and `native_session`
  (`NativeSession`, `RUN_BUDGET`, `worker_hash`); the root re-exports
  (`3a77b37`).
- `inspection` (`crates/desktop/src/inspection.rs`, desktop crate, not the
  debugger): the six domain leaves `target`, `panel`, `state`, `decode`,
  `gpu` and `trace` came from the earlier model split `a63e9c5`; H10 added
  `inspection_snapshot`, holding `InspectionSnapshot` (`78d5cb4`).
- MCP server (`crates/mcp/src/server.rs`): leaves `workspace`,
  `investigations`, `resources` and `lotus_server`. The rmcp `#[tool_router]`
  impl stays whole in the `lotus_server` leaf and delegates to the other
  three, as planned (`449f666`).

The same treatment extended past the plan where S02 demanded it: the session
lib into `session`, `session_config`, `session_id`, `session_manager` and
`session_state` leaves (`7384121`), the debugger lib into `breakpoint`,
`memory_read_request` and `state_snapshot` (`dcba667`), protocol version and
capabilities (`02c9e82`), the runner scenario (`2d60145`), the settings lib
into `descriptor`, `drift`, `registry` and `setting_error` (`02c2796`), the
input lib per item (`b439024`), `PreviewRing` per platform (`1ecf361`), the
gdb lib into `server`, `target`, `connection` and `packet` (`bf7a868`), the
cli binary delegating to a `run` leaf with `pins` and `suite` leaves
(`1700700`), and the Router with a `bits` leaf (`f6c4fdb`). Two gate fixes
came with the splits: S14 matches nested `pub mod` by full module path
(`5506881`), and S16 exempts delegating binary entry points (`66e1364`).
`cargo xtask structure` exits 0 with an empty S02 baseline.

## H11: function length

Every remaining production function over 80 lines is split by shape
(renderer, dispatcher, parser, loop-with-phases, test double, declarative
table, wire validator), never by line count. Side-effect order is preserved
per split. The tests that pin each split are the ones that already covered
the function; a new function has a doc comment stating what it returns and
any panic case.

## Workspace bridge ordering (F1, 2026-12-07)

`WorkspaceBridge::acknowledge` orders snapshots by public revision only. The
in-process host cannot restart under a live window — the window's supervisor
is created once per window, and a host restart with a smaller revision
therefore means a new process, a new window and a fresh bridge — so phase doc
3.4.5's "compare host generation first, then Lotus revision" has nothing to
compare. The generation parameter production passed was the public revision
itself, which made the generation-first branch dead in practice while its
tests claimed otherwise.

Rules now enforced by the bridge:

- a lower revision than the acknowledged one is `StaleRevision`;
- the same revision with a different layout is `StaleRevision` (a public
  revision is immutable);
- the identical snapshot again is `TelemetryOnly`;
- anything newer applies and clears pending proposals/gestures.

A future feature that replaces a window's controller in-process must add a
real generation carried in `Update`, together with a test, before the bridge
grows a generation comparison again.

Recorded in `docs/silvestris-0.2.1/evidence/errata.md` as well.
**Decision recorded by the F1 repair task and confirmed by the owner in the E-I repair review (2026-12-09).**
