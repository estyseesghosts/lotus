# Phase 1 of 5 — Pin the release and preserve the working desktop

Source baseline: [Lotus c4dce49](https://github.com/estyseesghosts/lotus/tree/c4dce4936d4bd135bb0612143226faff8acec603) and [Silvestris v0.2.1](https://github.com/estyseesghosts/silvestris/tree/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0). Findings below come from source inspection. Tests and captures are implementation requirements.

The attachment’s filename says 0.2.1, but its dependency analysis and missing-symbol table compare Lotus to **0.2.0**. At the requested tag, the toolbar constructor and six icon roles exist. The compact image call still changed. The upstream report distinguishes the toolbar milestone `f6ac9a5` from later artwork history and explicitly leaves downstream compilation and visual acceptance to Lotus. Use the tag’s resolved commit `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0`.

| Phase | Ownership and exit condition |
|---|---|
| 1 · Release and toolbar | A locked Lotus desktop builds against the tag, preserves the eleven actions and has a measured visual baseline. |
| 2 · Preferences and scaling | All windows share durable application appearance. Layout, typography and guest pixels have separate units. |
| 3 · Workspace and targeting | Silvestris lays out real console entities. UI, MCP and input agree on the committed presentation. |
| 4 · Host and assets | Desktop-first and client-first share one host on Windows and Linux. First run and lasting approvals work without editing JSON. |
| 5 · Decomposition and acceptance | Remaining large modules have named owners, the old renderer is retired after parity, and packaged cross-platform acceptance passes. |

Each task is a reviewable change. Use the previous task’s passing build as the next baseline. Keep historical acceptance reports attached to their original commits. Complete every phase on the same integration line so later tests exercise the earlier changes.

## Task 1.1 — Establish reproducible controls

**Instructions**

1. Check out the two exact commits above. Record both full SHAs, toolchain, host triple, Cargo features, worker build and backend. Use separate temporary data roots and desktop preference files for test runs. Use the existing redistributable fixture or mock worker for unattended tests.
2. On the original Lotus pin run the desktop library tests, responsive-controller and input-routing tests. Run the existing toolbar capture scripts at 1280, 1000 and 720 logical pixels. Record failures, unsupported environments and screenshots against their exact checkout. Preserve the older Windows report as a historical comparison.
3. Copy the audit’s failing scenarios into the change descriptions with their owners. Phase 3 owns single-session identity, Screens, routing, stale gestures, out-of-order publication, rendered diagnostics, modal epoch and Fit. Phase 4 owns configuration, authorization, storage and lifecycle. Add regression tests alongside each fix. For races, use explicit synchronization or controllable fakes.

**Deliverables** A baseline test log, four-theme toolbar captures, and a reproducible invocation for each platform-dependent check. Identify any existing failure before using a run for comparison.

**Avoidables** Leave emulator timing, integration/experimental worker branches, renderer backend, unrelated pins and user data alone. A historical test count belongs to the revision that produced it.

**Regression traps** A successful mock status call says nothing about visible output. A headless GPUI screenshot cannot establish Windows key delivery or Linux compositor focus. Record what each run actually exercised.

**Source basis**  [lotus · AGENTS.md](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/AGENTS.md) · [lotus · 47-toolbar-pictogram-acceptance.md L21](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/docs/47-toolbar-pictogram-acceptance.md#L21) · [lotus · responsive_controller.rs L833](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/tests/responsive_controller.rs#L833) · [silvestris · silvestris-0.2.1-report.md L113](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/silvestris-0.2.1-report.md#L113) · [Google · api design context](https://google.github.io/styleguide/rustguide.html#api-design-context)

## Task 1.2 — Resolve one exact framework and compile all consumers

**Instructions**

1. Update the Silvestris revision in config/pins.toml and both inline desktop dependency declarations. Preserve the production optional dependency while the renderer rollback build exists. Set default-features false on both. Start with preferences, std-fs, tiling, inter, source-code-pro, geist-sans and geist-mono. Preferences and std-fs bring in views, windows, controls and files. Add test-support only to the dev entry. Check all imports and compile both library and binary targets before finalizing this list.
2. Regenerate Cargo.lock with a targeted dependency resolution. Inspect the diff and prove a single git source for the Silvestris packages. Run cargo tree with feature edges for a production desktop build and for tests separately. Make sure dev feature unification is not masking a missing production dependency. Both trees already use GPUI 6b720973027999bae402df23d469026f4cced988.
3. Run the two PowerShell pin verifiers after warming Cargo’s checkout. Review packaging’s offline/framework source lookup with the modular checkout present. Keep the current Rust 1.98.1 toolchain. Compile desktop bin, library, tests and the screen spike. For further API errors identify the consumer call, inspect its tagged definition and port the caller. Track each additional change in the review.

**Deliverables** Manifest/lock/pin changes, passing locked desktop check and both pin scripts, release and dev dependency trees, a working packaged source-resolution check.

**Avoidables** No path patch, main-branch dependency, vendored toolbar fork, global cargo update or blanket full/all-fonts workaround. Keep mutually exclusive WGI and XInput features in separate builds.

**Regression traps** Full omits tiling. An apparently clean test build can silently select a test-only feature. The verifier expects two desktop git declarations and a cached checkout. Keep the existing X11/Wayland feature activation.

**Source basis**  [lotus · pins.toml L39](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/config/pins.toml#L39) · [lotus · Cargo.toml L39](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/Cargo.toml#L39) · [lotus · verify-silvestris.ps1 L40](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/scripts/verify-silvestris.ps1#L40) · [silvestris · Cargo.toml L11](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris/Cargo.toml#L11) · [silvestris · Cargo.toml L58](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/Cargo.toml#L58) · [Google · api design context](https://google.github.io/styleguide/rustguide.html#api-design-context)

## Task 1.3 — Port the actual artwork and typography incompatibilities

**Instructions**

1. Replace all three uses of element_at_size in shared_navigation.rs. The power-on and power-off rows and row-action artwork each need sized_element(size, state), size first. Resolve nominal 18 through the runtime’s UI scale once. Give amber/red custom image branches the identical logical size. Preserve the row’s independent interactive bounds, state and accessible action name.
2. Inspect toolbar_artwork::dual and owned. ConsumerArtwork sizes the outer slot using runtime scale, but calls the consumer to draw its child. Size the raster/SVG child to that resolved slot too. Prefer a native dual-artwork constructor where it preserves both roles. Keep inactive/disabled styling and avoid allocating decoded images every render.
3. Update the Lotus typography test in the same compiling change. Aqua uses Inter and Source Code Pro. Geist uses Geist Sans and Geist Mono. Assert the active theme family and size for all four appearances and check the registered medium-weight role on a font-capable host. Preserve existing contrast tests. Search executable code and tests for the obsolete Lato assumption.

**Deliverables** Sidebar and toolbar artwork render at baseline and enlarged size. The tests would catch reversed arguments, a hardcoded child size, wrong Aqua font, or a Geist fallback.

**Avoidables** Do not restore element_at_size upstream, copy generated Geist geometry, tint an Aqua image for Geist, or override the theme to make the previous font test pass.

**Regression traps** Inspect both the painted child and hit box at 100% and 150%. A growing parent around a 32 px static image gives a false pass. Do not compound size by multiplying the child by both application and device scale.

**Source basis**  [lotus · shared_navigation.rs L221](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_navigation.rs#L221) · [lotus · shared_navigation.rs L450](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_navigation.rs#L450) · [lotus · toolbar_artwork.rs L49](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/toolbar_artwork.rs#L49) · [lotus · theme.rs L128](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/theme.rs#L128) · [silvestris · icons.rs L764](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/icons.rs#L764) · [silvestris · icons.rs L1436](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/icons.rs#L1436) · [silvestris · aqua.rs L44](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-core/src/aqua.rs#L44) · [Google · prefer borrows](https://google.github.io/styleguide/rustguide.html#prefer-borrows)

## Task 1.4 — Preserve all eleven actions through layout and overflow

**Instructions**

1. Keep slot IDs, labels, within-group order and priorities in the existing toolbar declaration. Session has Open, Run/Pause, Stop, Step. Display has Screens and Zoom. Panels has Sidebar and Inspector. App has Debugger, Actions and Settings. Continue to build Actions with pictorial_pop_down and the existing MenuModel/registry. Phase 3 will fix how a session target is resolved.
2. Replace the current wrapper around Toolbar and WindowFrame::toolbar(toolbar, height) with WindowFrame::toolbar_component(toolbar, cx). At the tag Toolbar::height gives the baseline while toolbar_component calls the fitted layout_height. The wrapper was used as a test selector; migrate its tests to the actual toolbar element. Keep bottom_bar_component. Compare the toolbar’s measured bottom edge to the workspace’s top edge with independent large fonts.
3. At the three baseline widths, check that whole groups overflow, the two edge groups retain priority and the overflow submenu invokes the same action. Exercise Icon & Label, Icon Only and Text Only where available, enabled and disabled actions, inset clicks and opening via Tab, Enter and Space. Shrink the window with the menu open. Check dismissal/reanchoring, single dispatch and no guest input from the same keystroke.
4. On live desktops test Stop confirmation and Cancel, Debugger Commands, Run to Pause state, Ctrl+B, Ctrl+I and Ctrl+comma. Capture four appearances, including an open Actions menu and constrained overflow. Compare actual icon edges, labels, flexible gaps and focus against the baseline. Repeat at independent text sizes in phase 2.

**Deliverables** Locked desktop tests plus interaction and capture evidence for all eleven slots. A failing layout test must identify width, theme, group and action.

**Avoidables** Keep Silvestris in charge of measurement, hit testing and menu lifetime. Do not add a second overflow or resurrect the old fixed toolbar-height clamp. Preserve base command identity when the visible Run label changes.

**Regression traps** A menu can open twice through synthesized clicks. A hidden item can leave a live popup or dispatch to the wrong descriptor. Direct command tests miss these paths, so drive the physical control and overflow item.

**Source basis**  [lotus · shared_toolbar.rs L68](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_toolbar.rs#L68) · [lotus · shared_toolbar.rs L167](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_toolbar.rs#L167) · [lotus · 47-toolbar-pictogram-acceptance.md L44](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/docs/47-toolbar-pictogram-acceptance.md#L44) · [lotus · shared_shell.rs L48](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L48) · [silvestris · chrome.rs L200](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-windows/src/chrome.rs#L200) · [silvestris · toolbar.rs L919](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-windows/src/toolbar.rs#L919) · [silvestris · toolbar.rs L493](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-windows/src/toolbar.rs#L493) · [silvestris · silvestris-0.2.1-report.md L85](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/silvestris-0.2.1-report.md#L85) · [Google · traits yagni](https://google.github.io/styleguide/rustguide.html#traits-yagni)

**Phase exit.** Record a clean locked normal desktop build, successful toolbar interactions, and which platform and visual evidence still needs repetition at release. Proceed to phase 2 with the rollback build available.

**Epic documents**  **01 Release and toolbar** · [02 Scaling](02-appearance-scaling-and-preferences.md) · [03 Workspace](03-workspace-console-and-targeting.md) · [04 Shared host](04-shared-host-and-assets.md) · [05 Release qualification](05-decomposition-and-release.md)
