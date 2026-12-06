# Phase 2 of 5 — Make appearance and scaling work across Lotus

Source baseline: [Lotus c4dce49](https://github.com/estyseesghosts/lotus/tree/c4dce4936d4bd135bb0612143226faff8acec603) and [Silvestris v0.2.1](https://github.com/estyseesghosts/silvestris/tree/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0). Findings below come from source inspection. Tests and captures are implementation requirements.

**Entry.** Phase 1 supplies a compiling 0.2.1 desktop and toolbar captures. This phase removes synchronous UI saves and makes the shared shell, Lotus-owned panels and auxiliary windows follow one set of preferences. Phase 3 consumes these measurements for tiled consoles.

## Task 2.1 — Give desktop.json one writer

**Instructions**

1. Trace every Store::load, Store::save, clone of Store, pane timer, file-panel acceptance and Settings Apply path. Introduce one application-lifetime desktop preferences service before window construction. UI entities request field-level mutations from it. Keep the original JSON map, flattened extra UI fields, migration rules, read-only fallback and existing file location.
2. Split the current save routine into snapshot preparation and an atomic disk writer returning io::Result. Register one silvestris::persist_queue::PersistQueue per destination. Schedule the latest owned snapshot when a value changes. Keep all filesystem work in its background callback. Retain error context and surface a persistent, dismissible save failure through the UI. The last successfully written file must survive write/rename failure. Use a temporary sibling and verify replacement on Windows as well as Linux.
3. Replace old 150 ms callbacks that can enqueue obsolete full documents. If a control defers its final value, publish the last edit before flushing. Register termination flushing with the actual application Quit path, including shared-host Quit. Apply in memory when saving is disabled. Preserve a malformed, unreadable or unsupported existing file byte for byte.
4. Test two windows editing different fields, rapidly dragging a divider then changing theme then quitting, a forced write failure then successful retry, a future unknown UI field, missing file, and existing non-writable data. Use a controllable writer to ensure an older save cannot finish last. Read the file from a fresh process to prove durability.

**Deliverables** One store owner and ordered writer, removal of synchronous UI saves, compatibility fixtures and shutdown/error tests. Emulation settings continue through the session settings registry and their existing scope.

**Avoidables** No new desktop preference format, unconditional write on startup, per-window queue, blocking save for each drag tick or silent failure using let-underscore. Avoid overwriting host.json or profile data from this service.

**Regression traps** A private stale Store clone can erase another window’s edits even with atomic rename. An enqueued older value can overwrite the last drag if Quit flushes before the debounced mutation reaches the queue.

**Source basis**  [lotus · preferences.rs L70](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/preferences.rs#L70) · [lotus · preferences.rs L231](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/preferences.rs#L231) · [lotus · shared_shell.rs L164](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L164) · [silvestris · persist_queue.rs L85](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/persist_queue.rs#L85) · [silvestris · prefs.rs L176](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/prefs.rs#L176) · [Google · reporting errors](https://google.github.io/styleguide/rustguide.html#reporting-errors)

## Task 2.2 — Wire startup, Appearance and View to the same scale

**Instructions**

1. Add the tagged implementation’s ScalePreferences to global UI metadata with a missing-field default of 100 percent and FollowInterface. Validate present values using the framework’s percent range of 75–200. Handle invalid values under the existing invalid-known-field preservation rule. Keep CLI theme override precedence and the saved Geist window-control side.
2. Load once. After silvestris::init and before opening the first window, apply the saved preferences with scaling::set_preferences. Reuse that service in the main and Settings windows. Mount one retained ScaleSection entity in global Appearance. Keep session/apply-to-card scope from altering the scale.
3. Install scale_commands on the app registry and include menu_entries in View. Bind suggested keys only in an app-owned context with a working CommandScope. Confirm no conflict with guest keys or screen zoom. The section callback covers section edits; command handlers apply directly to framework runtime state. Observe runtime changes or synchronize through the registry completion path so menu and keyboard edits also persist. Compare values before saving. Refresh command descriptors when Settings changes the scale.
4. Toggle follow, change the UI percent, unlink and change text independently, reset via View, close Settings and relaunch. Check both presentation and serialized mode after each step. At minimum/maximum, correct increase/decrease actions disable. Verify the already-open inactive window updates without stealing focus.

**Deliverables** Persisted linked and independent scale, working menus and context-scoped keys, restart and multi-window tests for every entry point.

**Avoidables** Do not create Lotus sliders with a parallel range, install global key handlers over the 3DS, or store only the two effective percentages. Equal percentages can still mean independent mode.

**Regression traps** Registering commands without a mounted scope leaves shortcuts inert. Saving only from ScaleSection loses menu edits. Rebuilding ScaleSection each render can lose field focus and drag state.

**Source basis**  [lotus · ui_framework.rs L4](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/ui_framework.rs#L4) · [lotus · shared.rs L727](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/settings_window/shared.rs#L727) · [lotus · shared_commands.rs](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_commands.rs) · [silvestris · scale_commands.rs L100](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/scale_commands.rs#L100) · [silvestris · scale_section.rs L123](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-preferences/src/scale_section.rs#L123) · [silvestris · scale_preferences.rs L73](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-core/src/scale_preferences.rs#L73) · [Google · enum vs bool](https://google.github.io/styleguide/rustguide.html#enum-vs-bool)

## Task 2.3 — Convert geometry and text at their owners

**Instructions**

1. Audit each Render implementation and each px/rem conversion in desktop. Classify the value by origin. An authored UI gap, padding, icon or custom control uses ui_length/ui_px. Explicit glyph size and absolute line height use font_length/font_px. Already measured window or pointer coordinates remain in logical pixels. A font-sized string placed into a fixed-height row needs fit_text_height or measured natural text height.
2. Start with the audited 28 px tile header, 12 px gap, 112 px telemetry column, 24 px stage padding and 64 px expanded telemetry. Scale the surviving Lotus-owned quantities once. Tag the legacy split gap and divider logic for removal in phase 3. WindowFrame inputs that the framework resolves internally stay in baseline units. Use scaling::content_root for custom unframed content only.
3. Verify main window, Preferences, file panel, inspector, investigation, and Windows recording/regression windows. Inspect constrained toolbars, form labels, keyboard focus rings, search and popup anchoring. In split dragging, store baseline sidebar/inspector widths and convert logical delta back with baseline_length before persisting. The tagged Shell already converts its inspector drag into baseline units before issuing its callback. Persist that value directly. Lotus shared_layout recomputes an unscaled PlanInput for event handlers while render_shared_shell retains the measured plan. Read that measured plan in handlers and invalidate it on scale/window changes so hit tests and the drawing use the same spans. Preserve selection and scroll by stable row identity.
4. Keep native titlebar controls, measured OS bounds, DPI, normalized split ratio, guest frame sizes and Fit/Native/Double zoom in their original units. Build a test with UI 150%, font 100%, device scale 1.25. Assert authored 24 becomes 36 logical pixels, a 13 px font stays 13 logical pixels, and the bottom-screen transform still maps to 320×240 guest coordinates.

**Deliverables** A per-window inventory showing who resolves each measurement, migrated custom roots and dimensions, before/after measurements and a restart test for divider widths at non-default scale.

**Avoidables** No global multiplier over the whole GPUI tree, double conversion of WindowFrame or Shell metrics, or scaling of the OS window rectangle on each launch. Keep hairlines and gesture thresholds in their documented units.

**Regression traps** Test UI 75/font 200 and UI 200/font 75. Labels can clip vertically even with correct font size, popups can anchor at yesterday’s bounds, and restored widths can grow on every restart. Exercise low and high monitor DPI independently of UI scale.

**Source basis**  [lotus · lotus_window.rs L125](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window.rs#L125) · [lotus · shared_shell.rs L66](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L66) · [lotus · screen_geometry.rs L12](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/screen_geometry.rs#L12) · [lotus · investigation_window.rs](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/investigation_window.rs) · [lotus · shared_shell.rs L229](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_shell.rs#L229) · [silvestris · shell.rs L349](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-windows/src/shell.rs#L349) · [silvestris · scaling.rs L32](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/scaling.rs#L32) · [silvestris · consumers.md L617](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/consumers.md#L617) · [Google · prefer named fields](https://google.github.io/styleguide/rustguide.html#prefer-named-fields)

## Task 2.4 — Adopt theme roles and prove visual parity

**Instructions**

1. Audit Palette callers individually. Split panel into named roles where it currently covers both source list and inspector. Use theme.colors.inspector for inspector backgrounds, canvas for console backing, and the framework’s action hover/pressed roles for interactive rows. Retain the push-button material where the element really is a push button. Use theme selection and spacing through shared collection controls when possible.
2. Keep debugger/error/status meanings distinct. Use the active mono face for registers and code, UI face for labels, and Silvestris weight helpers for headings, table headers and medium actions. Verify selected, inactive selected, disabled, focused and hover treatments in both themes and both appearances.
3. Capture the main window with telemetry, an inspector and the Appearance pane at linked 100 and 150 percent. Test both independent extremes, including a 720-wide window. Compare the same fixture and focus state. Record numeric row height, toolbar bounds and text visibility alongside images. Repeat a change with an auxiliary window already open and with a menu visible.

**Deliverables** A narrow domain palette, four-theme contrast and type checks plus a visual acceptance table with configuration and observed result. Hand phase 3 the measured header, telemetry and usable content minima.

**Avoidables** Do not redraw the source list, file panel, PreferencesHost or toolbar to get theme colours. Avoid setting all text to medium or deriving inspector surfaces from button highlights.

**Regression traps** An active selected row can pass contrast while an inactive row disappears. Native font availability and medium-face resolution need a real window; the framework’s toolbar tests did not capture the four-theme gallery.

**Source basis**  [lotus · theme.rs L74](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/theme.rs#L74) · [lotus · theme.rs L148](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/theme.rs#L148) · [lotus · inspection.rs](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/inspection.rs) · [lotus · shared_navigation.rs](https://github.com/estyseesghosts/lotus/blob/c4dce4936d4bd135bb0612143226faff8acec603/crates/desktop/src/lotus_window/shared_navigation.rs) · [silvestris · aqua.rs L616](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-core/src/aqua.rs#L616) · [silvestris · theme.rs L38](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/crates/silvestris-runtime/src/theme.rs#L38) · [silvestris · silvestris-0.2.1-report.md L113](https://github.com/estyseesghosts/silvestris/blob/cb3fd8a558d7fddc5791085959fd9d2a96ab65a0/docs/silvestris-0.2.1-report.md#L113) · [Google · api design context](https://google.github.io/styleguide/rustguide.html#api-design-context)

**Phase exit.** All changes survive a fresh process. Scaling is correct on both axes, including custom Lotus components and inactive windows. Use the same fixtures and preference files when checking tiled layouts in phase 3.

**Epic documents**  [01 Release and toolbar](01-release-and-toolbar.md) · **02 Scaling** · [03 Workspace](03-workspace-console-and-targeting.md) · [04 Shared host](04-shared-host-and-assets.md) · [05 Release qualification](05-decomposition-and-release.md)
