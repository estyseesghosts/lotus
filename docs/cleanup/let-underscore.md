# Let-underscore inventory (I3)

At the start of I3, `xtask` rule S11 listed 75 production `let _ =` sites
and clippy's `let_underscore_*` baseline listed the same files' test modules
plus the integration tests below. Every site is gone: S11 reports nothing and
the clippy baseline entries are removed.

## Replacement categories

| Category | Replacement |
|---|---|
| Fallible operation whose failure matters | Propagate with `?`, or `if let Err(error) = ... { tracing::warn!(%error, "what failed") }` |
| Cleanup of a temporary file or directory | `remove_if_present(path) -> io::Result<()>` per crate: success on `NotFound`, the error otherwise; callers log at debug or, on an error path, keep the original error and report the cleanup one |
| `WeakEntity::update` / `WindowHandle::update` | `.ok();` only on these calls (the only error is "the entity is gone") |
| Channel send whose receiver may be gone | `if tx.send(x).is_err() { tracing::debug!("receiver gone; shutting down") }` |
| `thread.join()` | `if let Err(panic) = thread.join() { tracing::error!("<thread> panicked: {panic:?}") }` |
| Unused parameter | Removed, or renamed `_name` at its binding |
| `fmt::Write` into a `String` | `writeln!(...).expect("writing to a String cannot fail")` |
| `Window::draw` in tests | `window.draw(cx).clear(cx);` (the returned token must clear the arena) |
| Strong `Entity::update` returning a `bool` | The call is kept as a statement; the `bool` is "changed", not an error |

## Production sites (S11)

| File | Sites | Replacement |
|---|---|---|
| `crates/session/src/controlled_worker.rs` | 6 | kill/wait the worker child: log `Err` at debug; the failure report write logs too |
| `crates/session/src/mock_native.rs` | 5 | `create_dir_all` expect; sdmc writes print to stderr; guest `join` reports a panic; stall-file removal matches `NotFound` |
| `crates/session/src/shader_seed.rs` | 3 | staging and temporary cleanup through `cleanup::remove_*_if_present`, logged |
| `crates/session/src/native_session/native_session.rs` | 3 | stop a rejected replacement and record the crashed lifecycle: log `Err`; the test executable removal expects |
| `crates/session/src/host_resolve.rs` | 3 | temporary cleanup logs; the unused `package` binding is `_package` |
| `crates/session/src/worker.rs` | 2 | kill and reap log `Err` |
| `crates/session/src/supervisor/supervisor.rs` | 2 | scratch discard and the bounded task wait log `Err`/timeout |
| `crates/session/src/build.rs` | 2 | build-store cleanup logs `Err`; the failed child is reaped with a logged `Err` |
| `crates/session/src/artifacts.rs` | 2 | staged file cleanup through the helper, logged |
| `crates/session/src/source_debug.rs` | 1 | best-effort breakpoint removal logs `Err` |
| `crates/session/src/root_lock.rs` | 1 | `HostLock::drop` unlock logs `Err` |
| `crates/session/src/disassembly.rs` | 1 | temporary removal through the helper, logged |
| `crates/session/src/card_store.rs` | 1 | scratch staging cleanup through the helper, logged |
| `crates/session/src/asset_catalog.rs` | 1 | temporary removal through the helper, logged |
| `crates/runner/src/repro.rs` | 8 | markdown `writeln!` expects; failed-export cleanup through the helper, reported on stderr |
| `crates/input/src/synthetic.rs` | 4 | one `send` helper: a gone receiver is a debug message |
| `crates/input/src/controller_service.rs` | 1 | the input thread `join` reports a panic |
| `crates/gdb/src/connection.rs` | 1 | the detach reply write joins the cleanup result and is propagated |
| `crates/desktop/src/settings_window/settings_window.rs` | 5 | weak updates `.ok()`; strong `preferences.update` keeps its `bool` result |
| `crates/desktop/src/presence.rs` | 5 | IPC close, thread join, done send and recv timeout are each handled or logged |
| `crates/desktop/src/local_socket.rs` | 3 | stale socket removal through the helper with `?`; fallback directory creation and permissions propagate |
| `crates/desktop/src/regression_window.rs` | 2 | close `.ok()` on the window handle; weak update `.ok()` |
| `crates/desktop/src/record_test_window.rs` | 2 | as above |
| `crates/desktop/src/investigation_window.rs` | 2 | as above |
| `crates/desktop/src/settings_window/shared.rs` | 1 | weak update `.ok()` |
| `crates/desktop/src/settings_window/scope.rs` | 1 | weak update `.ok()` |
| `crates/desktop/src/settings_window/bindings.rs` | 1 | weak update `.ok()` |
| `crates/desktop/src/preferences.rs` | 1 | temporary removal through the helper, logged |
| `crates/desktop/src/main.rs` | 1 | `ShowWindow` returns the previous visibility, bound as `_was_visible` |
| `crates/desktop/src/lotus_window/shared_commands/shared_commands.rs` | 1 | weak update `.ok()` |
| `crates/desktop/src/lotus_window/file_panel_acceptance.rs` | 1 | the unused owner view is `_owner_view` |
| `crates/desktop/src/local_mcp.rs` | 1 | the sizing `GetTokenInformation` call must fail; success is an error |
| `crates/desktop/src/desktop_preferences.rs` | 1 | weak update `.ok()` |

## Test and in-crate test-module sites (clippy baseline)

| File | Sites | Replacement |
|---|---|---|
| `crates/mcp/src/server/lotus_server.rs` | 10 | test directory removal expects |
| `crates/desktop/tests/native_inspector.rs` | 7 | directory removal expects; the ignored debug calls are plain statements |
| `crates/desktop/tests/input_routing.rs` | 5 | directory removal expects |
| `crates/desktop/tests/responsive_controller.rs` | 4 | directory removal expects |
| `crates/desktop/tests/record_test.rs` | 1 | directory removal expects |
| `crates/runner/tests/native_recording.rs` | 2 | directory removal expects |
| `crates/cli/tests/cli_smoke.rs` | 2 | directory removal expects |
| `crates/session/tests/card_clone.rs` | 1 | `Host::drop` reports the removal error on stderr instead of panicking |
| `crates/session/tests/supervision.rs` | 1 | as above |
| `crates/desktop/src/lotus_window/shared_shell.rs` | 3 | test file removal expects |
| `crates/desktop/src/shared_host.rs` | 3 | directory removal and child reap expect |
| `crates/desktop/src/settings_window/appearance.rs` | 2 | the window-controls channel send logs a gone receiver |
| `crates/desktop/src/settings_window/controllers.rs` | 1 | test directory removal expects |
| `crates/desktop/src/ui_framework.rs` | 1 | test file removal expects |

The remaining clippy entries were the test modules of files already listed
above; they use the same replacements as their file's production sites, or an
expect for test-only cleanup.

## Verification

- `cargo xtask structure --rule S11` reports nothing.
- `cargo clippy --locked --workspace --all-targets` reports no
  `let_underscore_*` lint.
- `xtask/baseline.toml` no longer contains S11 or `let_underscore_*` entries.

## `.ok()` sites (S11 second half)

Appendix B also restricts `.ok()` to GPUI weak-handle `update`/`read_with`
calls. S11 now flags every other `.ok();` statement; these ten were repaired
by the E-I repair pass:

| File | What was discarded | Replacement |
|---|---|---|
| `crates/debugger/src/variables/materialize.rs` (2) | A DWARF register word read | Unreadable word leaves the register unknown; budget exhaustion stops further reads |
| `crates/desktop/src/inspection/decode.rs` | The address parse | The function returns `Option`; a failed parse is its `None` |
| `crates/desktop/src/inspection/gpu.rs` | A GPU activity deserialization | Logged at debug; the draw table stays usable |
| `crates/desktop/src/inspection/state.rs` | The offset-to-address conversion | The function returns `Option`; overflow is its `None` |
| `crates/desktop/src/inspector/inspector_pane/push.rs` | Resolving the session's debug defaults | Logged at debug with the session id |
| `crates/desktop/src/local_mcp.rs`, `local_socket.rs` | The probe handshake | Logged at debug; the endpoint is reported absent |
| `crates/desktop/src/settings_window/bindings.rs` | Parsing a binding action | The function returns `Option`; an unknown action is its `None` |
| `crates/input/src/synthetic.rs` | The scripted event receive | A timeout and a disconnect both mean no event |
