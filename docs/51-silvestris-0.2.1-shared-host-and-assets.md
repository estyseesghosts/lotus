# Silvestris 0.2.1 phase 4: shared host and assets

Final report for phase 4. Installed and client-first launches now share one
supervisor per storage root on Windows and Linux; content approvals are durable,
cached and revocable.

## Revisions

| Item | Revision |
| --- | --- |
| Lotus base | `c4dce4936d4bd135bb0612143226faff8acec603` |
| 4.1 root ownership | `0929083` |
| 4.2 one resolver | `47e0e46`, build profile paths `7a8fd54` |
| 4.3 durable assets | `8ae8257`, approval threading `e1b27ed` |
| 4.4/4.5 shared lifecycle | `eecc726` |
| Linux and launch-mode acceptance | `36b11d2` |
| X11 gesture acceptance | `977a297`, XTest fallback `b982b54` |
| AppImage packaging gate | `ea740f1` |
| Silvestris target | `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0` |
| Rust | `1.100.0` (`0ef1bc3`) |
| Desktop features | default `wgi`, `silvestris-ui`; the `xinput` no-Silvestris build also checks |

## What changed

**4.1 ownership.** Every `Supervisor` constructor takes one `host.lock` inside
the canonical storage root before opening cards, artifacts, settings, catalog or
worker roots. `ArtifactStore::open` deletes files of an expired catalog, which
is only safe once the root is owned. A second host on the same root — including
another spelling of it — fails `ResourceBusy` before mutation. The guard is held
until every session stops; the launcher's spawn coordination is a separate lock
that cannot mutate storage. See [10](10-multi-instance-and-storage.md).

**4.2 installed configuration.** `session::host_resolve` is the one resolver for
the AppRun/launch.ps1 scripts, both binaries, configure-only and headless MCP.
It preserves the Windows and Linux precedence tables, writes `host.json` once
atomically, never rewrites it on a normal read, re-resolves a bundled worker for
the current package, and layers fixtures for one launch only. Build profile
`output`, `elf`, `map` and `sources` stay relative to their project root because
`build::validate` rejects absolute outputs; only the root and tool program are
rebased. Scripts forward arguments instead of generating JSON.

**4.3 assets.** `assets.json` records local file and directory approvals through
one serialized writer with atomic replacement; a failed write is reported and
the handle is not shown as approved. `content/` is the application-owned
directory. The enumerated catalog is cached behind a dirty generation and one
bounded refresh worker, so filesystem scans never run on the controller loop or
GPUI; Settings runs approvals and revocations on the background executor too. A
snapshot whose generation moved while the scan ran is discarded, so revocation
stops future resolves immediately even if an older scan finishes later. See
[24](24-desktop.md#content-approvals).

**4.4/4.5 shared host.** `shared_host` holds portable lifecycle state, the
versioned compatibility check and activation requests. Windows keeps its
logon-SID named pipe (remote clients rejected) in `local_mcp`; Linux adds a
`0600` Unix socket in the user's private runtime directory in `local_socket`.
Ordinary and packaged Desktop launches start the host or ask a live one to
activate; `--mcp` is a stdio bridge on both systems; `--mcp-stdio` and
standalone `lotus-mcp` remain explicitly isolated. Closing the shared window
minimizes it and the host keeps serving; Quit records `quitting`, stops the
transport and sessions, flushes preferences and releases the root.

Endpoint discovery is the canonical root plus the local user. Backend, worker,
`allow_control` and configured asset/scenario handles are compared through a
versioned `host-state.json` before attaching, so a narrower request never
inherits broader authority and later catalog approvals do not rename the
endpoint. A root owned by a non-desktop host reports busy in about two seconds
instead of waiting out the startup timeout; unreaped zombie hosts are not
considered live. See [23](23-local-mcp.md).

## Verification

**Verified on Linux** (`Linux 7.3.6`, `rustc 1.100.0`, real X11 session):

- `tests/test_shared_desktop_linux.py` passed both launch orders: an ordinary
  launch became the host, then four concurrent stdio bridges reported its one
  windowed PID; after a kill, a bridge started the replacement host. A session
  created by one client was listed by
  another; investigations attached per connection; a leased capture kept its
  bytes across the losing launch; a second ordinary launch exited 0 after
  writing `activate-request`; `SIGKILL` left the socket on disk
  and the next launch rebound it and became ready; an isolated `--mcp-stdio`
  owner was refused as busy in under 15 s with no host spawned.
- `lotus-desktop --lib`: 192 passed, 0 failed, 1 ignored (with
  `LOTUS_MOCK_NATIVE`). `lotus-session --lib`: 105 passed, including concurrent
  approvals through one writer, durable revocation/re-add, intact refusal of
  unknown or newer approval documents, a stale scan snapshot that is not
  published, and a stalled scan that does not block cached reads or refresh
  requests and is retried after release.
- `tests/shared_desktop_lifecycle.py` holds the platform-neutral lifecycle
  assertions both acceptance tests call; window inspection and process control
  stay in the platform tests.
- Seven `host_resolve` unit tests passed, including concurrent first starts
  sharing one intact file, the Linux precedence table, launch-only fixtures,
  moved-package re-resolution and intact malformed documents.
- `tests/test_installed_launch.py` passed: first-run document creation, no
  rewrite on later starts, per-backend isolation, moved-installation worker
  re-resolution, and intact refusal of malformed and unknown-field documents. An
  explicit document carrying assets, an approved directory, a scenario, source
  roots, a build profile, custom artifact quotas, batch policy, named workers,
  renderer choice and worker overrides reached `ready`, reported the normalized
  handles in `host-state.json`, and stayed byte-identical. This case exposed the
  resolver turning a build profile's relative output into an absolute path that
  `build::validate` rejects; fixed in `7a8fd54`.
- `tests/test_packaged_appdir.py` passed for the AppImage layout run as an
  unpacked AppDir: AppRun Desktop hosted, WindowedMCP bridged to the same PID,
  SharedDesktop activated then replaced after a kill, MCP stayed isolated, no
  file was written in the package, and a moved directory with a space in its
  path started.
- The real artifact was assembled: `scripts/build-azahar.sh` built AZAHAR at
  `7b45415d…` and CITnLO at `64883d29…`; `scripts/package-linux.py` produced
  `LOTUS-v0.1.4-linux-x86_64.AppImage` (59,177,464 bytes, sha256
  `47bd3b0f…`) with appimagetool 1.9.1 and type2-runtime 20251108, both
  hash-matched to the script pins. `tests/test_appimage.py` passed on it:
  manifest and per-file hashes, worker pins and identities, library closure,
  the AppRun Desktop window, `ctr-cli --help`, MCP `initialize`, both workers'
  `--self-test` and native protocol runs, a moved path with spaces, an isolated
  `HOME`, and no writes outside the data directory, CWD or extraction.
  The build host was Fedora 45 (glibc 2.44), so the manifest records
  `minimum_glibc` 2.44 rather than the documented Ubuntu 24.04 baseline of
  2.39.
- `tests/test_host_ownership.py` passed with concurrent starts (four processes,
  one owner), a failed startup, an alias of the root, capture survival and
  reacquisition.
- `tests/test_shared_desktop_gestures.py` passed six consecutive runs plus a
  final recorded run over a real X11 server (host started with
  `WAYLAND_DISPLAY` removed). Chords use `libXtst` when the server routes XTest
  events; this XWayland session accepted `XTestFakeKeyEvent` but delivered
  nothing even to a private probe window, so the run used a window-directed
  `KeyPress`/`KeyRelease` with the same modifier state. Ctrl+B ran while a
  second bridge committed a `tile` workspace change with `expected_revision`:
  the commit landed at the next revision, the host PID was unchanged and
  `desktop.json` saved `sessions_open=false`. `WM_DELETE_WINDOW` left the window
  `Iconic` while the host, worker and other bridge kept serving; a second launch
  wrote and the host consumed `activate-request` with the same PIDs.
  Ctrl+Shift+Q exited the host, the worker and both bridges (exit 0) with stdin
  still open, cleared `host-state.json`, and the root was immediately
  reacquired.
- X11-only (`WAYLAND_DISPLAY` unset) and Wayland-only (`DISPLAY` unset) hosts
  both reached `ready`.
- `cargo check` for the default and `--no-default-features --features xinput`
  builds; `cargo clippy -p lotus-desktop --lib --bins` (one pre-existing unused
  dependency); `cargo fmt --check` clean.

Evidence: [acceptance log](silvestris-0.2.1/evidence/shared-host/linux-acceptance.log),
[X11 gestures](silvestris-0.2.1/evidence/shared-host/linux-gestures.log),
[AppImage](silvestris-0.2.1/evidence/shared-host/appimage.log),
[AppImage manifest](silvestris-0.2.1/evidence/shared-host/appimage-release-manifest.json),
[Windows cross-check](silvestris-0.2.1/evidence/shared-host/windows-check.log),
[state document](silvestris-0.2.1/evidence/shared-host/host-state.json),
[backend launch](silvestris-0.2.1/evidence/shared-host/backend-launch.log),
[installed and packaged](silvestris-0.2.1/evidence/shared-host/installed-and-packaged.log),
[report](silvestris-0.2.1/evidence/shared-host/report.json).

**Verified compiled for Windows, not executed here:** `cargo check -p
lotus-desktop --target x86_64-pc-windows-gnu --lib --bins` passes from a fresh
target directory with rustc 1.98.1 and Fedora MinGW GCC 16.2.1 (windres 2.46);
242 dependency crates compiled. The Windows leaf, pipe security, detached
spawn and activation path were reviewed against the existing
`tests/test_shared_desktop_mcp.py`, which now expects the second launch to
activate and covers 50 clients, worker/host PIDs, hide/activate, config
mismatch and disconnect. No Windows runtime is available here, so named-pipe
permissions, detached spawn, close and activation were not executed. Phase 5
must run that test and `test_appimage.py` on Windows and Linux.

## Limitations

- The X11 activation request is consumed, but the XWayland mutter session used
  here sometimes kept the window `Iconic` after `_NET_ACTIVE_WINDOW` and
  sometimes raised it (`Normal`); raising a minimized window is the
  compositor's focus-stealing policy. The gesture test asserts consumption and
  unchanged PIDs, not that the compositor raised the window.
- Wayland focus is requested through `xdg_activation`; the compositor may refuse
  without a recent input event. XTest key injection was not routed in this
  XWayland session, so the recorded gesture used window-directed key events
  rather than the server's input device path.
- The Windows build is cross-compiled, not run: pipe permissions, detached
  spawn, close and activation behavior are unexecuted here. Phase 5 requires a
  Windows host or VM for `tests/test_shared_desktop_mcp.py`.
- The accepted AppImage was built on Fedora 45 against glibc 2.44, not on the
  documented Ubuntu 24.04 release baseline (glibc 2.39); the manifest records
  the higher floor. Release publication still needs the baseline build.
