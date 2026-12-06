# Decomposition and ownership record (phase 5)

Source baseline: Lotus `7085bc9a` (branch `migration/silvestris-7085bc9a`),
Silvestris `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0`. Counts are physical
lines including inline tests and were taken after each split.

## State owners

| Owner | Module | State it owns | Invariants it enforces |
|---|---|---|---|
| Window composition | `desktop/src/lotus_window.rs` | controller handle, workspace bridge, tiled-workspace entity, console entities, pane widths, zoom, preferences entity | subscriptions stay attached to the window; render routes to existing owners; no second mutable model |
| Input | `lotus_window/input.rs` | held game keys, pointer touch target and coordinates | a release reaches the worker that received the press; blur, hidden console and replaced session drop held input |
| Selection | `lotus_window/selection.rs` | sidebar selection, controller-published inspector target, floating-inspector tile | row identity is resolved against the current snapshot before acting; selection never retargets a modal |
| Modals | `lotus_window/modal.rs` | pending confirmation, Open Content provider and persisted panel state | one modal at a time; a replaced epoch cannot be confirmed; Open state survives through the preference owner |
| Navigation | `desktop/src/navigation.rs` + `lotus_window/shared_navigation.rs` | source-list rows, row actions, drag payload | rows resolve to live sessions; row actions keep the row context |
| Commands | `lotus_window/shared_commands/{descriptors,scope,dispatch}.rs` | registry, popup anchor, confirmation action, target resolution | one handler per action for toolbar/chord/menu/palette/overflow; stable ids and disabled reasons; epoch-checked targets |
| Inspector pane render | `lotus_window/inspector.rs` | none; reads the retained inspection model | actions go through the controller, never mutate a frozen capture |
| Inspector model | `desktop/src/inspection/{target,panel,state,decode,gpu,trace}.rs` | request target/selection, per-target pages, decoded rows | target/epoch/generation checks; bounded rows; a frozen artifact cannot open a live surface |
| Settings window | `desktop/src/settings_window.rs` + `settings_window/{shared,catalog,scope,assets,appearance,editors,bindings,controllers}.rs` | target, report generation, host, drafts and validation | a stalled report for the old target is dropped; edits keep focus identity; card scope never edits global Appearance |
| Desktop controller | `desktop/src/desktop_controller/{lifecycle,update,commands,polling,preview,audio,debug}.rs` | published update, visible set, in-flight slots, inspection selection, preview/preview sequence | lock order documented at the owner; no lock across await; stale replies by generation/epoch; one request per session/operation |
| Supervisor | `session/src/supervisor.rs` + `supervisor/{settings_dispatch,debug_dispatch,supervision,experiments,recording}.rs` | session registry, worker handles, settings store, artifacts, investigations | registry lock never held across await; one worker per session; control and epoch checks before mutation |
| Native session | `session/src/native_session.rs` + `native_session/{frame,profile,preview}.rs` | worker process, native command order, profile, frames | commands serialize through one handle; Vulkan refusal falls back to software; frame leases are identity-checked and bounded |
| Debugger variables | `debugger/src/variables/mod.rs` + `variables/{dwarf,expression,location,materialize}.rs` | parsed DWARF and the inspect entry | depth/node/byte budgets; restricted grammar; unavailable values carry an explicit reason |
| MCP | `mcp/src/server.rs` + `server/{workspace,investigations,resources}.rs` | per-connection investigation selection, shared host/GDB | tool router and names unchanged; one investigation per connection; resources read through the supervisor |

## Audited files

| File | At audit | Now | Remaining responsibility |
|---|---:|---:|---|
| `desktop/lotus_window.rs` | 6,722 | 4,983 (3,472 production + tests) | composition, subscriptions, tiled-workspace projection, drag interpretation, sidebar/shell composition |
| `session/supervisor.rs` | 4,045 | 2,872 | registry, worker lifetimes, commands not owned by settings/debug leaves |
| `debugger/variables.rs` | 2,699 | 302 (`variables/mod.rs`) | public types, inspect entry, tests; leaves total 2,507 |
| `desktop/desktop_controller.rs` | 2,224 | 977 | public handle, tick coordinator, model types; leaves total 1,571 |
| `desktop/settings_window/shared.rs` | 1,939 | 1,232 | preference host, pane composition, binding reveal |
| `desktop/inspection.rs` | 1,610 | 180 (`inspection/mod.rs`) | snapshot type and currency check; leaves total 1,476 |
| `desktop/settings_window.rs` | 1,595 | 1,300 | window lifecycle, generation guard, scoped coordination |
| `desktop/lotus_window/shared_commands.rs` | 1,376 | 1,667 across four files | descriptors, scope, dispatch, tests |
| `session/native_session.rs` | 1,359 | 863 | process ownership and the native command surface; leaves total 533 |
| `mcp/server.rs` | 1,351 | 1,048 | router, public handle, resource envelope; leaves total 1,091 |

## Residual cross-domain responsibilities

- `lotus_window.rs` still interprets workspace drag geometry and projects the
  tiled-workspace snapshot. That is composition over the public workspace
  model, not a second authority; moving it would require a new gesture owner
  and is deferred rather than hidden in a child that borrows the window.
- `supervisor.rs` keeps the per-session supervision/input command surface and
  the artifact methods. Settings and debugger dispatch have their own leaves.
- `settings_window.rs` still owns the target enum and generation counter; the
  panes read them through explicit fields.

## Tests that pin the decomposition

- `lotus_window::input::tests` — press/release, touch move, release-on-hide.
- `lotus_window::selection::tests` — stable selection, inspector follows the
  published target.
- `shared_commands::tests::a_confirmation_keeps_its_target_when_selection_moves_and_drops_a_replaced_epoch`
- `shared_commands::tests::the_inspector_opens_from_the_toolbar_and_the_keyboard`
- `shared_commands::tests::destructive_commands_use_a_keyboard_modal_sheet`
  (Escape closes the sheet and restores focus).
- `lotus_window::tests::tiled_workspace_keeps_layouts_screens_and_two_workers`
  (a held key survives a hidden sibling console; held touch is released).
- `input_routing::moving_keyboard_focus_releases_the_key_to_the_worker_that_received_it`
  (worker trace: old target returns to zero, new target never presses).
- `settings_window::tests::a_late_report_for_the_previous_target_is_dropped`.
- `inspection::tests` — bounded trace, retained rows, frozen-resource refusal.
- `mcp::server::tests::the_registered_tool_surface_is_stable`.
- `variables::tests` — restricted grammar, bounded type chains.
- `native_session::tests` — region hashes cover only their rows and columns,
  same-length rewrites invalidate cached hashes.

The moves were mechanical: no native command order, DWARF semantics, budget or
GPU admission path changed. Fixture tests were run before and after each
extraction (debugger 6, session 105, MCP 11, desktop 202 at the time of this
record).
