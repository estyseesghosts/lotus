# Phase 5 of 5 — Finish decomposition, retire the old UI and qualify the release

Source baseline: [Lotus c4dce49](https://github.com/estyseesghosts/lotus/tree/c4dce4936d4bd135bb0612143226faff8acec603) and [Silvestris v0.2.1](https://github.com/estyseesghosts/silvestris/tree/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0). Findings below come from source inspection. Tests and captures are implementation requirements.

**Entry.** The previous four phases must be integrated before removing the rollback renderer. State extraction in those phases counts toward this work. Use the table to locate remaining coupling after rebase. Counts are physical lines including inline tests at c4dce49, not file-size targets or Google rules.

| Audited baseline | Lines | Final responsibility |
|---|---:|---|
| desktop/lotus_window.rs | 6,722 | Main window composition, subscriptions and high-level routing |
| session/supervisor.rs | 4,045 | Public host facade and coordination of existing worker/session owners |
| debugger/variables.rs | 2,699 | Debug-variable API with private parsing, type, location and evaluation leaves |
| desktop/desktop_controller.rs | 2,224 | Desktop connection, command submission, shutdown and read-only updates |
| desktop/settings_window/shared.rs | 1,939 | Shared preference host composed from small scoped panes |
| desktop/inspection.rs | 1,610 | Targeted inspection model, with domain-specific decoding leaves |
| desktop/settings_window.rs | 1,595 | Settings window lifecycle and scoped preference coordination |
| desktop/lotus_window/shared_commands.rs | 1,376 | Command registration and dispatch through explicit target owners |
| session/native_session.rs | 1,359 | Native worker lifecycle with cohesive presentation-independent helpers |
| mcp/server.rs | 1,351 | Protocol registration, per-connection state and delegation to the host |

## Task 5.1 — Finish decomposing the main window, navigation and input

**Instructions**

1. Inventory remaining LotusWindow fields by lifetime. Retain only composition entities/handles, window subscriptions and coordination at the root. Move source-list rows, stable selection/reveal and row actions to a navigation owner; held keys, touch capture and release-on-blur to an input owner; open-panel and confirmation lifetimes to a modal owner. Use phase 3’s console entities and target projection, and phase 2’s preference service directly.
2. Move state together with the methods that enforce its invariants. Render helpers accept small borrowed inputs such as a row’s descriptor, one session’s presentation or a command descriptor. Events return typed intents. Replace production use super::* with explicit imports, then remove the root imports it concealed. Keep a private module private unless another existing module actually consumes it.
3. Split shared_commands into descriptor assembly, action dispatch and scope/target resolution. Share one handler per action among toolbar, shortcut, menu, command palette and overflow. Retain stable command IDs, disabled reasons, command scope and Stop confirmation. Keep shell and toolbar builders as composition leaves calling Silvestris.
4. Test changing navigation selection while a modal is open, replacing a session epoch, holding a key then hiding its console, closing a sheet using Escape, and opening the inspector via both toolbar and keyboard. Inspect worker input traces for the expected release sequence.

**Deliverables** A state-owner map tied to actual modules, small root composition, explicit production imports and command/input parity tests. Remove redundant fields and orphaned helpers after checking all callers.

**Avoidables** No new utilities or manager crate, broad pub visibility, catch-all event bus or 1,000-line impl blocks moved wholesale into child files that still borrow the entire window. GPUI handles are appropriate for actual UI lifetimes.

**Regression traps** Moving an on-focus subscription into a temporary can silently disable it. Key-up must reach the worker that received key-down even if focus changes. Row actions keep the row context and Stop cancellation stays non-destructive.

**Source basis**  [lotus · lotus_window.rs L254](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window.rs#L254) · [lotus · shared_commands.rs L355](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_commands.rs#L355) · [lotus · shared_shell.rs L39](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L39) · [lotus · shared_navigation.rs L1](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_navigation.rs#L1) · [lotus · input_routing.rs](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/tests/input_routing.rs) · [silvestris · provider.rs L10](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-tiling/src/provider.rs#L10) · [silvestris · toolbar.rs L349](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-windows/src/toolbar.rs#L349) · [Google · non leaf modules](https://google.github.io/styleguide/rustguide.html#non-leaf-modules) · [Google · glob imports](https://google.github.io/styleguide/rustguide.html#glob-imports)

## Task 5.2 — Split Settings and inspection by domain and lifetime

**Instructions**

1. Preserve SettingsWindow’s existing single-window behavior and global/card/session target semantics. Keep PreferencesHost and its category/navigation state. Separate pane catalog/search, scope selection, Appearance, bindings/controllers and settings edits. Reuse the existing bindings and controllers modules. Make the selected target and descriptor explicit inputs to each editor. Retain selection, drafts and validation feedback across an ordinary re-render.
2. Split inspection into target/selection, retained per-target panel state, CPU/source/variable row decoding, GPU draw/artifact decoding and trace parsing. Move bounded decoding and pure formatting first. Keep the displayed inspector entity responsible for request lifetime and epoch matching. Use existing InspectorState rather than introducing a second cache. Frozen inspections must stay detached from mutable live actions.
3. Pass small result types to panel renderers; borrow payloads while building rows, cap rows/previews as today, and release superseded requests. Move tests alongside their new owners. Assert search result chooses the correct section and scope, Appearance remains global, and switching from A to B with a delayed A response never paints A into B.

**Deliverables** Scope-aware Settings panes and named inspection leaves, tests for window reuse and delayed results, bounded trace/memory/GPU output, and working four-theme preferences navigation.

**Avoidables** Avoid a generic form engine or a new settings schema. Do not move registry values into desktop.json or reconstruct an entire preference entity to change one field.

**Regression traps** Focus can disappear when text fields are rebuilt; show the same editor identity while typing and searching. Frozen GPU resources and live workers have different action permissions. Keep trace row bounds and stale generation checks.

**Source basis**  [lotus · settings_window.rs L231](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/settings_window.rs#L231) · [lotus · shared.rs L180](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/settings_window/shared.rs#L180) · [lotus · shared.rs L316](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/settings_window/shared.rs#L316) · [lotus · inspection.rs L463](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/inspection.rs#L463) · [lotus · inspection.rs L1489](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/inspection.rs#L1489) · [silvestris · lib.rs](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-preferences/src/lib.rs) · [silvestris · scale_section.rs L30](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-preferences/src/scale_section.rs#L30) · [Google · userdefined item](https://google.github.io/styleguide/rustguide.html#userdefined-item) · [Google · prefer borrows](https://google.github.io/styleguide/rustguide.html#prefer-borrows)

## Task 5.3 — Reduce controller, supervisor and MCP coupling

**Instructions**

1. Keep DesktopController as the public handle. Separate published update/revision reduction, bounded preview scheduler, inspection cancellation, command execution and runtime startup/shutdown into private leaves. Pass the appropriate shared handle or narrow sender to each loop. Preserve admission limits, counters, independent worker progress, cancellation and backlog handling. Consolidate shutdown so detached work cannot republish into a newer host.
2. Reuse phase 3’s workspace adapter and phase 4’s host configuration, catalog and lifetime guard. Leave Supervisor in charge of session registry and worker lifetimes. Move the remaining large coherent settings or debugger dispatch blocks behind their own private modules using existing supervision/experiments/recording boundaries. Write down lock order at the owner; narrow the critical section before blocking IPC. No redesign of the worker exchange or card lifecycle.
3. Keep LotusServer’s rmcp tool router and public tool names stable. Group implementation bodies by workspace/session control, investigations and evidence, and resource operations. Delegate from the existing macro entry points where splitting macros would change registration. Keep shared Supervisor/GDB and per-connection selection. Expose recoverable failure categories for stale revision/epoch, missing session, unavailable host, busy root and denied/unavailable asset at the proper layer. Preserve existing text and is-error behavior for old clients; add structured detail only where the existing response envelope supports it.
4. Compare pre/post tools/list names and arguments, representative resource URIs, successful results and old error shape. Force two clients to select distinct investigations and race reset against inspection. Run the controller responsiveness tests with a stalled worker and verify the existing bounds on concurrent work.

**Deliverables** Private runtime leaves with narrow interfaces, explicit error mapping tests and compatible MCP schemas. A reviewer can trace a workspace command from the wire through one authority to the UI without a second mutable model.

**Avoidables** Do not remove Arc around truly shared cross-thread services or substitute a global mutable singleton. Do not move GPUI into lotus-session, the worker, protocol or MCP. Broad error-to-string conversion belongs only at the presentation boundary.

**Regression traps** Replies from prior generations, accidentally shared investigation selection, suppressed backpressure and locks held across awaits can all pass a single-client happy-path test. Retain tests that force ordering.

**Source basis**  [lotus · desktop_controller.rs L560](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/desktop_controller.rs#L560) · [lotus · supervisor.rs L486](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/session/src/supervisor.rs#L486) · [lotus · supervisor.rs L2187](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/session/src/supervisor.rs#L2187) · [lotus · server.rs L149](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/mcp/src/server.rs#L149) · [lotus · server.rs L379](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/mcp/src/server.rs#L379) · [silvestris · controller.rs L56](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-tiling-model/src/controller.rs#L56) · [silvestris · lib.rs L1](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-tiling/src/lib.rs#L1) · [Google · avoid rc arc](https://google.github.io/styleguide/rustguide.html#avoid-rc-arc) · [Google · reporting errors](https://google.github.io/styleguide/rustguide.html#reporting-errors)

## Task 5.4 — Separate the remaining large native and debugger leaves

**Instructions**

1. In debugger/variables.rs isolate the token lexer/parser around parse_expression, DWARF unit/type lookup and bounded type traversal, register/memory location evaluation, and result materialization. Keep public expression grammar, value representation, truncation limits, errors and entry point intact. Move one responsibility per commit. Expose only the internal fields actually needed across the new leaves.
2. In native_session.rs separate screen frame/region geometry and identity, profile/renderer settings, and preview acquisition/metrics from process startup/stop ownership. Keep actual native exchanges ordered through the same session handle. Preserve software fallback on refused Vulkan admission, epoch invalidation and bounded frame lifetimes. This is a mechanical extraction; preserve the existing native commands and execution order.
3. Before moving a block capture the existing fixture results; compare after each move. Include an unavailable variable location, bounded recursive type, invalid expression, screen-region hash, failed content load and native preview. Run at least the relevant debugger/session tests after each extraction. For affected performance paths compare equivalent host overhead and guest output against phase 1.

**Deliverables** Named private leaves, stable exported interfaces and fixture parity. Recount the ten audited files and list residual cross-domain responsibilities; resolve any remaining multi-owner root before closing the epic.

**Avoidables** A new crate per file, changed DWARF semantics, new emulator accuracy work, and splitting by a line quota all add risk without resolving coupling. Keep domain code independent of GPUI and Silvestris.

**Regression traps** Moving code can change error propagation, lifetime of worker resources or cache cancellation. Preserve iteration/depth limits, register widths and guest hashes. A passing desktop build alone barely exercises these paths.

**Source basis**  [lotus · variables.rs L1873](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/debugger/src/variables.rs#L1873) · [lotus · variables.rs L2013](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/debugger/src/variables.rs#L2013) · [lotus · native_session.rs L54](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/session/src/native_session.rs#L54) · [lotus · native_session.rs L540](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/session/src/native_session.rs#L540) · [lotus · native_session.rs L873](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/session/src/native_session.rs#L873) · [silvestris · consumers.md L28](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/consumers.md#L28) · [silvestris · provider.rs L10](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-tiling/src/provider.rs#L10) · [Google · userdefined item](https://google.github.io/styleguide/rustguide.html#userdefined-item) · [Google · api design context](https://google.github.io/styleguide/rustguide.html#api-design-context)

## Task 5.5 — Retire the rollback renderer after demonstrated parity

**Instructions**

1. Keep the old feature path available during risky intermediate changes as required by Lotus AGENTS.md. Record the last working rollback revision, its build command and its known limitations. Establish a reproducible tagged/immutable fallback artifact or checkout before final removal. Pass phase 1–4 tests on the integrated new path first.
2. Inventory cfg(feature = "silvestris-ui") and its inverse across desktop, tests, scripts, workflows and packaging. Remove obsolete renderer-only code, duplicate menus, old layout math and corresponding unused dependencies. Make Silvestris the normal desktop dependency. Preserve the production/dev feature difference, test-support isolation and separate wgi/xinput selections. Migrate existing packaging commands that spelled the old feature. If external scripted builds require the old positive feature name, keep an empty compatibility alias with an explicit retirement note.
3. Run default builds, then --no-default-features --features wgi and separately xinput on supported Windows configurations. Both must render through Silvestris. Keep Linux X11/Wayland selection. Verify no headless crate gains GUI dependencies. Review package manifests and current build instructions; leave archived reports intact.
4. Search production code for old tiling helpers and duplicate state before accepting. Remaining conditional compilation must correspond to a real platform/backend/test difference. Record the current source map and changed interface lifecycle.

**Deliverables** One production renderer, working backend choices, a documented recovery revision, passing pin/package checks and an updated current source map.

**Avoidables** Do not delete preferences migrations, legacy key decoding, headless mode or OS backend conditions as collateral. Do not run --all-features if it combines mutually exclusive input backends.

**Regression traps** An old package script can silently build a different renderer or fail after feature cleanup. A no-default build must still include shared fonts and a real window backend. Verify from packaged executables.

**Source basis**  [lotus · AGENTS.md](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/AGENTS.md) · [lotus · Cargo.toml L60](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/Cargo.toml#L60) · [lotus · 47-toolbar-pictogram-acceptance.md L35](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/docs/47-toolbar-pictogram-acceptance.md#L35) · [lotus · shared_shell.rs L26](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L26) · [silvestris · Cargo.toml L11](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris/Cargo.toml#L11) · [silvestris · consumers.md L600](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/consumers.md#L600) · [Google · non leaf modules](https://google.github.io/styleguide/rustguide.html#non-leaf-modules)

## Task 5.6 — Qualify the complete workstation on both systems

**Instructions**

1. On a clean locked checkout run the commands below in the Lotus root. Exercise platform-specific targets and the repo’s native/package prerequisites on the appropriate OS. Run WGI and XInput separately, then package an actual Windows portable tree and Linux AppImage using existing scripts. Run the platform workflows’ build steps and use the argument conventions in each test harness. Record skips, ignored tests, host OS, display backend, Rust/GPUI/Silvestris/worker revisions and reproduction commands.
2. Use test_windowed_mcp.py with desktop executable, test host config, approved fixture handle and its screenshots option. Run test_shared_desktop_mcp.py with the platform fixture arguments it declares. Run the existing native inspector/controller, input routing, focus cycle, idle cadence, control backpressure, packaged/AppRun and AppImage tests. Capture approved redistributable fixtures only. The packaged pass must use the shipped launch entry point.
3. Execute the acceptance matrix below on the integrated build. Record expected and observed outcomes and retain screenshots, host and worker PIDs, revisions, measured bounds and actual test results. A missing native run stays open until executed on a suitable host. Record fixture identity, repeat count, host overhead and guest output for performance changes under the same backend and configuration.

```sh
cargo fmt --all -- --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace --all-targets
cargo test --locked --workspace --doc
cargo test --locked -p lotus-desktop --test responsive_controller --test input_routing
pwsh scripts/verify-pins.ps1
pwsh scripts/verify-silvestris.ps1
```

| Scenario | Evidence required for acceptance |
|---|---|
| Four themes and all eleven toolbar commands | 720/1000/1280 captures, correct art/labels, no overlap, direct or overflow dispatch exactly once, keyboard reachability, Stop confirmation and cancel. |
| Scale, switch and restart | Linked and independent 75/100/150/200 cases, two open windows including inactive one, large font with small UI, restored widths, correct native DPI and unchanged guest zoom. |
| A selected, B displayed | Distinct visible B image and B gauges, B keyboard/Run/Screens, A row action, separately pinned inspector. Reset during Open must leave unrelated content untouched. |
| Two sessions and competing writers | Ratios 0.2/0.5/0.8, swap, replace, reorient, untiling, Auto hysteresis, minimum-size fallback, held key release, touch edge/letterbox checks. Reject stale release and prevent backwards snapshots. |
| Preview isolation | Slow one worker, hide/show another, inspect epoch/sequence/bounds, capture rate and outstanding count. Visible healthy session advances and hidden frames are discarded. |
| Both launch orders on each OS | Normal→MCP and MCP→normal with two clients, same host/worker PIDs, isolated investigations, activation after hide, disconnect/reconnect, Close preserves, Quit cleans all children and bridges. |
| Storage and assets | Concurrent isolated same-root refusal leaves artifact bytes unchanged. Failed start releases ownership. Missing directory appears later. Approved assets survive restart/update, revoked ones stay denied. |
| Desktop workload | Use Settings, inspector, debugger and file chooser while two workers run. Check clean shutdown, second launch, persisted defaults and absence of restored live placements. |

**Deliverables** One acceptance record in the repository with exact commits, commands, evidence and per-platform outcomes. All eight audit defects and the configuration, ownership, lifecycle, scaling and cleanup work have a corresponding passing test or directly observed manual result.

**Avoidables** Upstream test results, fixture-only headless runs or logical placement counters cannot substitute for Lotus’s native and packaged paths. Keep timing comparisons under the same hardware/backend settings.

**Regression traps** A process returning status can still be the wrong host. An element reporting a frame can still be offscreen. A wrapped UI can still apply scale twice. Require the independent witnesses in the matrix.

**Source basis**  [lotus · linux.yml](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/.github/workflows/linux.yml) · [lotus · windows.yml](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/.github/workflows/windows.yml) · [lotus · AGENTS.md](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/AGENTS.md) · [lotus · test_windowed_mcp.py L22](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/tests/test_windowed_mcp.py#L22) · [lotus · test_shared_desktop_mcp.py](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/tests/test_shared_desktop_mcp.py) · [lotus · responsive_controller.rs L833](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/tests/responsive_controller.rs#L833) · [lotus · 47-toolbar-pictogram-acceptance.md L66](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/docs/47-toolbar-pictogram-acceptance.md#L66) · [silvestris · silvestris-0.2.1-report.md L113](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/silvestris-0.2.1-report.md#L113) · [silvestris · consumers.md L644](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/consumers.md#L644) · [Google · formatting other](https://google.github.io/styleguide/rustguide.html#formatting-other) · [Google · api design context](https://google.github.io/styleguide/rustguide.html#api-design-context)

**Epic exit.** Close only when Windows and Linux package evidence, source ownership review and every acceptance row are complete. Keep the passing commits, reproducible fixture commands and rollback revision with the release record.

**Epic documents**  [01 Release and toolbar](01-release-and-toolbar.md) · [02 Scaling](02-appearance-scaling-and-preferences.md) · [03 Workspace](03-workspace-console-and-targeting.md) · [04 Shared host](04-shared-host-and-assets.md) · **05 Release qualification**
