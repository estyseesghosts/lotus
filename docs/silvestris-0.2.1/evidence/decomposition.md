Corrections: see `errata.md`. This record is preserved as written at `5ce3821`.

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

Counts are physical lines including inline tests at `2dabbc3`.

| File | At audit | Now | Remaining responsibility |
|---|---:|---:|---|
| `desktop/lotus_window.rs` | 6,722 | 4,982 | composition, subscriptions, tiled-workspace projection, drag interpretation, sidebar/shell composition |
| `session/supervisor.rs` | 4,045 | 2,973 | registry, worker lifetimes, commands not owned by settings/debug leaves |
| `debugger/variables.rs` | 2,699 | 302 (`variables/mod.rs`) | public types, inspect entry, tests; leaves total 2,507 |
| `desktop/desktop_controller.rs` | 2,224 | 977 | public handle, tick coordinator, model types; leaves total 1,634 |
| `desktop/settings_window/shared.rs` | 1,939 | 1,232 | preference host, pane composition, binding reveal |
| `desktop/inspection.rs` | 1,610 | 180 (`inspection/mod.rs`) | snapshot type and currency check; leaves total 1,475 |
| `desktop/settings_window.rs` | 1,595 | 1,300 | window lifecycle, generation guard, scoped coordination |
| `desktop/lotus_window/shared_commands.rs` | 1,376 | 1,667 across five files | descriptors, scope, dispatch, modules, tests |
| `session/native_session.rs` | 1,359 | 807 | process ownership and the native command surface; leaves total 594 |
| `mcp/server.rs` | 1,351 | 1,242 | router, public handle, resource envelope; three private leaves total 570 |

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
- `native_session::frame::tests` — region hashes cover only their rows and
  columns; `native_session::tests` keeps the same-length rewrite check.

The moves were mechanical: no native command order, DWARF semantics, budget or
GPU admission path changed.

## Extraction parity (task 5.4)

Extraction commit: `28380a3`. The comparison revision is `2d4021a`, its parent;
the frame-test move is `d09df35`. Each revision was built in a separate
worktree with one shared target directory.

| Check | Before `28380a3` | After (`d09df35`) |
|---|---|---|
| `cargo test -p lotus-debugger` | 6 passed | 6 passed |
| `cargo test -p lotus-session --lib` | 105 passed | 110 passed (5 category tests added in `806b105`, not by the move) |
| `variables::tests::expressions_parse_only_the_restricted_grammar` | passed | passed |
| `variables::tests::corrupt_type_chains_are_bounded` | passed | passed |
| `region_hashes_cover_only_their_rows_and_columns` | passed (`native_session::tests`) | passed (`native_session::frame::tests`) |
| `cargo test -p lotus-desktop --lib` | not rerun | 202 passed, 1 ignored |

At `2d4021a` the session integration target `settings_layers` failed in
`cards_inherit_global_and_secondaries_keep_their_snapshot`: a supervisor was
closed and a second one opened on the same root while the first value was still
alive. That failure predates the extraction; `0a8a6f8` releases the root in
`Supervisor::close` and the test passes at the extracted revision.

The six named fixture scenarios and their disposition:

| Scenario | Test | Result |
|---|---|---|
| Unavailable variable location | `variables_follow_dwarf_locations` (`InspectVariable` `r`, innermost `depth`) | **Not executed**: needs `LOTUS_NATIVE_WORKER` and a DWARF fixture pair |
| Bounded recursive type | `corrupt_type_chains_are_bounded`; fixture `record.ring` depth 8 and depth 9 refusal | Unit test passed before/after; fixture half not executed |
| Invalid expression | `expressions_parse_only_the_restricted_grammar`; fixture `record.path[3]`, `record + 1`, `record.nope`, `nowhere` | Unit test passed before/after; fixture half not executed |
| Screen-region hash | `region_hashes_cover_only_their_rows_and_columns` | Passed before/after |
| Failed content load | `native_lifecycle_frames_input_and_safe_reads` (second load invalidates leases) | **Not executed**: needs an approved homebrew fixture |
| Native preview | `shared_previews_match_capture_per_worker_and_epoch` | **Not executed**: needs an approved homebrew fixture |

Why the native half is open: `tests/fixtures/README.md` states that no fixture
content is committed, there is no `LOTUS_NATIVE_WORKER`, `LOTUS_FIXTURE`,
`LOTUS_DEBUG_FIXTURE` or `LOTUS_VARIABLES_FIXTURE` in the environment, no
devkitARM installation builds one, and `vendor/azahar` has no checkout. These
25 fixture tests remain ignored (26 with the live Discord test) and stay
open under task 5.6.

## MCP wire comparison (task 5.3)

Pre-change revision: `4ffc261`; post-change revision: `0a254f0`, the HEAD
when the dump was taken. Later commits (`86d2132`, `2dabbc3`) change comments and
the test-side digest only; no tool definition changed. A temporary test
in each worktree serialized `tools/list` from the same `LotusServer::new()`;
the two dumps are byte-identical.

- 28 tools, identical names, descriptions and input schemas;
  SHA-256 `7bbdb12c882f12d0a2a417a5cf19571f93a6b87a27db8888a58d09524fd748fb`.
- Representative resource descriptor: `lotus://artifact/0f1e2d`, name `top`,
  `image/bgra8`, 400×240, 384000 bytes, description carries the SHA-256.
  Identical before and after. Evidence: `wire/mcp-parity.json`.
- A successful `lotus_settings_schema` result is identical.
- Old error shape: `content[0].text` is `native host is not configured` and
  `isError` is `true` before and after. The post-change result adds
  `structuredContent: {category: "unavailable_host", message: ...}`; no text
  or flag changed.

Ordering and isolation tests added by this phase:

- `mcp::server::tests::connections_select_distinct_investigations` — two
  `for_connection()` values attach different records and each `get` without an
  ID returns its own; the server they were cloned from has no selection.
- `tests/test_shared_desktop_linux.py` passed with four concurrent clients:
  two clients attached distinct investigations, `detach` cleared only one, and
  `get` returned the other client's record.
- `responsive_controller::reset_invalidates_cached_inspection_without_waiting_for_a_replacement_panel`
  and the two stalled-worker tests passed with `lotus-mock-native`.

## Renderer retirement and source map (task 5.5)

- Recovery revision: tag `silvestris-rollback-741f45a` (`36deaa6^`), the last
  commit with the legacy render path. It builds with
  `cargo check --locked -p lotus-desktop --no-default-features --features wgi`;
  `cargo tree` in that configuration has no `silvestris` renderer dependency
  (only the always-required `silvestris-tiling-model`). Release recovery:
  `cargo build --locked --release -p lotus-desktop --no-default-features --features wgi`.
- Current desktop: Silvestris is an unconditional dependency; default is
  `wgi`; `--no-default-features --features wgi` and
  `--no-default-features --features xinput` both build, and the default
  release build is what the AppImage ships. The `xinput` backend is
  Windows-only in gilrs, so its runtime path is unexecuted on Linux.
  `silvestris-ui = []` remains only as an empty compatibility alias.
- No `cfg(feature = "silvestris-ui")` or inverse remains in production,
  tests, scripts, workflows or packaging. Conditional compilation in
  `crates/desktop/src` is `test` (52), `windows` (30), `unix` (8),
  `debug_assertions` (3), `all(test, debug_assertions)` (3),
  `target_os = "linux"` (2), `not(test)` (1), `not(target_os = "linux")` (1)
  and `not(any(unix, windows))` (1); all are platform or test differences.
- No old tiling helper or second model remains: `legacy_plan` was only a
  projection from Silvestris's `ShellPlan` to the window's internal span type
  and is now `plan_spans`; comments that referred to a rollback renderer were
  corrected in `86d2132`.
- Headless dependency check: `lotus-session`, `lotus-mcp`, `lotus-cli` and
  `lotus-gdb` have zero `gpui` packages in `cargo tree`. Their only Silvestris
  dependency is `silvestris-tiling-model`/`silvestris-core`, the shared
  workspace model.

Current entry points and lifecycle:

| Surface | Owner | Lifecycle |
|---|---|---|
| `AppRun` → `lotus-desktop --mode <mode>` | `packaging/linux/AppRun` | resolves the AppDir, passes the mode and data directory |
| Window | `desktop/src/main.rs`, `lotus_window.rs` | `prepare_host` takes `HostLock`, writes `host-state.json` `starting`, opens one Silvestris window, records `ready` or `failed` |
| Shared host | `desktop/src/shared_host.rs` | one host per canonical root; a second launch writes `activate-request` and exits 0 |
| Controller | `desktop/src/desktop_controller.rs` and leaves | owns published update, preview, inspection and command loops |
| Sessions | `session/src/supervisor.rs` | registry and worker lifetime; `close` releases the host lock |
| MCP | `mcp/src/server.rs` | shared router; each connection gets a fresh investigation selection |

The packaged AppImage for `2dabbc3` carries Silvestris
`cb3fd8a558d7fddc5791085959fd9d2a96ab65a0`, AZAHAR
`7b45415de5b95c8fd4f7f1835f5d8a1f98b70a65` and CITnLO
`64883d2940e01a4fc0a636274511dd6239598616`; its acceptance is recorded in
`release-acceptance.md`.
