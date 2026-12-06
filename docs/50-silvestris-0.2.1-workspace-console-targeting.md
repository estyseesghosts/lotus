# Silvestris 0.2.1 phase 3: workspace, consoles and targeting

Final report for phase 3. The public workspace contract is unchanged; the
desktop split renderer and the session placement tree now sit on the pinned
Silvestris model and tiling widget.

## Revisions

| Item | Revision |
| --- | --- |
| Lotus base | `c4dce4936d4bd135bb0612143226faff8acec603` (migration branch tip `b2a9add`) |
| 3.3 model-backed workspace | `f0021c4` |
| 3.3 old/new serialized proof | `003d479` |
| 3.1 committed per-console presentation | `9e0cb67` |
| 3.2 captured content targets and epoch checks | `5419052` |
| 3.4 widget bridge | `9680869` |
| 3.5 consoles and 3.6 paint observations | `4961af6` |
| 3.6 stall/stop/replacement coverage | `0054bf4` |
| Silvestris target (`v0.2.1`) | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| GPUI | `6b720973027999bae402df23d469026f4cced988` |
| Rust pin | `1.98.1` |
| Desktop features | default `wgi`, `silvestris-ui`; the wgi-only build also checks |

## What changed

**3.1 targeting.** `Targeting::resolve` produces one read-only projection from
a committed snapshot plus session summaries: focused console, explicit row,
selected record, inspector target with epoch and the displayed session in each
viewport. The toolbar, bottom bar, title, keyboard target and Screens radio all
read that projection. Global Run/Pause, Step, Stop and Open use the focused
presentation; row actions keep the captured row and the inspector follows its
own follow/pin rules. Screens commits are `SetScreenLayout` for the focused
viewport; each console keeps its committed arrangement across focus and swap.

**3.2 content targets.** `Command::OpenFile` and `Command::Load` carry a
GPUI-free `OpenTarget`: an existing captured target or an explicit create. The
session boundary keeps the named ID and epoch. `Supervisor::load_at` and
`run_at` take the native-session operation lock, then verify identity, epoch and
the lease before pausing, cancelling input or loading/running. A stale request
is a recoverable failure with no content mutation and no fallback worker. The
unversioned `load` remains for callers whose contract supports it.

**3.3 model-backed workspace.** `lotus-session` depends directly on
`silvestris-tiling-model` at the same SHA and the pin check covers it. The
internal placement tree is `WorkspaceController` with `two_pane()`; stable
typed view IDs map to live session IDs and screen metadata is separate from
content epoch. `Supervisor` remains the only public commit authority: it clones
a candidate model plus per-session metadata, applies the whole request,
validates the final arrangement and publishes model and metadata together.
Failed candidates are discarded, semantic no-ops do not advance the revision,
and one Lotus transaction advances the public revision once. `tile`, `single`,
`untile`, `swap`, `set_axis`, `set_ratio`, `set_screen_layout`,
`focus_viewport`, `unregister`, `get` and `resolved` keep their serialized
forms. `workspace_ab` proves the old and new internals serialize identically for
the same operation sequence.

**3.4 bridge.** `WorkspaceBridge` treats the widget as a projection of the last
acknowledged public revision. Widget revisions and public revisions advance
independently. One local widget change becomes one public operation with the
captured base revision; outstanding proposals gate the next gesture. Pointer-
down on a row, header or divider records the public revision in a sidecar; an
external commit clears the gesture and stops the active framework drag, and a
late release carrying the old base is refused. Accept installs the returned
projection; reject restores the acknowledged one. `set_controller` reconciliation
restores focus held outside the workspace and does not emit a second `Changed`.

**3.5 consoles.** One `ConsoleView` per placed session owns preview handles,
focus, measured Fit/effective `Auto` arrangement with hysteresis, the window
zoom choice, gauges, touch rectangle and session telemetry. `ConsoleProvider`
stages presentation before render; it cannot borrow `LotusWindow` while the
workspace renders. Empty, single and split states all use one mounted
`TiledWorkspace`. The two-pane policy keeps its tab strip hidden. Sidebar
candidates and tile headers use the shared drop machinery, and a placed header
dropped on the sidebar untiles it. The pure `console_policy` uses the model
solver on both candidate axes and the held choice; final bounds come from the
framework. The Fit floor of 0.5 is gone: positive space may clip, zero or
non-finite space has no drawable or touchable rectangle. Touch comes only from
the drawn 320x240 bottom screen; the top stays 400x240. A shrink keeps both
placements and shows the focused fallback; growing restores both.

**3.6 paint observations.** The window forwards `WorkspaceEvent::Visibility` to
the preview scheduler. Until the first measured layout it uses the logical
workspace as the bootstrap, so the first capture needs no existing frame. The
controller records a visible-set generation; a reply is published only if its
session, epoch and generation still match. A hidden pane is removed from the
scheduled set, its held touch is released and its stale observation is cleared.
Each console records its observation in a paint callback: session, observed
epoch, native preview identity, committed layout revision, measured bounds,
requested and painted screens, scale and which images were drawn. Painting only
writes the shared record; `poll` coalesces it into `rendered_workspace`, so
diagnostics cannot sustain a render loop.

## Verification

- `cargo test -p lotus-desktop --lib`: 189 passed, 1 ignored. Includes the
  mounted A/B test (MCP `single(B)` with A selected: B's pixels, epoch, Run
  label and Screens radio; A stays selected) and a two-worker live test covering
  horizontal and vertical splits, 0.3 and 0.7 ratios, distinct per-console
  screens, `Auto`, the focus fallback at 300x300, recovery at 1280x880, held
  touch release, unchanged controller assignment/inspector target, hidden-pane
  capture retirement and two-worker survival after untile. The same test stalls
  one preview across a visible-set change, stops the other session, and asserts
  the late frame is counted as `stale_dropped` rather than published, the
  survivor resumes, and a replacement worker joins the split with its own pid.
  (**verified compiled**, mock workers via `LOTUS_MOCK_NATIVE`.)
- `cargo test -p lotus-desktop --tests`: all integration suites green, including
  `responsive_controller` (7) and `input_routing` (6).
- `cargo test -p lotus-session --lib`: 88 passed; `workspace_ab`: 1 passed.
- `cargo clippy -p lotus-desktop --lib --tests` and `cargo fmt --all --check`:
  clean.
- `cargo check -p lotus-desktop --no-default-features --features wgi`: clean,
  so the portable renderer still builds.
- `scripts/verify-pins.ps1`: the Silvestris, GPUI and model pin checks pass. The
  three failures are environmental: no `vendor/azahar` checkout and the host is
  Linux `x86_64-unknown-linux-gnu` with rustc 1.100.0 instead of the pinned
  Windows host and 1.98.1.
- `tests/test_windowed_mcp.py` now requires each rendered record to carry the
  committed revision, a positive measured rectangle, both screen images, a
  concrete painted arrangement and the summary epoch. It was not run here:
  this host has no live display or packaged window. (**proposed** until run.)

## Known limits

- The portable `--no-default-features --features wgi` renderer keeps the old
  split path; it is compiled but is not the shipping desktop and gets no new
  tests in this phase.
- The 3.6 stall/stop/replacement scenario is covered by the live mock-worker
  window test, not by the windowed MCP script, which was not run here.
- A single console keeps the shell's expandable telemetry panel; only split
  consoles carry gauge edges. Per-console empty and crashed states are text
  placeholders; loading and failure-report actions remain in the session list.
