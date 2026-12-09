# Boolean parameter decisions (I6)

`cargo xtask structure --report bool-params` lists 48 public functions with a
`bool` parameter. Each keeps the bool because its name states the two states at
the call site (GSG §Prefer enum over bool in APIs allows that); the comment at
the definition repeats the reason for a reader who jumps there.

| Function | File | Parameter | Why it stays |
|---|---|---|---|
| `inspect` | `crates/debugger/src/variables/variable_inspector.rs` | `thumb` | the address carries its instruction mode |
| `parse_integer` | `crates/desktop/src/debugger_palette.rs` | `signed` | the field is signed or unsigned |
| `set_preview_visible` | `crates/desktop/src/desktop_controller/controller_handle.rs` | `visible` | shows or hides it |
| `reconcile` | `crates/desktop/src/input_routing.rs` | `lost_events` | the reply reports lost events |
| `sync_layouts` | `crates/desktop/src/input_routing.rs` | `force` | skips the cached check |
| `cycle` | `crates/desktop/src/inspection/panel.rs` | `forward` | moves to the next or previous panel |
| `field` | `crates/desktop/src/inspector/command_palette.rs` | `search` | renders the search field instead of the list |
| `gdb_view_model` | `crates/desktop/src/inspector/gdb_panel.rs` | `controlled` | the host grants control |
| `command` | `crates/desktop/src/inspector/gpu_capture.rs` | `resources` | copies resources or only headers |
| `set_layout` | `crates/desktop/src/inspector/inspector_pane/inspector_pane.rs` | `docked` | the pane is docked or floating |
| `gate` | `crates/desktop/src/inspector/panel_input.rs` | `running` | the worker is running |
| `install` | `crates/desktop/src/keymap.rs` | `shared_host` | this launch owns the shared host |
| `new` | `crates/desktop/src/lotus_window/shared_commands/shared_commands.rs` | `shared_host` | this launch owns the shared host |
| `state_dot` | `crates/desktop/src/lotus_window/shared_helpers.rs` | `primary` | the row is a primary session |
| `gauge_edge` | `crates/desktop/src/lotus_window/shared_helpers.rs` | `vertical` | the gauge runs vertically |
| `apply_host_facts` | `crates/desktop/src/lotus_window/shared_navigation.rs` | `preview_visible` | previews are shown |
| `small_button_helper` | `crates/desktop/src/lotus_window/shared_shell.rs` | `enabled` | the control is enabled |
| `derive` | `crates/desktop/src/presence.rs` | `hide_titles` | titles are hidden by preference |
| `open` | `crates/desktop/src/settings_window/settings_window.rs` | `control` | the host allows control |
| `activation` | `crates/desktop/src/ui_metrics.rs` | `active` | turns it on or off |
| `set_visible` | `crates/desktop/src/workspace_pane/console.rs` | `visible` | shows or hides it |
| `console_drag` | `crates/desktop/src/workspace_pane/gestures.rs` | `placed` | the drag is placed |
| `set_tile_over_sidebar` | `crates/desktop/src/workspace_pane/workspace_pane.rs` | `over` | the tile is over the sidebar |
| `reconcile` | `crates/input/src/router/router.rs` | `lost_events` | the reply reports lost events |
| `button` | `crates/input/src/synthetic.rs` | `pressed` | the button is pressed or released |
| `unfired_trigger` | `crates/runner/src/assertions.rs` | `lost` | the trigger was lost |
| `pin` | `crates/session/src/artifacts.rs` | `pinned` | pins or unpins |
| `decode` | `crates/session/src/disassembly.rs` | `thumb` | the address carries its instruction mode |
| `preview_with_policy` | `crates/session/src/native_session/preview.rs` | `nonblocking` | does not wait for a frame |
| `set_priority` | `crates/session/src/policy.rs` | `_raised` | unused in this branch |
| `set_priority` | `crates/session/src/policy.rs` | `raised` | the parameter name states the two states |
| `measure` | `crates/session/src/policy.rs` | `enabled` | the control is enabled |
| `reserve_rewind` | `crates/session/src/policy.rs` | `enable` | enables or disables it |
| `reserve` | `crates/session/src/policy.rs` | `enable` | enables or disables it |
| `commit` | `crates/session/src/policy.rs` | `active` | turns it on or off |
| `pin_artifact` | `crates/session/src/supervisor/asset_service.rs` | `pinned` | pins or unpins |
| `request_focus` | `crates/session/src/supervisor/presentation_focus.rs` | `focus_priority` | requests high-priority focus |
| `focus_audio` | `crates/session/src/supervisor/presentation_focus.rs` | `enabled` | the control is enabled |
| `set_focus` | `crates/session/src/supervisor/presentation_focus.rs` | `focus_priority` | requests high-priority focus |
| `update_workspace` | `crates/session/src/supervisor/workspace_authority.rs` | `allow_control` | the host allows control |
| `coverage` | `xtask/src/accept.rs` | `record` | records coverage |
| `run` | `xtask/src/accept.rs` | `native` | runs the native tests |
| `run` | `xtask/src/commits.rs` | `keep_going` | continues after a failure |
| `findings` | `xtask/src/hygiene.rs` | `remote` | includes remote state |
| `emit` | `xtask/src/report.rs` | `json` | selects JSON output |
| `print` | `xtask/src/structure/measure.rs` | `json` | selects JSON output |
| `print` | `xtask/src/structure/reports.rs` | `json` | selects JSON output |
| `walk_items` | `xtask/src/structure/source.rs` | `is_test` | the caller marks test code |
