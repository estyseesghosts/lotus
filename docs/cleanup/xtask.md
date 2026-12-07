# `cargo xtask`: repository automation

`xtask` is a workspace binary crate with no dependency on any workspace
crate, GPUI, or Silvestris. It owns the checks that were previously run and
recorded by hand. Run `cargo xtask --help` for the short form.

## Commands

`check` runs the toolchain check (`X-TOOLCHAIN`), `cargo fmt --check`
(`X-FMT`), the structural rules S01–S18, hygiene H01–H05, dependency rules
D01–D04, the clippy ratchet (`X-CLIPPY`), and
`cargo test --locked --workspace --lib --bins`. It must pass on every
commit. `--remote` also requires evidence tags to exist on `origin`;
`--json` prints findings as JSON lines.

`test` builds `lotus-mock-native`, then runs
`cargo test --locked --workspace --all-targets` and `--doc`.

`win-check` compiles `lotus-desktop` for `x86_64-pc-windows-gnu` with both
input backends (`wgi`, then `xinput`) plus the headless crates. Compile
only; phase K owns Windows runtime acceptance.

`commits <range>` checks out every commit in the range into a temporary
worktree under `target/xtask-commits/`, runs `check` on each, and enforces
the subject (`<task-id>: …`), `Fails-before:` trailer for fix commits, and
the commit-size rule (warn above 600 non-test Rust lines, fail above 1500
without a `Large-change:` trailer). `--keep-going` continues past failures.

`ratchet --init` writes every current violation to `xtask/baseline.toml`;
`ratchet --update` may only delete or lower entries. `check` fails on new,
worse, or silently improved entries.

`structure --report` prints per-function, per-type, and per-file
measurements in finding shape (same `RULE path:line message` records).

`accept linux [--native] [--display x11|wayland]` builds the binaries,
starts Xvfb (with a window manager when present) or a headless Wayland
compositor, runs the Python harnesses under `tests/`, and writes one log
per harness plus `summary.json` under `target/xtask-accept/<timestamp>/`.
A harness that prints a skip marker is recorded as `skipped`, never a
pass. `--native` adds the native-worker harnesses.

`coverage` runs `cargo llvm-cov` and compares per-crate line coverage
against `[coverage]` in `xtask/baseline.toml` (no drop over 0.5 points).
`--record` writes the measured values.

`mutants` runs `cargo mutants` on the `[mutation_targets]` files in
`xtask/structure.toml` and fails on any surviving mutant not listed in
`xtask/mutants-allow.toml` with a reason.

`ci` is `check` + `test` + `win-check`. `setup` prints install commands;
it never runs them.

## Rule reference

| ID | Checks |
|---|---|
| X-TOOLCHAIN | `rustc -vV` equals `rust-toolchain.toml`'s channel |
| X-FMT | `cargo fmt --all -- --check` |
| X-CLIPPY | clippy with workspace lints, ratcheted per `(lint, file)` |
| X-TEST | unit tests in `check`; all targets and doc tests in `test` |
| X-WIN-CHECK | `cargo check` for `x86_64-pc-windows-gnu`, both input backends |
| S01 | Inherent `impl T` only in `T`'s file |
| S02 | Non-leaf module files hold only declarations and re-exports |
| S03 | Functions ≤ 80 lines (production), ≤ 120 (tests) |
| S04 | Stateful types ≤ 16 fields, ≤ 30 methods |
| S05 | ≤ 800 production lines per file |
| S06 | No glob imports except the GSG exceptions |
| S07 | One module per `use` |
| S08 | `use super::X` only for items defined or re-exported by the parent |
| S09 | No `cfg(test)` inside production function bodies |
| S10 | No bare block statements |
| S11 | No `let _ =` in production; `.ok()` only on weak-handle calls |
| S12 | No poison recovery; no `std::env::set_var` |
| S13 | Key-handling APIs only in the keyboard allowlist |
| S14 | Every `pub mod` in a library root is used outside the library |
| S15 | Underscore-named bindings are never read |
| S16 | No pure forwarding functions |
| S17 | Composition-root types named only in their own file, `main.rs`, tests |
| S18 | Lowercase hex literals; invisible characters escaped |
| S19 | No tuples of 3+ elements in fields/returns/aliases (phase I) |
| H01 | Repo-root allowlist |
| H02 | No agent transcripts |
| H03 | SHAs and tags in records resolve (tags also on `origin` with `--remote`) |
| H04 | No mojibake |
| H05 | No new large files outside evidence |
| D01 | One Silvestris git source, equal to `config/pins.toml` |
| D02 | No unused dependencies |
| D03 | No duplicate dependency declarations across target tables |
| D04 | No `gpui` in the headless crates |

The ratchet lives in `xtask/baseline.toml`. Permanent exceptions live in
`xtask/exceptions.toml`; each entry cites a GSG exception anchor, and no
entry is allowed for S01.
