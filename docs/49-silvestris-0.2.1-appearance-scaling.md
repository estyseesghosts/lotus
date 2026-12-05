# Silvestris 0.2.1 phase 2: appearance and scaling

Final report for phase 2 of the Silvestris 0.2.1 migration. The work is one
branch of reviewable commits based on the phase-1 migration tip. Tests were
run on the pinned toolchain and the live captures on a private X11 display.

## Exact controls

| Item | Revision |
| --- | --- |
| Lotus phase-1 base | `e7375aa6bf85e7be9abd312a516e0613840f09d4` |
| Preferences owner and writer | `f9d10fc` |
| Startup, Appearance and View scale | `8930043` |
| Geometry and typography at owners | `b877ffd` |
| Inspector surface and tree restore | `c1a48ba` |
| Gauge strip, tile header, divider baseline | `e8b96cb`, `9f24768`, `9618fe3` |
| Registry observation and auxiliary bodies | `51c9550`, `364f3cb` |
| Verification tests | `c573df2`, `e61389b` |
| Deferred field before Quit | `b2cdb44` |
| Capture tooling | `9a6d46e` |
| Evidence | `5264b07` |
| Silvestris target (`v0.2.1`) | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Rust pin | `1.98.1`, pinned host `x86_64-pc-windows-gnu` |
| Observed host | Linux `x86_64-unknown-linux-gnu`, `rustc`/`cargo 1.98.1` |
| Desktop features | default `wgi`, `silvestris-ui`; `test-support` on the dev entry |
| Live display | nested headless mutter 51.1 with its own Xwayland, `GPUI_X11_SCALE_FACTOR=1` |

## Task 2.1 one `desktop.json` writer

`crates/desktop/src/desktop_preferences.rs` is the application-lifetime
owner. `ui_framework::initialize_with` installs it before any window exists;
windows hold the same `Entity`, not a `Store` clone, and request field-level
mutations. A mutation compares the typed values and the flattened UI extras
before scheduling anything, so a redundant control commit does not write. The
original JSON map, flattened `silvestris` extras and unknown fields survive
through `Store::snapshot`; a malformed, unreadable or unsupported existing file
leaves `Store::path` empty, applies edits in memory and never writes.

Snapshots go to one `PersistQueue` per destination. The queue coalesces the
latest owned document, runs the filesystem work on the background executor
after a 500 ms settle, and drops a revision older than one already committed.
`write_atomic` writes a sibling temporary file, `sync_all`s it, renames it over
the destination and, on Unix, syncs the directory. A failed write leaves the
previous file intact and sets `last_error`; the main window shows a dismissible
banner and a later success clears it. Quit flushes through
`cx.on_app_quit` → `desktop_preferences::flush_on_quit`, which runs the
Silvestris flush hooks, publishes the newest snapshot and drains every queue;
the shared-host Quit action calls `cx.quit()` and reaches the same path. A
Settings text field defers its value until submit or blur, so Quit first calls
`settings_window::flush_pending`, which reads every dirty field, parses and
validates it through the same registry path, and only then publishes the queue
snapshot. The old synchronous UI save calls are gone; the remaining 150 ms
timer is the status poller, not a save.

Tests (`c573df2` plus the later verification commits): two windows editing different fields; four drag values then a
theme then Quit; a controllable recording writer where both edits are scheduled
before settling and the newer document must commit last; a forced first write
failure followed by a successful retry; malformed bytes preserved; a fresh
process reading the finished file; dismissal no forgetting; a dirty Settings
field published before Quit flushes; a failed write rendering its dismissible
banner; a saved pinned inspector docking on the next start. `preferences.rs` keeps the existing migration, registry-bounds and
atomic-replacement tests.

Not repeated here: Windows `MoveFileEx` replacement and caption behaviour; the
Linux rename and sibling-temporary path are verified.

## Task 2.2 one scale through startup, Appearance and View

`SharedUiPreferences.scale` stores the framework `ScalePreferences`. Missing
fields default to 100 % with `FollowInterface`; a present percentage outside
75–200 disables saving exactly like any other invalid known field (test
`an_out_of_range_scale_is_an_invalid_known_field`). The CLI theme still wins
over the saved theme (`a_cli_theme_wins_and_the_saved_theme_is_the_default`),
and the saved Geist window-control side is applied with the scale and tested at
start-up.

`initialize_with` reads the document once, runs `silvestris::init`, then applies
the saved scale and side with `scaling::set_preferences` /

`theme::set_window_control_side` before the first window opens. The main and
Settings windows share the same entity; Settings mounts one retained
`ScaleSection` entity in the global General/Appearance page only, so a card or
live secondary scope cannot change the application scale
(`the_scale_section_is_not_mounted_for_a_card_target`).

`scale_commands` are installed on the application registry created by the main
window, `menu_entries()` are inserted into View, and the suggested chords are
bound only in `LotusCommands` with a mounted `CommandScope`. The section
callback applies the framework value, stores the same value and refreshes the
descriptors. Menu and chord edits flow through the registry's completion path
into `adopt_runtime_scale`, which compares before saving. Tests cover linked and
independent edits, reset, a Settings edit surviving a fresh process in the same
serialized mode, View entries and chords sharing the registry, increase and
decrease disabled on both axes at both boundaries, View's Reset All returning both axes to
the baseline and persisting it, and an already-open inactive window adopting
the new scale without owning a private copy.

## Task 2.3 geometry and text at their owners

`ui_scale.rs` exposes `ui_length`/`ui_px` for authored interface geometry and
`font_length`/`font_px` for glyph sizes and absolute line heights.
`baseline_length` converts a measured logical length back for storage. Measured
window and pointer coordinates do not pass through the helpers.

The surviving Lotus-authored metrics resolve once in the workspace plan:
28 px tile header, 12 px screen and tile gaps, 24 px content padding, 112 px
gauge column, 6 px gauge gap, 64 px expanded telemetry, 32 px split grip,
120 px detail column, plus the theme's regular/small/mini/metadata/mono text
sizes. Panels, gauges, settings rows, source-list accessory slots, the tile
header and auxiliary window bodies use the same helpers. The legacy split gap
and divider arithmetic stays tagged for phase 3; the framework's own
`Shell`/`WindowFrame` inputs remain in baseline units and are not scaled twice.

`shared_layout` caches the plan against the scale revision and viewport width,
and event handlers read that measured plan, so hit tests and the drawing use the
same spans. A rescale keeps the selected source row by its stable id
(`a_scale_change_keeps_the_selected_source_row`); scroll offset stays with the
framework's scroll handle. A divider drag converts the logical delta with `baseline_length`
before storing it; the tester drags at UI 150 %, asserts the stored width stays
in baseline pixels, the drawn span is 1.5×, and a restart does not compound it.

The required UI 150 % / font 100 % / device scale 1.25 test lives in
`lotus_window.rs` (`ui_and_font_scale_are_independent_and_guest_geometry_is_absolute`);
`ui_scale.rs` repeats it through the public helpers and adds the 75/200 and
200/75 extremes. Guest 320×240 mapping is unchanged by either preference or by
DPI.

### Per-window measurement inventory

| Window / region | Who resolves the measurement |
| --- | --- |
| Main frame, title bar, unified toolbar band | Silvestris `WindowFrame`; baseline units, not rescaled by Lotus |
| Workspace plan (header, gaps, padding, gauges, telemetry, grip, detail column) | `Metrics::resolve` once per plan; UI percentages |
| Sidebar and inspector spans | `Shell` measures from baseline preferences; handlers read the cached measured plan |
| Sidebar rows and status artwork | Framework source list; Lotus accessory slot and 16 px glyph through the helpers |
| Workspace text | Theme type sizes through `font_length`; no global multiplier |
| Guest screens, Fit/Native/Double, touch transform | Guest/logical coordinates and device DPI; never UI-scaled |
| Settings frame and pane sizing | Silvestris `PreferencesHost`; Lotus passes baseline width, chrome height and 200 px form label width |
| Settings rows, scale section, form gaps | Lotus `ui_px`/`font_px`; `ScaleSection` retained entity |
| File panel | Silvestris file panel; its state is persisted, its metrics framework-owned |
| Inspector content | Measured dock/overlay width; headings and rows through theme text sizes and the helpers |
| Investigation, regression and recording windows (Windows) | Silvestris frame; Lotus body widths through `ui_px` |
| Status bar | Theme small/mono sizes through `font_px` |

### Measured before/after

Baseline units converted at the captured settings:

| Metric | 100 % | UI 150 % | UI 75 / font 200 | UI 200 / font 75 |
| --- | --- | --- | --- | --- |
| Tile header (28) | 28 | 42 | 21 | 56 |
| Content padding (24) | 24 | 36 | 18 | 48 |
| Gauge column (112) | 112 | 168 | 84 | 224 |
| Expanded telemetry (64) | 64 | 96 | 48 | 128 |
| 13 px glyph | 13 | 13 at font 100 (19.5 when text follows 150) | 26 | 9.75 |

Live captions agree with the single conversion: at linked 150 % the sidebar
divider moves from x 287 to x 419, the toolbar band from 95 to 119, and the
Settings window from 668×733 to 1002×1077.

## Task 2.4 theme roles and visual parity

`Palette` now distinguishes `sidebar`, `inspector`, `content`, `action_hover`,
`action_pressed`, `focus_ring` and the status/debug meanings. Inspector
backgrounds use `colors.inspector`, console backing uses `colors.canvas`, and
interactive rows use the framework hover/pressed materials; push buttons keep
their push material. Typography comes from the active theme: UI face for
labels, mono for registers and code, and the Silvestris heading, table-header
and medium-weight helpers. Four-theme tests assert family faces, true medium
faces, body/secondary contrast on every Lotus surface, and selected, inactive
selected, hover, disabled and focus visibility.

Live acceptance (`docs/silvestris-0.2.1/evidence/scaling/`):

| Configuration | Captured | Observation |
| --- | --- | --- |
| 100 linked, 1280×880 | main, inspector, Actions menu, Settings overview, Appearance | Telemetry and CPU inspector readable; Appearance shows Interface 100 and “Text follows the interface at 100 %” |
| 150 linked, 1280×880 | same set | Sidebar 419, inspector docked at 630 logical, Appearance shows Interface 150 and matching text; no clipping |
| 75 UI / 200 font, 1280×880 | main, Actions menu | Inspector readable at 26 px text; toolbar labels and the source row overlap horizontally. Framework-owned cells stay UI-scaled, so this extreme is a framework layout limit, not a Lotus multiplier to add |
| 200 UI / 75 font, 720×560 | main | The pinned inspector becomes a full-width overlay because sidebar + workspace + inspector cannot fit; toolbar collapses to four session controls plus overflow |

The Appearance page is the General category; the scale section is not a
separate pane, which is why the capture clicks General rather than a tab.

### Hand-off to phase 3

- Measured header 28 baseline; telemetry column 112 baseline; expanded
  telemetry 64 baseline; content padding 24 baseline.
- Shell minima from `ShellGeometry::LOTUS_LEGACY`: sidebar 200–440, inspector
  300–760, workspace 320, rail 52, hysteresis 16. These are baseline units and
  must be resolved once per plan.
- At 720 logical with UI 200 the pinned inspector overlays and the sidebar is
  not measurable; tiled layouts must budget the same spans at their own scale.
- The 75/200 label overlap is the unresolved framework-toolbar/source-row case;
  it needs a framework fix, not another scale multiplier.

## Phase exit

- `cargo +1.98.1 test --locked -p lotus-desktop --lib`: 159 passed, 0 failed,
  1 ignored.
- `cargo +1.98.1 clippy --locked -p lotus-desktop --all-targets -- -D warnings`:
  pass.
- `cargo +1.98.1 fmt --all`: clean.
- Live captures prove the saved scale is applied before the first window, the
  linked 100/150 windows present correctly, both extremes produce their expected
  conversions, and the Appearance pane and menu remain reachable.
- Still to repeat at release: Windows write/rename and captions; a four-theme
  captured gallery (the contrast/type matrix is headless); keyboard chord
  delivery on a live host (Xwayland did not deliver XTest keys; the headless
  command test covers persistence).

## Verification log

Commands run on the worktree at the phase-2 tip:

| Command | Result |
| --- | --- |
| `cargo +1.98.1 test --locked -p lotus-desktop --lib` | 159 passed, 0 failed, 1 ignored |
| same, `-- --test-threads=1` | 159 passed, 0 failed |
| `LOTUS_MOCK_NATIVE=… cargo +1.98.1 test --locked -p lotus-desktop --test responsive_controller` | 7 passed |
| `LOTUS_MOCK_NATIVE=… cargo +1.98.1 test --locked -p lotus-desktop --test input_routing` | 6 passed |
| `cargo +1.98.1 clippy --locked -p lotus-desktop --all-targets -- -D warnings` | clean |
| `cargo +1.98.1 fmt --all -- --check` | clean |
| `python3 tools/capture_scaling_matrix_linux.py … 100-linked` after the Python-guide wrap | captures regenerated |
| `python3 -m py_compile tools/capture_scaling_matrix_linux.py` | clean |
| `bash -n tools/nested_x11_run.sh` | clean |

Style review: the Rust changes use `Result` for I/O, `expect` at invariants,
named fields, `#[must_use]` on getters, and no dropped save error; the capture
tool stays inside the Python guide's 80-column limit and avoids the deprecated
Pillow accessor. The report cites only tests and evidence files that exist in
this tree (checked by matching every cited `snake_case` name against
`crates/desktop/src` and every evidence path against the capture report).

## Audit scenarios carried forward

| Scenario | Owner |
| --- | --- |
| Tiled consoles at non-default scale | Phase 3 |
| Split-gap and divider arithmetic removal | Phase 3 |
| 75/200 framework toolbar and source-row overlap | Phase 3 / Silvestris |
| Single-session identity, screens, routing, stale gestures, out-of-order publication, rendered diagnostics, modal epoch, Fit | Phase 3 |
| Configuration and authorization | Phase 4 |
