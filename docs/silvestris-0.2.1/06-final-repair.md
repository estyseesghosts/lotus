# Lotus: finish the Silvestris 0.2.1 migration and clean up the codebase

This plan is a list of tasks for the engineer who will implement it. Do the tasks in order. Each one says why it exists, which rule and which source line it rests on, exactly what to do, what to hand in, what not to do, and how the change can go wrong.

## Goals

1. **Finish the Silvestris 0.2.1 migration.** Every deliverable in `docs/silvestris-0.2.1/01`–`05` must be implemented as written and backed by evidence from this repository. That evidence comes first from Linux and from Windows at the very end.
2. **Clean up the codebase properly, following the Google Rust Style Guide.** That means real owners with narrow interfaces, not one large type cut into more files. It also means guardrails (`cargo xtask`, lints, structural checks and tests) that stop the codebase from drifting back.

## Out of scope

The following are not part of this plan:

- New emulator features.
- Accuracy work.
- Protocol or worker changes.
- Redesigning the card lifecycle.
- Adopting Silvestris widgets that the migration documents do not require. Appendix C records those so they are not forgotten.

## Baselines and how to read the citations

| Item | Value |
|---|---|
| Lotus | `46f7244` on `migration/silvestris-7085bc9a`. The real migration base is `c4dce49`. **No commit 7085bc9a exists in this repository.** |
| Silvestris | v0.2.1, `cb3fd8a558d7fddc5791085959fd9d2a96ab65a0`, cross-checked against the 0.2.1 source tarball |
| Style guide | Google Rust Style Guide. A copy is in the repo as `rust_style_guide.html`; task B1 moves it to `docs/reference/`. |
| Toolchain | `rust-toolchain.toml:7` pins `1.98.1`. `Cargo.toml:22` sets `rust-version = "1.98"`. |

**How citations are written:**

- **`GSG §Title (#anchor)`** is a section of the Google Rust Style Guide. The anchor is the `id` in the HTML copy.
- **`path:line`** is a Lotus source line at `46f7244`. Line numbers drift as you work. Before you edit a cited line, find it again with `git grep` on the code shown in the citation. Never edit "the line number" blindly.
- **`silvestris:path:line`** is a path inside the Silvestris 0.2.1 tarball, relative to `silvestris-0.2.1/`.
- **"Phase doc N.M"** is a task in `docs/silvestris-0.2.1/0N-*.md`.

## Task index

| Phase | Tasks | Purpose |
|---|---|---|
| 0 | Rules | Rules that apply to every task. Read them before you start. |
| A | A1–A8 | Guardrails first: toolchain, `cargo xtask`, lints, structural checks, the ratchet, test tooling, CI |
| B | B1–B3 | Repository hygiene and truthful records |
| C | C1–C5 | Finish retiring the old renderer: delete dead code and the residue it left behind |
| D | D1–D6 | One keyboard system: a single command registry, no raw shortcut handlers |
| E | E1–E5 | Shared host, transport, lifecycle and asset correctness |
| F | F1–F4 | Workspace-bridge, input and inspection-selection correctness |
| G | G1–G4 | Tests that run production code paths |
| H | H0–H11 | Real decomposition into owners |
| I | I1–I8 | Style-guide sweeps that bring the ratchet to zero |
| J | J1–J6 | Finish the migration's acceptance on Linux |
| K | K1–K4 | Windows build and acceptance, done last |
| Appendices | A–C | Defect traceability, the xtask rule reference, and recorded out-of-scope items |

## Execution order

Do the phases in this order. Inside a phase, do the tasks in number order unless a task's **Depends on** line says otherwise.

1. A1–A8 (guardrails)
2. B1–B3 (hygiene)
3. C1–C5 (dead code)
4. **G2** (the detached controller harness). It is pulled forward because D, F1 and G1 test through it.
5. D1–D6 (keyboard)
6. E1–E5 (lifecycle and transport)
7. F1–F4 (bridge and input correctness)
8. G1, G3, G4 (tests)
9. H0–H11 (decomposition)
10. I1–I8 (sweeps)
11. J1–J6 (Linux acceptance)
12. K1–K4 (Windows)

Phase H must not start until A–G are done. Decomposing code whose behaviour is still being fixed doubles the work and hides regressions.

---

# Phase 0 — Rules for every task

Read this section before you start. Re-read 0.3 before every task in phase H. Every task below assumes these rules. A task that breaks one of them is not done, even if its own deliverables are met. `AGENTS.md:28-30` ("Half Steps") applies to all of it.

## 0.1 Branch and commit discipline

1. **Branch.** Create `cleanup/silvestris-0.2.1` from `46f7244`. Do not rebase or force-push it after the first push.
2. **One step per commit.** Each commit does one numbered instruction (or one clearly bounded part of one).
3. **Subject line.** Use the form `<task-id>: <imperative summary>`, for example `C2: delete the legacy SessionDrag drop handlers`.
4. **Commit body.** The body must contain:
   - what changed and why, citing the GSG section and the Lotus line from the task;
   - the tests that prove the change;
   - for a bug fix, a `Fails-before:` trailer naming the test and the parent commit where it fails;
   - for a deletion, a `Callers:` trailer listing the `git grep` commands you ran to prove nothing calls the deleted code.
5. **Never mix moving code with changing behaviour.**
   - A commit that moves code must not change logic.
   - A commit that changes logic must not move code.
   - If a task needs both, make two commits.
6. **Keep commits small.** A commit should change at most about 600 lines of non-test Rust, not counting pure deletions. `cargo xtask commits` (task A6) warns above 600 lines. It fails above 1,500 unless the body has a `Large-change:` trailer explaining why the change cannot be split. The nine phase 5 commits on this branch each changed 1,000–6,000 lines; that is the pattern this rule exists to stop.
7. **Every commit builds and passes `cargo xtask check`.** Before pushing, run `cargo xtask commits origin/cleanup/silvestris-0.2.1..HEAD`.

## 0.2 Evidence discipline

1. Label every claim in a record with the vocabulary in `AGENTS.md:64`: **verified compiled**, **verified hardware**, **verified emulator**, **source inspected** or **proposed**.
2. Every commit SHA and tag a record mentions must resolve in this repository. A tag must also exist on `origin`. `cargo xtask check` enforces this (rule H03, task A5).
3. **Never rewrite archived evidence.** If an archived record is wrong, add an erratum (task B2) or write a new record.
4. **A skipped test is not a pass.** Record every skip with its reason and the exact command that would run it.
5. Record toolchain, host and revisions with each run. A run on a toolchain other than `1.98.1` does not count toward acceptance.

## 0.3 What "decompose" means in this plan

Phase 5 failed because state and methods were spread across more files while the same types still owned everything. **This section defines what an acceptable decomposition is.** A reviewer will reject any change that does not meet it.

### Definitions

- **State.** A field whose value outlives one function call. For example, `LotusWindow::cpu_forms` at `lotus_window.rs:338`.
- **Invariant.** A rule about that state which must always hold. For example, "a CPU form belongs to exactly one `SessionTarget` and is dropped when that target's epoch changes".
- **Owner.** A type that holds some state together with every method that can break or enforce that state's invariants. The owner is the only code allowed to mutate that state.
- **Narrow input.** The smallest borrowed value an owner needs to do its job: a `&SessionTarget`, a `&[SessionSummary]` or a small input struct. **The whole parent is never a narrow input.**
- **Intent.** A typed value an owner returns or emits to ask its parent for something it cannot do itself. For example, `InspectorIntent::Debug { target, panel, command }`. The parent turns intents into controller `Command`s.

### Banned patterns

Each of these appears in Lotus today. Each one is caught by an xtask rule (Appendix B) or by review.

| # | Pattern | Example in Lotus | Rule |
|---|---|---|---|
| P1 | An inherent `impl` of a type in a file other than the one that defines it | 18 child files hold `impl LotusWindow`, e.g. `lotus_window/inspector.rs:21` (756 lines) and `lotus_window/kernel_panel.rs:77` | S01 |
| P2 | A child module that takes `&LotusWindow`, `&mut LotusWindow` or `Context<LotusWindow>` | `kernel_panel.rs:47`: `select: impl Fn(u32, &mut LotusWindow, &mut Context<LotusWindow>)` | S17 |
| P3 | One "context" struct of `Arc`s that every loop or method borrows | `desktop_controller.rs:450-484` (`Loops`, 25 fields); six files all hold `impl Loops` | S01, S04 |
| P4 | Importing a std or external item through `super::` | `variables/location.rs:6-27` (`use super::BTreeMap;`, `use super::HashSet;`, `use super::Debug;`) and `desktop_controller/lifecycle.rs:7-29` (`use super::Arc;`, `use super::Mutex;`) | S08 |
| P5 | Widening visibility so that a split compiles | `debugger/src/variables/*` went from 2 to 116 `pub(crate)` items | ratchet `pub(crate)` count, plus review |
| P6 | Glob re-exports that stitch leaves back into one namespace | `variables/mod.rs:89-92`: `pub(crate) use dwarf::*;` and siblings | S06 |
| P7 | Moving a function of more than 80 lines without splitting it | `debug_inner`, 604 lines, moved from `supervisor.rs:2283` (baseline) to `supervisor/debug_dispatch.rs:254`; `variables` `node`, 319 lines | S03 |
| P8 | A wrapper that only forwards to another function | `lotus_window.rs:1422-1426` (`fn plan` → `shared_layout`), `lotus_window.rs:3266-3276` (`split_plan` → `console_policy::split_plan`), `desktop_preferences.rs:224-226` (`install_at` → `install`) | S16 |
| P9 | `#[cfg(test)]` inside a production function body | `lotus_window.rs:2009-2023`, `shared_navigation.rs:248-253` and `:488-493` | S09 |
| P10 | A bare `{ … }` block left behind by deleting a `#[cfg]` | `lotus_window.rs:154`, `:2140`, `:3107`, `:3125` and 14 others | S10 |
| P11 | An underscore-named binding that is actually read | `lotus_window.rs:3105` (`_window`, used at 3108 and 3129), `:1619`/`:1930` (`_navigation_changed`) | S15 |
| P12 | `let _ = <Result>` in production code | `main.rs:330` discards the Ready-state write | S11 |
| P13 | A module named after something other than the item it holds | `lotus_window/shared_commands/scope.rs` is documented as "scope and target resolution" (`:1-3`) but holds `panel_history`, `reply_data`, `inspector_action` and `inspector_control` (`:35-90`), which are inspector helpers | GSG §Name source files… + review |

### Required procedure for every extraction in phase H

Each step below is its own commit unless it says otherwise.

1. **Inventory.** List every field the new owner will take over, and every method that reads or writes those fields, with file and line. Use `python3 -I tools/…` or `git grep -n 'self\.<field>\b'`. Paste the inventory into the commit body of step 3.
2. **Design note.** Write a section in `docs/architecture/ownership.md` (created in H0) that gives:
   - the owner's name and file, named after the type it holds (GSG §Name source files and leaf modules after the primary user-defined item, `#name-source-files-and-leaf-modules-after-the-primary-user-defined-item`);
   - its state;
   - its invariants, one sentence each;
   - its inputs, as a borrowed struct or arguments;
   - its outputs, as an intent enum or return values;
   - whether it is a GPUI `Entity` or a plain struct. It must be an `Entity` if it owns focus handles, subscriptions, timers or `Task`s; otherwise it is a plain struct owned by its parent.
3. **Characterization tests.** Before moving anything, write tests against the current code that pin the behaviour the owner must keep. They must pass on the current code.
4. **Create the owner and its own tests.** Add the new type in a new leaf file with its methods and unit tests. Those tests must not construct a `LotusWindow`, `SettingsWindow` or `Supervisor`; they construct only the owner and its inputs.
5. **Switch the parent over.** Replace the parent's fields with one field of the owner type. Change call sites to pass narrow inputs and to handle the returned intents. **Delete the old fields and methods in the same commit.** No dual paths, no "temporary" forwarding wrapper (P8).
6. **Verify.** Run the characterization tests unchanged, plus `cargo xtask check`. The ratchet must not get worse, and it should improve.
7. **Update the record.** Update `docs/architecture/ownership.md` with the real file paths and line counts measured by `cargo xtask structure --report`.

**How to tell you are doing it wrong:**

- The new file still mentions the parent type's name.
- The new type's methods take more than about five parameters.
- You added `pub(crate)` to make it compile.
- You wrote `use super::<something from std>`.

If any of these happen, stop and redesign the owner's inputs.

## 0.4 Testing doctrine

1. **Fix tests fail first.** A test that accompanies a fix must fail on the parent commit. Put the failing assertion message in the `Fails-before:` trailer.
2. **Tests run the production code path.** No `#[cfg(test)]` in production bodies (P9). No "preview" mode that skips the controller. Task G2 adds a detached controller handle and a live mock-worker host for this.
3. **One behaviour per test.**
   - The test name states the behaviour.
   - Production-code tests are at most 120 lines (rule S03, test tier).
   - Shared setup goes into fixture functions in the test module, never copied between tests.
4. **Every assertion has a context string.** It must say what was expected and why (GSG §Use context strings to clarify assertions, `#use-context-strings-to-clarify-assertions`).
5. **Keyboard and focus tests use the Silvestris scenario harness** (`silvestris:docs/testing.md`, `Scenario`, `KeyIsolationFixture`) or `VisualTestContext::simulate_keystrokes`. Never call the handler directly when the behaviour under test is "this key reaches this handler".
6. **Race tests use explicit barriers or controllable fakes, never sleeps.** This follows Phase doc 1.1 instruction 3. Where a timeout cannot be avoided, the test asserts on an observable event, not on elapsed time.
7. **Keep and run the Python acceptance harnesses** (`tests/*.py`) through `cargo xtask accept` (task A7). Do not rewrite them in Rust as part of this plan.

## 0.5 Definition of done for a task

A task is done only when all of these are true:

- Every deliverable listed for the task is present.
- `cargo xtask check` passes, and so does `cargo xtask test` when the task touched runtime code.
- The ratchet baseline did not grow. Any entry the task fixed has been removed by running `cargo xtask ratchet --update`.
- New tests exist and are named in the commit body.
- The affected records are updated: `docs/architecture/ownership.md`, `docs/keymap.md`, and the errata or acceptance records.
- No new entry was added to `xtask/exceptions.toml` without a reason that cites a GSG exception clause.

## 0.6 Environment (Linux first)

- **Development and acceptance happen on Linux until phase K.** Windows code still has to compile throughout: rule X-WIN-CHECK cross-checks it on Linux with MinGW (task A6). This is a compile check only, not the Windows acceptance.
- **Display servers.**
  - Use Xvfb for X11 interaction tests. XTest input works there; it did not work under the nested XWayland used in phase 4 (`docs/silvestris-0.2.1/evidence/shared-host/report.json`, "not_run").
  - Use a headless Wayland compositor (`weston --backend=headless` or `sway` headless) for Wayland checks.
  - Record which compositor ran in every record.

---

# Phase A — Guardrails first

Build the measuring tools before cleaning anything. The ratchet then records the starting state, so every later task leaves a visible trace of what it fixed, and nothing can quietly get worse.

## A1. Pin the toolchain on Linux and record a baseline run

**Grounding**
- GSG §Follow public Rust style rules (`#follow-public-rust-style-rules`); GSG §No unstable features (`#no-unstable-features`).
- `rust-toolchain.toml:7` pins `channel = "1.98.1"` and `Cargo.toml:22` sets `rust-version = "1.98"`. Yet the phase 5 acceptance ran on Fedora `rustc 1.100.0` without rustup (`docs/silvestris-0.2.1/evidence/release-acceptance.md:12`), and `verify-pins.ps1` failed on that toolchain (`release-acceptance.md:30-40`).
- Silvestris is a private git dependency: `crates/desktop/Cargo.toml` pins `rev = "cb3fd8a…"`.

**Depends on:** nothing.

**Instructions**
1. Install rustup on the Linux machine. Do not use the distribution's `rustc` package. Run `rustup toolchain install 1.98.1 --profile minimal -c rustfmt -c clippy -c llvm-tools`. In the repo root, check that `rustc -vV` prints `release: 1.98.1`. If it prints anything else, find which override is active (`rustup show`) and remove it.
2. Make Cargo fetch the private Silvestris repository through your git credential helper:
   - Create `.cargo/config.toml` with `[net] git-fetch-with-cli = true`.
   - Commit this file. It holds no secrets; it only tells Cargo to use the system `git`.
3. Install the Windows cross-check prerequisites now, so A6 can use them:
   - `rustup target add x86_64-pc-windows-gnu --toolchain 1.98.1`
   - the distribution's `mingw64-gcc`, `mingw64-binutils` and `windres` packages. The phase 4 evidence used Fedora MinGW 16.2.1 (`evidence/shared-host/windows-check.log`).
4. On a clean checkout of `46f7244`, run each of the commands below. Save the full output in `docs/cleanup/baseline/` (one file per command) and record the exit code and the test counts:
   - `cargo build --locked -p lotus-session --bin lotus-mock-native`
   - `cargo test --locked --workspace --all-targets`
   - `cargo test --locked --workspace --doc`
   - `cargo clippy --locked --workspace --all-targets -- -D warnings`
   - `cargo fmt --all -- --check`
   - `cargo check --locked -p lotus-desktop --target x86_64-pc-windows-gnu --lib --bins`, once with `--features wgi` and once with `--no-default-features --features xinput`
5. Write `docs/cleanup/baseline/README.md`. It must give:
   - the toolchain, host triple, Silvestris revision and GPUI revision;
   - every failing or ignored test, with its reason.

   This file is the comparison point for the rest of the plan. **If the Windows cross-check fails at `46f7244`, record the errors here and fix them in task C1. Do not ignore them.**

**Deliverables**
- `.cargo/config.toml`
- `docs/cleanup/baseline/` containing the raw logs and `README.md`

**Avoidables**
- Do not edit `rust-toolchain.toml` to match whatever compiler you have.
- Do not commit credentials or a `[patch]` section pointing at a local Silvestris checkout. Phase doc 1.2 says: no path patch.

**Regression traps**
- `RUSTUP_TOOLCHAIN` set in your shell silently overrides `rust-toolchain.toml`. Unset it before every recorded run.
- A warm `target/` built by another compiler gives misleading results. Run `cargo clean` before the baseline run.

## A2. Create the `xtask` crate and its command surface

**Grounding**
- GSG §Goals: "Style rules should favor better automation" (`#goals-of-the-style-guide`).
- GSG §Use the appropriate formatting tool (`#use-the-appropriate-formatting-tool`).
- Phase doc 5.6 lists eight commands that were run by hand and recorded by hand (`05-decomposition-and-release.md:111-120`). CI currently runs `cargo clippy` and `cargo test` directly (`.github/workflows/linux.yml:49-60`) and only on `main`, tags and pull requests (`linux.yml:6-11`). Pushes to the migration branch never ran CI.

**Depends on:** A1.

**Instructions**
1. Add `xtask/` as a workspace member:
   - Add it to `members` in `Cargo.toml`, set `publish = false`, and use the workspace edition and `rust-version`.
   - Add the alias `[alias] xtask = "run --locked --package xtask --"` to `.cargo/config.toml`.
2. Allowed dependencies: `anyhow`, `serde`, `toml`, `serde_json`, `syn` (features `full`, `visit`, `extra-traits`, `parsing`) and `proc-macro2` (feature `span-locations`). Pin exact versions with `=` as `crates/debugger/Cargo.toml` already does.
   - **xtask must not depend on any workspace crate, GPUI or Silvestris.** It must build in seconds.
   - Use `std::process::Command` for subprocesses. Do not add `xshell`, `duct`, `regex` or `walkdir`; write a small recursive directory walk.
3. Organise the crate as leaf modules named after the item each one holds (GSG §Name source files…). `xtask/src/main.rs` contains only argument parsing and dispatch. The files are:
   - `cli.rs` — the `Command` enum and the parser;
   - `toolchain.rs`;
   - `cargo_steps.rs`;
   - `structure/` — one file per rule plus `structure.rs` holding only `mod` declarations and re-exports;
   - `hygiene.rs`;
   - `deps.rs`;
   - `ratchet.rs` — the baseline format, comparison and update;
   - `commits.rs`;
   - `accept.rs`;
   - `report.rs` — human-readable and `--json` output.
4. Implement these subcommands, with exactly these meanings:

   | Command | What it runs | When it must pass |
   |---|---|---|
   | `cargo xtask check` | X-TOOLCHAIN, X-FMT, X-CLIPPY (ratcheted, A3), structural rules S01–S19 (A4, I6), hygiene H01–H05 (A5), deps D01–D04 (A5), `cargo test --locked --workspace --lib --bins` | Every commit |
   | `cargo xtask test` | Builds `lotus-mock-native`, then `cargo test --locked --workspace --all-targets` and `--doc` | Every commit touching Rust runtime code; CI |
   | `cargo xtask win-check` | X-WIN-CHECK (A6) | Every commit touching a file with `cfg(windows)`; CI |
   | `cargo xtask commits <range>` | `check` on every commit in the range, plus commit-size rules (A6) | Before every push |
   | `cargo xtask ratchet --update` | Rewrites `xtask/baseline.toml`. It may only remove or lower entries. | When a task fixes baselined items |
   | `cargo xtask structure --report` | Prints the per-type, per-file and per-function measurements | Used by H0/H-tasks and the records |
   | `cargo xtask accept linux [--native] [--display x11\|wayland]` | The Python acceptance harnesses with the right arguments (A7) | Phase J |
   | `cargo xtask coverage` / `cargo xtask mutants` | A7 | CI weekly, and before closing phase H |
   | `cargo xtask ci` | `check` + `test` + `win-check` | CI |

5. Every check prints `RULE-ID path:line message` and exits non-zero on failure. `--json` prints the same records as JSON lines, for CI annotations.
6. Write unit tests for xtask itself, one per rule. Each test holds a small Rust snippet that violates the rule and one that does not, parses both with `syn` and asserts the verdicts. **A rule without a passing positive and negative test is not merged.**

**Deliverables**
- `xtask/` with the commands above
- `.cargo/config.toml` alias
- xtask unit tests
- `docs/cleanup/xtask.md`: one paragraph per command, plus the rule table from Appendix B

**Avoidables**
- No shell scripts as the source of truth. The existing `scripts/*.ps1` stay for Windows packaging.
- Do not have xtask parse Rust with regular expressions for the structural rules. Use `syn`.
- Do not let xtask download tools automatically. `cargo xtask setup` may print install commands; it must not run them.

**Regression traps**
- `syn` cannot see `#[cfg]`-disabled code in its semantic sense, but it does parse it. Treat `#[cfg(windows)]` items as code so the rules apply on every platform.
- Generated or vendored code (`vendor/`, `target/`, `guest/`) must be excluded explicitly, or the rules will fail on code you do not own.

## A3. Workspace lint policy (rustc + clippy), ratcheted

**Grounding**
- GSG §Follow public Rust style rules; GSG §Prefer `expect` over `unwrap` (`#prefer-expect-over-unwrap`); GSG §Don't use glob imports (`#dont-use-glob-imports`); GSG §Unsafe code (`#unsafe-code`); GSG §Prefer enum over bool in APIs (`#prefer-enum-over-bool-in-apis`).
- No lint configuration exists today: there is no `[workspace.lints]`, `clippy.toml` or `rustfmt.toml` at the root (checked at `46f7244`).
- Examples the lints must catch:
  - `#[allow(dead_code)]` at `command_glyph.rs:24`;
  - an unsafe block whose comment lacks the `SAFETY:` marker at `session/src/native_session.rs:626`;
  - `unwrap()` at `desktop/src/lotus_window.rs:496`, `:2844` and `desktop/src/pica_texture.rs:153`, `:159`.

**Depends on:** A2.

**Instructions**
1. Add to the root `Cargo.toml`:
   ```toml
   [workspace.lints.rust]
   unsafe_op_in_unsafe_fn = "deny"
   unreachable_pub = "warn"
   unused_qualifications = "warn"
   let_underscore_drop = "warn"
   rust_2018_idioms = { level = "warn", priority = -1 }

   [workspace.lints.clippy]
   unwrap_used = "warn"
   let_underscore_must_use = "warn"
   let_underscore_untyped = "warn"
   wildcard_imports = "warn"
   too_many_lines = "warn"
   fn_params_excessive_bools = "warn"
   struct_excessive_bools = "warn"
   mod_module_files = "warn"
   allow_attributes = "warn"
   allow_attributes_without_reason = "warn"
   undocumented_unsafe_blocks = "warn"
   print_stdout = "warn"
   dbg_macro = "warn"
   todo = "warn"
   unimplemented = "warn"
   needless_pass_by_value = "warn"
   string_add = "warn"
   rc_buffer = "warn"
   rc_mutex = "warn"
   # GSG §Name source files and leaf modules after the primary user-defined item:
   # a parent module `supervisor` with its type in the leaf `supervisor/supervisor.rs`
   # is the intended layout, so the default-on inception lint is turned off on purpose.
   module_inception = "allow"
   ```
   Add `[lints] workspace = true` to every member crate, including `xtask`.
2. Add a root `clippy.toml`:
   ```toml
   too-many-lines-threshold = 80
   allow-unwrap-in-tests = true
   allow-expect-in-tests = true
   max-fn-params-bools = 1
   max-struct-bools = 2
   ```
3. Add a root `rustfmt.toml` with `max_width = 100` and `edition = "2021"`. GSG §Use the appropriate formatting tool lists three more options:
   - `hex_literal_case`
   - `format_macro_matchers`
   - escapes for invisible characters

   It allows a codebase to skip options that stable rustfmt lacks, and `hex_literal_case` and `format_macro_matchers` are unstable on 1.98.1. GSG §No unstable features also forbids nightly rustfmt. So xtask enforces them instead:
   - S18 (task A4) enforces lowercase hex literals and `\u{…}` escapes for invisible characters in string literals;
   - S07 enforces one module per `use`, which is the job `imports_granularity = "Module"` would do.
4. Implement X-CLIPPY in xtask:
   - Run `cargo clippy --locked --workspace --all-targets --message-format=json` and collect every warning as `(lint, file, line)`.
   - Compare the result against `[clippy]` in `xtask/baseline.toml`, keyed by `(lint, file)` with a count, so it survives line drift.
   - Fail on any new `(lint, file)` pair, or on a count that increased.
   - Fail on any compiler error.
   - Generate the initial baseline with `cargo xtask ratchet --init` and commit it in this task.
5. Choose `mod_module_files` (forbid `mod.rs`) because most of the repo uses `foo.rs` next to `foo/`:
   - examples: `lotus_window.rs`, `supervisor.rs`, `desktop_controller.rs`, `settings_window.rs`, `native_session.rs`, `server.rs`;
   - the exceptions are `variables/mod.rs`, `inspection/mod.rs` and `lotus_window/shared_commands/mod.rs`, all added in phase 5.

   Rename those three in this task. Each rename is a move-only commit.
6. Replace `#[allow(...)]` with `#[expect(lint, reason = "...")]` everywhere. The reason must say why the code is right as it is. `#[expect]` fails when the lint no longer fires, so stale suppressions disappear.
7. Replace CI's `cargo clippy … -D warnings` step (`linux.yml:52`) with `cargo xtask check`. The ratchet now does the job `-D warnings` used to do.

**Deliverables**
- `[workspace.lints]`, `clippy.toml`, `rustfmt.toml`
- `[lints] workspace = true` in every crate
- `xtask/baseline.toml` with the `[clippy]` section
- the three `mod.rs` renames

**Avoidables**
- Do not enable `clippy::pedantic` or `clippy::nursery` as whole groups. Every lint must be one you can defend from GSG.
- Do not enable `expect_used`; GSG prefers `expect` (§Prefer `expect` over `unwrap`).
- Do not enable `enum_glob_use`; GSG allows enum globs inside function bodies (§Don't use glob imports).

**Regression traps**
- `unreachable_pub` interacts with `pub` items in private modules. Expect a large first baseline; it falls in C1 and I2.
- `print_stdout` will flag `main.rs:125`, the `--configure-only` path output that existing tooling relies on (Phase doc 4.2.4). Keep that line under `#[expect(clippy::print_stdout, reason = "configure-only prints the config path for scripts")]`. Do not change its output.
- clippy's `too_many_lines` counts lines of code, not physical lines. xtask S03 counts physical body lines. Both are kept. They disagree on comment-heavy functions, and S03 is the binding one.

## A4. Structural rules and the ratchet

**Grounding**
- GSG §Don't implement APIs in non-leaf modules (`#dont-implement-apis-in-non-leaf-modules`).
- GSG §Name source files and leaf modules after the primary user-defined item (`#name-source-files-and-leaf-modules-after-the-primary-user-defined-item`).
- GSG §Don't use glob imports; GSG §A use statement should import items from one module (`#a-use-statement-should-import-items-from-one-module`).
- The evidence that a ratchet is needed:
  - `impl LotusWindow` spans 9,382 lines and 177 methods across 21 blocks at `46f7244`, against 10,934 lines and 188 methods at `c4dce49`;
  - `LotusWindow` grew from 63 to 68 fields (`lotus_window.rs:259-363`);
  - `impl Supervisor` grew from 3,685 to 3,792 lines and 23 fields (`session/src/supervisor.rs`);
  - 123 production functions (test modules excluded) are longer than 80 lines.

**Depends on:** A2, A3.

**Instructions**
1. Implement each rule below in `xtask/src/structure/<rule>.rs`. Parse each `.rs` file with `syn::parse_file`, and take line numbers from `proc_macro2` spans.
2. **Classify code as test or production:**
   - **Test code** is an item inside a module annotated `#[cfg(test)]` (or `#[cfg(all(test, …))]`), any file under `crates/*/tests/`, and any file named `tests.rs` that its parent declares under `#[cfg(test)]`.
   - **Production code** is everything else.
   - xtask needs this classification to apply different limits.
3. **Rules** (IDs are used in commit messages and the baseline):

   | ID | Rule | Scope |
   |---|---|---|
   | S01 inherent-impl-locality | Every inherent `impl T` (not `impl Trait for T`) is in the same file that defines `struct/enum T`. **No exceptions file entry is allowed for this rule.** | production + test |
   | S02 non-leaf-content | A module file that declares child modules (`mod x;`, excluding `#[cfg(test)] mod tests`) may contain only: `mod`, `use`, `pub use`, `pub(crate) use` (no globs), doc comments, `const`, `type`, and at most two free `fn`s of at most 20 lines each. No `struct`, `enum`, `trait`, `impl` or `macro_rules!`. | production |
   | S03 fn-length | Production `fn` body ≤ 80 physical lines; test `fn` ≤ 120. | both |
   | S04 type-size | A *stateful* type, meaning one with at least one inherent `&mut self` method, has ≤ 16 named fields and ≤ 30 inherent methods summed over all its impl blocks. Plain data (no `&mut self` methods, or derives `Serialize`/`Deserialize`) is exempt. | production |
   | S05 file-size | ≤ 800 production lines per file (test modules excluded). This is secondary to S01–S04; it catches files that pass them by holding many small owners that belong in separate files. | production |
   | S06 glob-imports | No `use path::*`, except (a) `use super::*;` as the first item inside an inline `#[cfg(test)] mod tests { … }`; (b) `use Enum::*;` inside a function body where `Enum` is an enum defined in the same crate. | both |
   | S07 one-module-per-use | No `::` inside the braces of a `use` tree. `use foo::{bar::Baz, Qux}` must become two `use` lines. | both |
   | S08 super-reexport | `use super::X` (and `use super::super::X`) only when `X` is *defined* in that ancestor, or re-exported there with `pub`/`pub(crate) use`. A private `use` in the parent does not count. | both |
   | S09 cfg-test-in-body | No `#[cfg(test)]`, `#[cfg(all(test, …))]` or `cfg!(test)` on a statement, expression or local item inside a production function body. | production |
   | S10 bare-block | No statement that is a plain block expression (no label, `unsafe`, `async` or `const`) inside a function body. To end a borrow early, use `drop(x)` or extract a function. | production |
   | S11 let-underscore | No `let _ = expr;` in production. See I3 for the allowed alternatives. | production |
   | S12 poison | No `PoisonError::into_inner`, and no closure whose body calls `.into_inner()` on the error of a `.lock()`, `.read()` or `.write()` call. | production |
   | S13 key-handlers | `.on_key_down(`, `.on_key_up(`, `intercept_keystrokes(`, `bind_keys(`, `KeyBinding::new(`, `KeyBinding::load(` and `actions!(` may appear only in files listed in `[keyboard_allowlist]` of `xtask/structure.toml`. After phase D that list is `crates/desktop/src/keymap.rs`, `crates/desktop/src/lotus_window/console.rs` and `crates/desktop/src/settings_window/bindings.rs`. | production |
   | S14 pub-mod-use | Every `pub mod x` in a library crate root (`lib.rs`) is referenced as `<crate_name>::x` from outside the library target: another crate, any `[[bin]]` target's module tree (even when its file lives under `src/`), `tests/` or `examples/`. Otherwise it must be `pub(crate)` or private. | production |
   | S15 underscore-used | A binding whose name starts with `_` and is longer than `_` is never read afterwards in the same function. | both |
   | S16 forwarders | A private `fn` whose body is one call passing its parameters through unchanged and in order is flagged. Inline it at the callers. | production |
   | S17 root-type-confinement | Types listed in `[composition_roots]` of `xtask/structure.toml` (`LotusWindow`, `SettingsWindow`) may be named only in their defining file, in the crate root's `pub use`, in `main.rs`, and in test code. | production |
   | S18 literals | Hex integer literals use lowercase digits (`0xab12`, not `0xAB12`). String and char literals contain no raw invisible characters (U+200B–U+200F, U+2028–U+202E, U+2060–U+2064, U+FEFF); write them as `\u{…}`. | both |

4. **The ratchet** (`xtask/src/ratchet.rs`):
   - `cargo xtask ratchet --init` writes `xtask/baseline.toml` with every current violation, keyed by `(rule, file, item)` with the measured value. Examples: `S03 crates/session/src/supervisor/debug_dispatch.rs debug_inner = 604`, `S04 crates/desktop/src/lotus_window.rs LotusWindow.fields = 68`.
   - `cargo xtask check` fails if:
     1. a violation is not in the baseline;
     2. a baselined value got worse;
     3. a baselined violation disappeared or improved but the baseline was not updated. This forces each fix to be recorded in its own commit.
   - `cargo xtask ratchet --update` only deletes entries or lowers values. It refuses to add or raise anything.
5. **Permanent exceptions** go in `xtask/exceptions.toml`. Each entry has `rule`, `file`, `item`, `reason` and `gsg = "<anchor of the exception clause>"`.
   - xtask fails if `gsg` is not an anchor from the style guide copy.
   - xtask fails for any S01 exception.
   - Example of a legitimate entry: `S04 crates/session/src/supervisor/host.rs Supervisor.methods <= 40`, reason "public host facade for desktop, MCP and CLI; domain operations live on owners reached through accessors", `gsg = "apply-api-design-rules-in-context"`.
6. Run `cargo xtask ratchet --init` and commit the baseline in this task. Then run `cargo xtask structure --report > docs/cleanup/baseline/structure.txt` and commit that too.

**Deliverables**
- S01–S18 implemented, each with positive and negative unit tests (S19 arrives in I6)
- `xtask/structure.toml` (allowlists, composition roots)
- `xtask/baseline.toml`
- `xtask/exceptions.toml` (empty)
- `docs/cleanup/baseline/structure.txt`

**Avoidables**
- No file-length-only rule. Phase 5 optimized file lengths and produced relocation (P1–P7). S01 and S04 are the binding rules; S05 is a backstop.
- Do not let `--update` accept regressions "temporarily".
- Do not hand-edit the baseline except to add a `reason` to an entry you were told to keep.

**Regression traps**
- **A type declared inside a `#[cfg(test)]` module and implemented in the same module is fine.** Make sure S01 resolves types by path within the file. Two different types named `Panel` (`inspection::Panel` and `settings_window::controllers::Panel`) must not be confused.
- **S08 needs the parent file's item list.** Build a per-crate module map first: walk `lib.rs`/`main.rs` and follow `mod x;` to `x.rs` or `x/…`. Do not guess paths.
- **S14 must count the `[[bin]]` targets that use `lotus_desktop::…`** (`crates/desktop/src/main.rs`, `crates/desktop/src/screen_spike.rs`) as external users. They compile as separate crates.

## A5. Hygiene, records and dependency checks

**Grounding**
- GSG §Goals ("Style rules should pull their weight") — these are repo-level checks, not style rules, so each must justify itself.
- A 5,026-line agent transcript was committed at the repository root in `c1a48ba` (`2026-12-05-091716-read-docssilvestris-02102-appearance-scalin.txt`).
- `docs/silvestris-0.2.1/evidence/decomposition.md:3` names a base 7085bc9a that does not exist.
- `decomposition.md:148` names a recovery tag that does not exist on `origin`.
- `supervisor.rs:1272` contains mojibake (`1–600`).
- `crates/desktop/Cargo.toml` declares `sha2` both in `[dependencies]` and in `[target.'cfg(windows)'.dependencies]`.

**Depends on:** A2.

**Instructions**
1. **H01 root-allowlist.** Files at the repo root must be listed in `[root_allowlist]` of `xtask/structure.toml`:
   - `.gitattributes`, `.gitignore`, `.gitmodules`, `.github/`, `.cargo/`
   - `AGENTS.md`, `Cargo.toml`, `Cargo.lock`, `LICENSE`, `LOTUS.md`, `README.md`, `SHA256SUMS.txt`
   - `clippy.toml`, `rustfmt.toml`, `rust-toolchain.toml`
   - `lotus.png`, `lotus.webp`
   - and the directories that exist today.

   Anything else fails.
2. **H02 transcripts.** Fail on any file whose name matches:
   - `^\d{4}-\d{2}-\d{2}-\d{6}-.*\.txt$`
   - `codex-session-*`
   - `session-*.json`

   Also fail on any `.txt`/`.md` whose first 5 lines contain `Claude Code v` or `codex`, anywhere outside the four existing chat logs (`docs/chatlog01.md`, `docs/chatlog02.txt`, `docs/chatlog03.md`). Those are grandfathered by name.
3. **H03 evidence-refs.**
   - Scan `docs/silvestris-0.2.1/**/*.md`, `docs/4[89]-*.md`, `docs/5*.md`, `docs/architecture/**` and `docs/cleanup/**` for backticked tokens matching `^[0-9a-f]{7,40}$`. Each must satisfy `git cat-file -e <token>^{commit}`.
   - Scan the same files for `tag \`<name>\``. Each tag must exist locally. Under `--remote` (CI) it must also exist in `git ls-remote --tags origin`.
4. **H04 encoding.** Fail on mojibake lead characters (U+00E2, U+00C3) in `.rs` and `.md` files outside `docs/chatlog*`.
5. **H05 large-files.** Fail on new tracked files larger than 1 MiB outside `docs/**/evidence/**`, `lotus.png` and `lotus.webp`.
6. **D01 single-git-source.** Every `name = "silvestris*"` package in `Cargo.lock` has the same `source` and revision, equal to `[silvestris]` in `config/pins.toml:39`.
7. **D02 unused-deps.**
   - For each crate, read `[dependencies]` and target tables, translate each package name to its Rust name (`-` becomes `_`, or the `package =` rename), and fail if no file under that crate's `src/` mentions `<rust_name>::` or `use <rust_name>` or `extern crate <rust_name>`.
   - Dev-dependencies are checked against `tests/`, `benches/` and `#[cfg(test)]` code.
8. **D03 duplicate-dep-decl.** Fail when the same package is declared in `[dependencies]` and in a target table of the same crate. `sha2` in `crates/desktop/Cargo.toml` is the known case.
9. **D04 headless-no-gpui.** Run `cargo tree --locked -p <crate> -e normal --prefix none` for `lotus-session`, `lotus-mcp`, `lotus-cli` and `lotus-gdb`. Fail if `gpui` appears. This keeps Phase doc 3 exit and 5.3 avoidable ("Do not move GPUI into lotus-session…") true.

**Deliverables**
- H01–H05 and D01–D04 in xtask with tests
- They currently fail on the transcript, the SHA, the tag, the mojibake and `sha2`. Baseline them in A4's baseline; tasks B1–B3 and C4 clear them.

**Avoidables**
- Do not delete `docs/chatlog*` as part of hygiene. They predate the migration (`97d528f`, `f1489ff`), and removing them is the owner's call.
- Do not rewrite history to remove the transcript (see B1).

**Regression traps**
- H03 must ignore SHAs inside fenced code blocks that quote other repositories (for example the Silvestris SHA `cb3fd8a…`). Keep an allowlist of foreign SHAs in `[foreign_shas]` with the repository each belongs to. Silvestris, GPUI `6b72097…`, AZAHAR `7b45415…` and CITnLO `64883d2…` go there.

## A6. Commit-range check, commit size and the Windows cross-check

**Grounding**
- GSG §Goals ("Large-Scale Changes … consistency helps").
- Phase doc 1 says "Each task is a reviewable change. Use the previous task's passing build as the next baseline" (`01-release-and-toolbar.md:15`).
- Commit `c1a48ba`'s message says an interrupted edit "blocked the default build".
- Phase 5's refactors were about 14,000 insertions and 16,700 deletions in nine commits within about five hours (`git diff --stat 741f45a 46f7244`), with no Windows compile after `e1b27ed` (`evidence/shared-host/windows-check.log`).

**Depends on:** A2, A1 (MinGW).

**Instructions**
1. **`cargo xtask commits <range>`:**
   - Create a temporary worktree under `target/xtask-commits/`. Reuse one `CARGO_TARGET_DIR`.
   - For each commit in order, check it out and run `cargo xtask check`.
   - Print a table of commit, result and duration. Stop at the first failure unless `--keep-going` is passed.
   - Apply the commit-size rule from 0.1: non-test Rust lines changed, excluding pure deletions. Warn above 600; fail above 1,500 without a `Large-change:` trailer.
   - Fail a commit whose subject does not start with a task ID that exists in this plan (`^[A-K]\d+[a-z]?: `), or whose fix commit lacks `Fails-before:`. A fix commit is one whose subject contains "fix" or whose task is in phases E or F.
2. **`cargo xtask win-check`** (X-WIN-CHECK): run `cargo check --locked --target x86_64-pc-windows-gnu --lib --bins --tests` for `lotus-desktop`, `lotus-session`, `lotus-mcp`, `lotus-cli` and `lotus-input`, twice:
   - `-p lotus-desktop --features wgi`
   - `-p lotus-desktop --no-default-features --features xinput`

   `cargo xtask check` runs `win-check` automatically when the diff touches any file containing `cfg(windows)` or `target_os = "windows"`.
3. Add a `pre-push` hook template at `xtask/hooks/pre-push` that runs `cargo xtask commits @{u}..HEAD`. Document how to install it. Do not install it automatically.

**Deliverables**
- `commits` and `win-check` subcommands with tests for the subject/trailer parser
- the hook template

**Avoidables**
- Do not run Windows tests or link Windows binaries in this task. Phase K owns that. Cross-check is compile-only.
- Do not skip `win-check` "because it is slow". Use the shared target directory.

**Regression traps**
- MinGW's `windres` is needed by build scripts that embed resources. If `win-check` fails only on a missing `windres`, the environment is wrong, not the code. Make xtask detect the missing tool and say so.

## A7. Test tooling: acceptance runner, coverage and mutation testing

**Grounding**
- GSG §Use the right per-codebase test framework (`#use-the-right-per-codebase-test-framework`).
- Phase doc 5.6 instruction 2 lists the Python harnesses and their argument conventions.
- `tests/test_windowed_mcp.py` and `tests/test_control_backpressure.py` were never run (`release-acceptance.md:151-152`).
- The phase 4 report shows the argument patterns: `python3 tests/test_shared_desktop_linux.py target/debug/lotus-desktop target/debug/lotus-mock-native <dir>` (`evidence/shared-host/report.json`, `acceptance.command`).

**Depends on:** A2.

**Instructions**
1. **`cargo xtask accept linux`:**
   - Build the debug binaries.
   - Start Xvfb (`Xvfb :99 -screen 0 1920x1080x24`), or a headless Wayland compositor with `--display wayland`.
   - Export `DISPLAY` or `WAYLAND_DISPLAY`.
   - Run each Linux-relevant harness with the arguments it declares. Read each script's `argparse`/`sys.argv` usage; do not guess.
   - Write `target/xtask-accept/<timestamp>/` with one log per harness and a `summary.json`. Each `summary.json` entry holds harness, command, exit code, duration, display and compositor.

   With `--native`, also pass `LOTUS_NATIVE_WORKER`, `LOTUS_AZAHAR_WORKER` and the fixture variables from J1, and run the native harnesses and the ignored Rust tests (`cargo test -- --ignored`, excluding the Discord test).
2. **`cargo xtask coverage`:**
   - Run `cargo llvm-cov --locked --workspace --lcov --output-path target/lcov.info` with the pinned toolchain's `llvm-tools`.
   - Compare per-crate line coverage against `[coverage]` in `xtask/baseline.toml`. Coverage may not decrease by more than 0.5 percentage points.
   - xtask prints the install command for `cargo-llvm-cov` if it is missing.
3. **`cargo xtask mutants`:** run `cargo mutants --in-place --no-shuffle -f <file>` for each file listed in `[mutation_targets]` of `xtask/structure.toml`. Start with the pure policy modules:
   - `crates/session/src/workspace.rs`
   - `crates/desktop/src/workspace_bridge.rs`
   - `crates/desktop/src/lotus_window/console_policy.rs`
   - `crates/desktop/src/lotus_window/targeting.rs`
   - `crates/desktop/src/shared_host.rs` (policy part)
   - `crates/session/src/root_lock.rs`
   - `crates/session/src/host_resolve.rs`
   - `crates/session/src/asset_catalog.rs`

   **Every missed mutant must be killed by a new test or listed in `xtask/mutants-allow.toml`** with the reason it is equivalent. Phase G4 drives this to zero unexplained survivors.

**Deliverables**
- `accept`, `coverage` and `mutants` subcommands
- `docs/cleanup/testing.md` explaining how to run each and what counts as a pass

**Avoidables**
- No harness rewrites.
- Do not count a harness that exits 0 after printing "skipped" as a pass. `accept` must grep for each harness's skip markers and record "skipped".

**Regression traps**
- Xvfb has no window manager. Harnesses that wait for `_NET_ACTIVE_WINDOW` or `WM_STATE` changes need one. Start a minimal WM (`openbox` or `xfwm4 --compositor=off`) when `--display x11`, and record it.

## A8. Wire CI to xtask

**Grounding**
- GSG §Goals ("favor better automation").
- `linux.yml:6-11` triggers only on `main`, tags and pull requests; `linux.yml:49-60` calls cargo directly.

**Depends on:** A2–A7.

**Instructions**
1. In `.github/workflows/linux.yml`:
   - Add `push: branches: ['**']` (or at least `cleanup/**` and `migration/**`).
   - Replace the "fmt and clippy" and "Desktop unit and interaction tests" steps with `cargo xtask ci`.
   - Keep the system-library step (`linux.yml:35-41`) and add `mingw64` for `win-check`.
2. Add a weekly scheduled job that runs `cargo xtask coverage` and `cargo xtask mutants`, uploading reports as artifacts.
3. Leave `.github/workflows/windows.yml` unchanged until phase K.

**Deliverables**
- Updated `linux.yml`
- A green run on the cleanup branch at the end of phase A

**Avoidables**
- Do not mark xtask steps `continue-on-error`.

**Regression traps**
- CI caches (`Swatinem/rust-cache`, `linux.yml:46-48`) are keyed by prefix. Bump the prefix when `rust-toolchain.toml` or `clippy.toml` changes, or stale artifacts can hide lint changes.

---

# Phase B — Repository hygiene and truthful records

## B1. Remove the committed transcript and enforce the root allowlist

**Grounding**
- GSG §Goals ("pull their weight").
- `AGENTS.md:72` treats logs as sensitive.
- `c1a48ba` added `2026-12-05-091716-read-docssilvestris-02102-appearance-scalin.txt` (5,026 lines) at the repo root, and its commit message does not mention it. The file contains local paths (`/home/terezi/...`) and an agent banner.
- `rust_style_guide.html` sits at the repo root.

**Depends on:** A5.

**Instructions**
1. Run `git rm` on the transcript. Do not rewrite history:
   - the branch has been pushed;
   - if the owner wants it purged from history, that is a separate decision with its own coordination, and you must ask before doing it.
2. Move `rust_style_guide.html` to `docs/reference/rust_style_guide.html` with `git mv`. Add one line to `AGENTS.md:18-22` pointing at the local copy as the offline reference.
3. Add `/*.txt` and `!/SHA256SUMS.txt` to `.gitignore`, so new root transcripts are ignored by default.
4. Run `cargo xtask ratchet --update` to remove the H01/H02 baseline entries.

**Deliverables**
- The transcript removed.
- The style guide moved.
- `.gitignore` updated.
- H01 and H02 clean.

**Avoidables**
- Do not move or delete `docs/chatlog*`.
- Do not "summarize" the transcript into a new document.

**Regression traps**
- `SHA256SUMS.txt` is a real root file used by releases. The `.gitignore` negation above must keep it tracked. Check with `git check-ignore -v SHA256SUMS.txt`, which must print nothing.

## B2. Make the migration records truthful without rewriting history

**Grounding**
- GSG §Goals.
- `AGENTS.md:46` ("Agents must keep documentation consistent").
- `AGENTS.md:64` (evidence labels).
- Phase doc 1 "Keep historical acceptance reports attached to their original commits" (`01-release-and-toolbar.md:15`).
- False or unresolvable statements:
  - `evidence/decomposition.md:3` names "Lotus 7085bc9a", which does not exist.
  - `decomposition.md:166-169` says "No old tiling helper or second model remains", but `crates/desktop/src/tiling.rs` is compiled and wired to drop handlers at `lotus_window.rs:2420-2460` and `:3150-3154`.
  - `decomposition.md:148` and `release-acceptance.md:163` name tag `silvestris-rollback-741f45a`, which is not on `origin`.
  - `decomposition.md:11-24` lists a state-owner map that does not match the code. For example, the "Window composition" row omits about 30 inspector, status and drag fields still on `LotusWindow`.
  - `lotus_window/input.rs:1-6` claims the owner guarantees releases reach the pressing worker, but the guarantee is in `lotus_input`'s router (`input_routing.rs:297-302`).

**Depends on:** A5.

**Instructions**
1. Create `docs/silvestris-0.2.1/evidence/errata.md`. For each false or unresolvable statement, write one row: file:line, what it says, what is true (with evidence: a command and its output, or file:line), and the task in this plan that fixes the underlying defect. Use the audit list in Appendix A as the starting set.
2. Add one line at the top of `decomposition.md` and `release-acceptance.md`: "Corrections: see `errata.md`. This record is preserved as written at `5ce3821`." Change nothing else in those files.
3. Create the recovery tag:
   1. Check out `741f45a` in a separate worktree.
   2. Run `cargo check --locked -p lotus-desktop --no-default-features --features wgi` with 1.98.1 and record the result in `errata.md`.
   3. If it passes, create an annotated tag `silvestris-rollback-741f45a` pointing at `741f45a` with message "Last revision with the legacy renderer (Phase doc 5.5)" (git tag -a silvestris-rollback-741f45a 741f45a -m "Last revision with the legacy renderer (Phase doc 5.5)").
   4. **Pushing a tag is the owner's action.** Ask the owner to push it, then run `cargo xtask check --remote` to confirm H03.
4. Replace 7085bc9a with `c4dce49` only in new documents. The errata row explains the old name.

**Deliverables**
- `errata.md`
- The one-line notes at the top of the two records
- The tag, created locally and pushed by the owner
- H03 clean

**Avoidables**
- Do not edit the body of archived evidence.
- Do not create a tag on a commit that does not pass the recorded check.

**Regression traps**
- `git tag` without `-a` creates a lightweight tag that some release tooling ignores. Use an annotated tag.

## B3. Fix encoding damage

**Grounding**
- GSG §Use the appropriate formatting tool, which asks for readable escapes.
- `crates/session/src/supervisor.rs:1272` contains `1–600` (a UTF-8 en dash decoded twice). The damage predates the migration.

**Depends on:** A5.

**Instructions**
1. Replace it with `1–600` (a real U+2013), or with `1-600` to stay ASCII. Use the hyphen; it matches the rest of the file's ASCII doc comments.
2. Run `cargo xtask check` to confirm H04 is clean.

**Deliverables**
- The one-line fix; H04 clean.

**Avoidables**
- Do not run a repo-wide re-encode.

**Regression traps**
- None beyond H04.

---

# Phase C — Finish retiring the old renderer

Phase doc 5.5 required removing "obsolete renderer-only code, duplicate menus, old layout math" and searching "production code for old tiling helpers and duplicate state before accepting". That search was not done properly. Each task here deletes one category. Before each deletion, prove there are no callers and put the `git grep` commands in the `Callers:` trailer.

## C1. Narrow library visibility so the compiler finds dead code

**Grounding**
- GSG §Don't implement APIs in non-leaf modules; GSG §Apply API design rules in context (`#apply-api-design-rules-in-context`).
- `crates/desktop/src/lib.rs:7-45` declares 23 `pub mod`s. Outside the library only about nine are used: `desktop_controller`, `inspection`, `input_routing`, `lotus_window`, `preferences`, `presence`, `screen_geometry`, `shared_host` and `ui_framework`, from `main.rs` and `crates/desktop/tests/*`.
- `pub` items in a library are never reported as dead code. That is why `tiling.rs`, `layout::plan` and `gauges::gauge_cards` survived phase 5.

**Depends on:** A4 (S14).

**Instructions**
1. Run `cargo xtask structure --report --rule S14`. For every `pub mod` it flags in `crates/desktop/src/lib.rs`, `crates/session/src/lib.rs` and `crates/mcp/src/lib.rs`, change it to `pub(crate) mod` (or plain `mod`). Do one crate per commit.
2. Build. You will get `dead_code` warnings. **Do not delete anything in this task.** Copy the full list of dead items into `docs/cleanup/dead-code.md`, grouped by file. That list is the checklist for C2–C4.
3. Inside each module you narrowed, change items from `pub` to `pub(crate)` only where another module of the same crate uses them. Otherwise make them private. `unreachable_pub` (A3) shows you which.
4. If A1's Windows cross-check failed, fix those compile errors here, one commit per error class, with `win-check` green at the end.

**Deliverables**
- The narrowed `lib.rs` files.
- `docs/cleanup/dead-code.md`.
- Baseline S14 entries removed.
- `win-check` green.

**Avoidables**
- Do not add `#[allow(dead_code)]` or `#[expect(dead_code)]` to silence the new warnings. The warnings are the point of this task.
- Do not make anything `pub(crate)` "just in case".

**Regression traps**
- `crates/desktop/src/main.rs` and `crates/desktop/src/screen_spike.rs` are separate binary crates that `use lotus_desktop::…`. A module they use must stay `pub`, so build the binaries too (`--bins`).
- The integration tests in `crates/desktop/tests/` also count. Build them too (`--tests`).

## C2. Delete the legacy tiling module and its dead drop/divider listeners

**Grounding**
- GSG §Don't implement APIs in non-leaf modules (dead APIs are still APIs).
- Phase doc 3.5 instruction 6: "Delete Lotus hit-zone, drag preview, divider and split-bound code as each replacement passes parity."
- Phase doc 5.5 instruction 4.
- The dead code:
  - `crates/desktop/src/tiling.rs` (430 lines). `edge_at`, `split_point`, `ratio_at`, `stage_target` and `preview` have no callers outside the file. `tiling::operation` is called only from `drop_session` and `drag_over_sidebar`.
  - The `lotus_window.rs` side:
    - the import at `lotus_window.rs:42`;
    - the fields `drop_target` and `ratio_drag` at `:303-307`, initialized at `:551-552`;
    - `drawn_split` `:2408-2416`, `drop_session` `:2418-2434`, `drag_over_sidebar` `:2436-2460`;
    - the `SessionDrag` listeners in `render_drop_sidebar` `:2524-2532`;
    - the `DividerDrag` drop listener `:3150-3154`;
    - the resets at `:2183-2184` and `:3123-3124`.
  - Nothing constructs a `SessionDrag` or `DividerDrag` any more. At `c4dce49` they were constructed at `lotus_window.rs:1855-1856`, `:2260`, `:3322` and `:3650`; those call sites were removed with the old renderer.
  - `shared_navigation.rs:2` still says "Lotus retains … the original SessionDrag payload".

**Depends on:** C1.

**Instructions**
1. **Map coverage before deleting.** For every test in `tiling.rs` (from `:239`), find the test on the new path that covers the same user-visible behaviour: the drop cases in Phase doc 3.5.5, which the new code implements in `workspace_bridge.rs` (`row_drop_cases_map_to_public_operations`) and the console drag code. Record each pair in the commit body. **If a behaviour has no new-path test, write it first, in a separate commit against the current code**, and make it pass before deleting.
2. In one commit, delete:
   - `crates/desktop/src/tiling.rs` and its `mod` line in `lib.rs`;
   - the import at `lotus_window.rs:42`;
   - the two fields and their initializers;
   - `drawn_split`, `drop_session` and `drag_over_sidebar`;
   - the `SessionDrag` listeners and the `active` computation in `render_drop_sidebar`;
   - the `DividerDrag` drop listener;
   - the `drop_target`/`ratio_drag` resets.

   Keep the `TileDrag` half of `render_drop_sidebar` (`:2533-2548`). Keep `split_held`: it is live through `refresh_auto_axis` (`:1115-1124`) and `:1498`.
3. Rewrite `render_drop_sidebar`'s highlight condition to depend on `tile_over_sidebar` only.
4. Correct the doc comment at `shared_navigation.rs:1-3`.
5. Run `cargo xtask check`. Then run the console/sidebar drag tests and the mounted A/B test by name (`cargo test -p lotus-desktop --lib tiled_workspace mcp_single_presents_b`).

**Deliverables**
- A commit that deletes about 560 lines.
- The coverage map in the commit body.
- `dead-code.md` entries ticked.

**Avoidables**
- Do not keep `tiling.rs` "for reference". The rollback tag (B2) is the reference.
- Do not port the diagonal `edge_at` zones into the new path. Phase doc 3.5.5 explicitly moved to the framework's 25% edge band and `CenterDrop::Replace`.

**Regression traps**
- **The sidebar "Return to sidebar" highlight must still appear for a framework `TileDrag`** whose `source` is `Some` (`:2534-2543`). Test it: start a header drag in a split, move it over the sidebar, and assert the highlight selector exists. Then release and assert an `Untile` request with the gesture's captured revision (`drop_console_on_sidebar`, `:827-864`).
- Escape during a framework drag must still cancel it (`cx.stop_active_drag`, `:2182`). That path moves to a command in D3; do not lose it here.

## C3. Delete the dead pane-layout math and gauge renderers

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- Phase doc 5.5 instruction 2 ("old layout math").
- Silvestris gap register: `gauges.rs` cards, pills and sparklines were to be replaced by framework controls (`silvestris:docs/consumers.md:510`).
- Dead in `crates/desktop/src/layout.rs` (zero references outside the file):
  - `plan` `:79`, `plan_with` `:86`;
  - `ToolbarDensity`/`toolbar_density`/`TOOLBAR_FULL_MIN`/`TOOLBAR_ICONS_MIN` `:181-210`;
  - `GaugeMode`/`gauge_mode`/`CARDS_*` `:212-249`;
  - `Pills`/`pills` `:251-273`;
  - `gauge_height` `:275`.
- Dead in `crates/desktop/src/gauges.rs`:
  - `gauge_cards` `:165`, `gauge_pills` `:198`;
  - their private helpers `card`, `figure`, `detail`, `sparkline` and `spark_ceiling` `:256-347`;
  - the `spark_ceiling` test `:430-440`.

  At `741f45a` these were called only by the retired renderer (`lotus_window.rs:4824`, `:4829`, `:6585` at that commit).

**Depends on:** C1.

**Instructions**
1. Confirm each item is in the C1 dead-code list. For `layout.rs`, keep `Pane`, `PaneState`, `Plan`, `Drag`, `drag`, `PILL_HEIGHT`, `PILL_GAP` and the `SESSION_*`/`INSPECTOR_*`/`MAIN_MIN` constants; they are live (`lotus_window.rs:38`, `:98`; `shared_shell.rs:23`). Check every other constant individually with `git grep -nw`.
2. Delete the dead items and the tests that only test them. Make one commit for `layout.rs` and one for `gauges.rs`.
3. If `layout.rs` falls under about 150 lines and only holds pane geometry, rename it to the item it now holds (`pane_layout.rs`, GSG §Name source files…) in a separate move-only commit.

**Deliverables**
- Two deletion commits.
- An optional rename commit.
- Appendix C updated: "gauge cards/pills deleted; LevelIndicator/HistoryGraph adoption is out of scope".

**Avoidables**
- Do not re-wire the deleted gauge cards anywhere. The status bar uses `shared_shell::status_value` (`shared_shell.rs:382`).

**Regression traps**
- `GAUGE_ROW` in `lotus_window.rs:98` uses `layout::PILL_HEIGHT` and `layout::PILL_GAP`. Deleting those breaks the split gauge geometry, so keep them.

## C4. Delete orphaned helpers, forwarding wrappers and duplicate declarations

**Grounding**
- GSG §Goals ("pull their weight").
- GSG §Newtypes versus type aliases (`#newtypes-versus-type-aliases`).
- GSG §Prefer enum over bool in APIs (for the vestigial parameters).
- The orphans:
  - `desktop_preferences.rs`:
    - `install_at` `:222-226` (no callers; forwards to `install`);
    - `adopt_scale` `:237-247` (no callers; scale is persisted at `settings_window.rs:37` and `shared_shell.rs:173`);
    - the unused `key` parameter of `mutate` `:105-118` with `let _ = key;` `:135`;
    - `ui_before` returning `Some(...)` unconditionally `:120-122`.
  - `preferences.rs:241-251`: `Store::save`, public, swallows errors, used only by tests.
  - `lotus_window.rs`:
    - `fn plan` forwarding to `shared_layout` `:1422-1426`;
    - `pub(crate) use console_policy::SplitPlan;` `:3246`;
    - `#[cfg(test)] impl SplitPlan` `:3248-3255` (an impl of another file's type: P1);
    - the `split_plan` forwarder `:3266-3276`;
    - `type CompactButton` alias `:3394-3395`;
    - `compact_tooltip` forwarder `:3397-3399`;
    - unused `_: theme::Palette` parameters on `small_button` `:3401-3402`, `icon_button` `:3418-3419` and `empty_state` `:3431-3432`;
    - `focus_console` `:1069-1074`, which only calls `cx.notify()` and is called from `console.rs:573`.
  - `command_glyph.rs:24`: `#[allow(dead_code)] Domain(Icon)`.
  - `shared_host.rs:508-514`: `state_uid`, documented as "Seconds since the Unix epoch, for sketchy identity only" but returning `geteuid()`.
  - `crates/desktop/Cargo.toml`: `sha2` declared twice.

**Depends on:** C1.

**Instructions**
1. **Remove the `key` parameter from `DesktopPreferences::mutate`.**
   - Update every caller: `git grep -n '\.mutate("'`.
   - Delete `let _ = key;`.
   - Replace `ui_before()` with a direct `self.store.ui.clone()` comparison.
2. Delete `install_at` and `adopt_scale`.
3. **Make `Store::save` test-only.**
   - Move a `fn save_for_test(store: &Store)` into `preferences.rs`'s test module that calls `write_atomic(&store.snapshot()?.expect("writable"))` and propagates errors with `expect` and a context string.
   - Update the tests that used `save()`.
   - Delete the public `save`.
4. **Inline the forwarders.**
   - Replace `self.plan(window, cx)` with `self.shared_layout(window, cx)`.
   - Replace the `split_plan` wrapper with `console_policy::split_plan` at its callers.
   - Move the `#[cfg(test)] impl SplitPlan` helpers into `console_policy.rs`'s test module.
   - Delete the `SplitPlan` re-export unless another module needs it; if one does, import it from `console_policy` directly.
5. **Delete `CompactButton` and `compact_tooltip`.** Use `silvestris::controls::Button` and `.tooltip(...)` at the call sites. Remove the unused palette parameters and update the callers.
6. **Handle `focus_console`.**
   - Replace the call at `console.rs:573` with whatever the call site needs. If the surrounding update already notifies, nothing is needed. Prove it with a test that clicks a console and asserts the focused-console indicator updates.
   - Delete the method.
7. **Fix `Domain(Icon)`.** If any production code constructs `CommandGlyph::Domain`, remove the attribute. Otherwise delete the variant and its match arms.
8. **Rename `state_uid` to `effective_uid`.**
   - Fix its doc comment to say "Effective user ID of this process (Unix). Used to scope the socket name and directory, and to check peer credentials."
   - Update the callers in `local_socket.rs`.
9. Delete the duplicate `sha2` entry from `crates/desktop/Cargo.toml`'s Windows table, and regenerate nothing (`Cargo.lock` must not change). Confirm D02/D03 are clean.

**Deliverables**
- One commit per numbered item.
- The ratchet's S11/S15/S16 and D03 entries reduced.

**Avoidables**
- Do not keep a deprecated forwarding function "for compatibility". The only callers are in this workspace.

**Regression traps**
- `DesktopPreferences::mutate` returns whether anything changed (`:105-118`). Keep that return value and its comparison semantics. The 2.1 tests (`desktop_preferences.rs:285-505`) must pass unchanged.

## C5. Remove the residue of feature-gate stripping

**Grounding**
- GSG §Use the appropriate formatting tool (readability).
- GSG §Don't overuse type inference (`#dont-overuse-type-inference`), the readability spirit.
- The residue:
  - **Bare blocks:** `lotus_window.rs:154`, `:485`, `:495`, `:573`, `:1039`, `:1423`, `:1689`, `:1933`, `:2140`, `:2807`, `:3107`, `:3125`, `:3194`; `settings_window.rs:320`, `:353`; `presence.rs:330`; `desktop_controller/debug.rs:35`; `lotus_window/inspector.rs:25`. At `741f45a` there was one bare block and 280 `cfg(feature = "silvestris-ui")` gates in `lotus_window.rs`.
  - **Underscore names that are read:**
    - `lotus_window.rs:3105` (`_window`, used at 3108 and 3129);
    - `:868` (`_cx`);
    - `:1072` (`_session`, deleted in C4);
    - `:1619` and `:1930` (`_navigation_changed`);
    - `console.rs:296` (`_window`).

**Depends on:** C2–C4 (some of these lines go away there), A4 (S10, S15).

**Instructions**
1. For each bare block, look at what it contains:
   - If it only wraps statements, remove the braces and re-run `cargo fmt`.
   - If it limits a borrow or a guard's lifetime, replace it with an explicit `drop(guard)` placed after the last use, or extract the block into a named function. Write the reason in the function's doc comment.
   - If it wraps a `use` (for example `Metrics::resolve` at `:154-156` wraps `use silvestris::ActiveTheme;`), move the `use` to the top of the function body. GSG §Prefer locally-scoped trait imports keeps it local; it does not need its own block.
2. Rename every underscore binding that is read to a real name (`window`, `cx`, `navigation_changed`). If a binding is genuinely unused, rename it to `_`.
3. Do one file per commit. After each commit, `cargo xtask check` must show S10/S15 entries removed for that file.

**Deliverables**
- S10 and S15 baselines empty.

**Avoidables**
- No other edits in these commits. If you find something else wrong, write it down for the owning task.

**Regression traps**
- A bare block that scoped a `RefCell` borrow (`self.consoles.borrow()` at `lotus_window.rs:1151-1172` is a `let` block expression, not a bare statement block, so leave it) or a mutex guard. Removing the braces extends the borrow, which panics at runtime (`RefCell` "already borrowed") or deadlocks. Before deleting any brace pair, search inside it for `.borrow`, `.lock(`, `.read(` and `.write(`, and add the explicit `drop`.

---

# Phase D — One keyboard system

**Today Lotus has four separate mechanisms that react to keys:**

1. **The Silvestris command registry.** It sits behind `CommandScope` (`lotus_window.rs:3212-3222`) and installs bindings lazily from `sync_shared_commands` (`shared_commands/scope.rs:148-165`).
2. **A raw root `on_key_down`.** It handles:
   - Ctrl+, and Ctrl+O (`lotus_window.rs:3188-3207`);
   - Ctrl+B, Ctrl+I, Ctrl+[ ], Ctrl+1…7 (`:2150-2169`);
   - the Ctrl+Shift split chords (`:2147-2149`, `:2466-2509`);
   - Tab and Escape (`:2170-2191`);
   - Space and `.` (`:2201-2202`);
   - the guest keys (`:2203-2208`).
3. **A GPUI action `QuitSharedHost`.** It is bound to `ctrl-shift-q` directly in `main.rs:21` and `:276-279`.
4. **A raw `on_key_down` in Settings** for Escape (`settings_window/shared.rs:256-261`).

**The registry and the raw handler both bind Ctrl+B, Ctrl+I, Ctrl+, and Ctrl+O** (`descriptors.rs:103-116` against `lotus_window.rs:2152-2153` and `:3189-3203`). The Ctrl+O target logic is copied from `dispatch.rs:49-56`.

**Run/Step also have two different handlers.** The Space key calls `toggle_run` (`lotus_window.rs:2040-2050`), which does not release held input and does not check the command descriptor. The toolbar calls `invoke_session` (`dispatch.rs:123-160`), which does both.

**The help list is a hand-written constant** (`KEYS`, `lotus_window.rs:182-199`), so it can drift from what is actually bound.

**Modality is enforced by Lotus-side guards** (`dispatch.rs:32-37`, `lotus_window.rs:2140-2144`, `invoke_session` at `dispatch.rs:130-132`). Silvestris already ships the modal session that does this.

**Target design** (the rest of this phase implements it):

- One module, `crates/desktop/src/keymap.rs`, defines every key context and every shortcut. It installs the bindings once, at startup.
- Each app shortcut is a registry command with a stable ID. Exactly one handler runs per action.
- The only raw key handlers left are:
  - guest-key forwarding on `ConsoleView` (`lotus_window/console.rs`);
  - the guest-binding capture in `settings_window/bindings.rs:35`.

  xtask S13 enforces this.
- Modal sheets use Silvestris `ModalSession`, so blocking comes from the framework.
- The shortcut help and `docs/keymap.md` are generated from the registry.

## D1. Write the keymap specification and its conformance tests (red first)

**Grounding**
- GSG §Goals ("Style rules should favor better automation"; "avoid minor style disagreements").
- Phase doc 5.1 instruction 3: "Share one handler per action among toolbar, shortcut, menu, command palette and overflow" (`05-decomposition-and-release.md:26`).
- Silvestris rules:
  - `silvestris:docs/commands.md:25-36`: `CommandScope` consumes disabled commands, and bindings exclude `SilvestrisText`.
  - `:92-102`: `bindings_where` reports normalized collisions as errors, and bindings are startup snapshots.
  - `silvestris:crates/silvestris-runtime/src/command.rs:14`, `:18-28`: `TEXT_KEY_CONTEXT` and `RESERVED_SHORTCUTS`.
- Lotus facts:
  - `crates/input/src/layout.rs:213-223`: `RESERVED_KEYS` (space, `.`, tab, escape, modifiers) can never be guest bindings.
  - `shared_commands/scope.rs:161-163` and `shared_commands/mod.rs:65-67` only `warn` when bindings fail to install.

**Depends on:** A4, C5, G2.

**Instructions**
1. Write `docs/keymap-spec.md` with these rules. They are the contract the tests enforce:
   - **R1.** Every application shortcut is a registry command with a stable `CommandId`. Command IDs that embed a session target (`session.run.<len>:<id>:<created>:<epoch>`, `shared_commands/scope.rs:19-33`) are never bound to keys.
   - **R2.** There are exactly three key contexts:
     - `LotusMain` — the window root, replacing `"LotusCommands"` at `shared_commands/mod.rs:27`;
     - `LotusConsole` — on each console's focus element, `console.rs:366`;
     - `LotusSettings` — the Settings root, replacing `"Settings"` at `settings_window/shared.rs:255`.

     The context strings are `pub(crate) const`s in `keymap.rs`. No other file contains them as literals.
   - **R3.** A chord bound in `LotusMain` has a `ctrl`, `alt`, `secondary` or `platform` modifier, or is one of `escape`, `tab`, `shift-tab` or `f1`–`f12`. `LotusMain` is an ancestor of `LotusConsole`, so a bare key bound there would steal guest input.
   - **R4.** Bare keys are bound only in `LotusConsole`, and only keys listed in `lotus_input::layout::RESERVED_KEYS`.
   - **R5.** Standard commands use the Silvestris IDs from `silvestris::standard_menus::ids` (`silvestris:crates/silvestris-windows/src/standard_menus.rs:44-75`):
     - `app.preferences` instead of Lotus's `app.settings` (`descriptors.rs:68`);
     - `app.quit`, `file.open`, `window.minimize`, `window.zoom`.

     Use the constants, not string literals.
   - **R6.** A second chord for the same command is an *alias*. Aliases are declared only in `keymap.rs` and are bound with `KeyBinding::load` to the same `InvokeCommand { id }` under the same context predicate.
   - **R7.** A failed install is a programming bug. `keymap::install` returns `Result<(), KeymapError>`, and the caller `expect`s it with a context string (GSG §Reporting errors: panic for violated invariants). A unit test runs `install` against the full registry, so a conflict is caught before it can ship.
   - **R8.** Modal sheets block commands through Silvestris `ModalSession` (`silvestris:docs/modal.md:15-23`). No Lotus code checks "is a confirmation open" before handling a key or command.
   - **R9.** The keyboard help menu and `docs/keymap.md` are generated from the registry, `RESERVED_KEYS` and the default guest layout. No hand-written shortcut list exists.
2. Write the conformance tests now, in `crates/desktop/src/keymap.rs`'s test module (create the file with only the context constants and an empty `install` for now). **They must fail on the current code.** List each failing assertion in the commit body.
   - `every_bound_chord_is_unique_per_context`. Builds the registry exactly as the window does, calls `bindings_where` for each context, and asserts `Ok`. It also checks that aliases do not collide with commands.
   - `window_context_chords_have_modifiers` (R3). Parses each chord with `gpui::Keystroke::parse` and checks the modifiers or the allowed keys.
   - `console_context_binds_only_reserved_keys` (R4).
   - `no_chord_is_a_default_guest_key`. Loads the default guest layout from `lotus_input` and asserts that no `LotusMain` or `LotusConsole` chord equals a guest key with the same modifiers.
   - `each_chord_dispatches_exactly_once`. For every bound command, opens a `LotusWindow` test window with G2's detached controller, focuses the right context, `simulate_keystrokes` the chord, and asserts the command's handler ran exactly once. Use a per-command counter installed through the registry's callback wrapper, not by calling handlers.
   - `a_disabled_command_consumes_its_chord`. With `control = false` (Open disabled, `descriptors.rs:114-117`) and the console focused, press `ctrl-o`. Assert that no file panel opened and that no guest key was published. Silvestris guarantees disabled commands are consumed (`silvestris:docs/commands.md:25-28`); this test proves no raw handler runs either.
   - `a_focused_text_field_receives_every_key`. Focus the Settings search field and press `ctrl-b`. The sidebar must not toggle (`silvestris:docs/commands.md:30-36`). Use the `KeyIsolationFixture` shape (`silvestris:docs/testing.md`).
   - `space_on_a_focused_button_activates_the_button`. Focus a toolbar button and press `space`. The button activates and Run/Pause does not fire. This preserves the behaviour described at `lotus_window.rs:2193-2197`.

**Deliverables**
- `docs/keymap-spec.md`
- The tests, committed and marked `#[ignore = "D2–D6 make this pass"]`, so `cargo xtask check` stays green. Each later task removes the `ignore` of the tests it makes pass.

**Avoidables**
- Do not loosen a rule to make a test pass. If an existing chord breaks R3, change the chord and record it in `docs/keymap.md`'s "changed shortcuts" table.

**Regression traps**
- `KeyBinding::load` resolves `secondary-` per OS (`silvestris:docs/commands.md:92-95`). Run the uniqueness test with both `PlatformInfo` OS values if the API allows. Otherwise assert on the Linux and Windows resolution explicitly, since those are the platforms that ship.

## D2. Console key context and stable focused-session commands

**Grounding**
- GSG §Prefer enum over bool in APIs (the commands are typed, not flag-driven).
- Phase doc 3.1 instruction 3 ("For global Run/Pause, Stop, Step … use focused presentation. Derive icon, label, permission, enabled state and callback target from the same resolution").
- Duplicate handlers: `lotus_window.rs:2040-2059` (`toggle_run`, `step`) against `dispatch.rs:149-155` (`invoke_session`).
- Session IDs are excluded from bindings because they change with the target (`shared_commands/scope.rs:150-160`).
- The console focus element is at `console.rs:366`.

**Depends on:** D1.

**Instructions**
1. Add two stable command IDs: `session.focused.run` and `session.focused.step`.
   - Their descriptors are computed from the same `Targeting::resolve` projection (`lotus_window/targeting.rs:33`) that the toolbar uses: label, enabled state and permission.
   - Their callbacks resolve the focused target at invoke time and then call `invoke_session(command, Some(&target), window, cx)`. That is the same handler the toolbar uses.
   - Give them `shortcut("space")` and `shortcut(".")`, and remove those shortcuts from the per-target descriptors (`descriptors.rs:210-211`). The per-target descriptors stay for menus and row actions.
2. Add `.key_context(keymap::CONSOLE)` to the console tile element that tracks the console focus (`console.rs:366`).
3. Delete `toggle_run` and `step` (`lotus_window.rs:2040-2059`) and the `"space"`/`"."` arms in `key_down` (`:2201-2202`).
4. Write a test: press Space with console A focused while B is selected. A's Run/Pause toggles and B is unchanged. This is Phase doc 3.1 targeting, through the keyboard.

**Deliverables**
- The commands, the context and the deleted duplicates.
- The `console_context_binds_only_reserved_keys` and `space_on_a_focused_button_activates_the_button` tests un-ignored and passing.

**Avoidables**
- Do not bind Space in `LotusMain`; that breaks R3 and steals Space from focused buttons.
- Do not keep `toggle_run` "for the gauges" or any other caller. Route every caller through the command.

**Regression traps**
- `invoke_session` calls `release_input()` (`dispatch.rs:146`). Through the keyboard path this now releases held guest keys when Space is pressed. That is correct: Space is reserved and never a guest key. Add an input-trace assertion that a held `z` is released exactly once.

## D3. Move every window chord into the registry and delete the root key handler

**Grounding**
- Phase doc 5.1 instruction 3.
- GSG §Goals: "Style rules should prioritize readability and maintainability over writeability" (`#goals-of-the-style-guide`). A reader cannot tell which of two handlers owns a chord, and a maintainer must change both.
- GSG §Don't implement APIs in non-leaf modules (`#dont-implement-apis-in-non-leaf-modules`). The key handling leaves `lotus_window.rs`, which is a non-leaf module.
- `silvestris:docs/commands.md:13-18` ("`CommandRegistry::invoke` is the single entry for toolbar, menu, context and shortcut actions").
- The raw handlers to replace:
  - `lotus_window.rs:2136-2210` (`key_down`);
  - `:2466-2509` (`split_shortcut`);
  - `:3188-3210` (the root listeners);
  - `:422-423` (root `on_blur` releasing input).

**Depends on:** D2.

**Instructions**
1. Register these commands in `keymap.rs`'s command table. Each gets a stable ID, a label and an enabled rule. The **handler is the existing logic moved, not rewritten.**

   | ID | Chord(s) | Enabled when | Handler (moved from) |
   |---|---|---|---|
   | `view.sidebar` | `secondary-b` | always | `toggle_pane(Pane::Sessions)` (already in the registry; delete the raw arm `:2152`) |
   | `view.inspector` | `secondary-i` | always | same (delete `:2153`) |
   | `app.preferences` | `secondary-,` | always | `open_settings(Global)` (delete `:3189-3192`; rename from `app.settings`) |
   | `file.open` | `secondary-o` | controller and control | already in the registry (`dispatch.rs:49-56`); delete the copy `:3193-3205` |
   | `inspector.view.<n>` for n = 1..=7 | `ctrl-<n>` | always | `show_panel(Panel::RAIL[n-1])` (from `:2155-2164`) |
   | `inspector.view.previous` / `.next` | `ctrl-[` / `ctrl-]` | always | `show_panel(inspection_panel.cycle(..))` (from `:2154`) |
   | `workspace.split.columns` | `ctrl-shift-h` | split and control | `Operation::SetAxis{Horizontal}` at the invoked revision (from `:2484-2486`) |
   | `workspace.split.rows` | `ctrl-shift-v` | split and control | `SetAxis{Vertical}` (`:2487-2489`) |
   | `workspace.split.swap` | `ctrl-shift-r` | split and control | `Operation::Swap` (`:2490`) |
   | `workspace.split.untile_unfocused` | `ctrl-shift-w` | split and control | `Untile{keep}` (`:2491-2497`) |
   | `workspace.split.shrink` | `ctrl-shift-left`, alias `ctrl-shift-up` | split and control | `SetRatio{ratio-0.05}` (`:2498`) |
   | `workspace.split.grow` | `ctrl-shift-right`, alias `ctrl-shift-down` | split and control | `SetRatio{ratio+0.05}` (`:2499`) |
   | `workspace.split.equalize` | `ctrl-shift-d` | split and control | `SetRatio{RATIO_DEFAULT}` (`:2500-2502`) |
   | `focus.next` / `focus.previous` | `tab` / `shift-tab` | always | `window.focus_next/prev` (from `:2171-2178`) |
   | `workspace.focus_console` | `escape` | always | cancel an active drag (`cx.stop_active_drag`, `:2182`), then focus the focused console's handle (from `:2180-2189`) |

   Every split command captures `self.workspace.revision` **when invoked** and sends `Command::WorkspaceAt(op, revision)`. That keeps `:2505-2507` ("a newer layout is never overwritten by a stale key").
2. Replace the raw `on_blur` on the root focus (`:422-423`) with an `on_blur` on each console's focus handle that releases that console's held input. Guest input now lives on the console, not the root (D4 moves the forwarding).
3. Delete `key_down` (`:2136-2210`), `split_shortcut` (`:2466-2509`) and the root `.on_key_down`/`.on_key_up` listeners (`:3188-3210`). Then delete the root `focus` handle's guest-key role. If `self.focus` is still needed as the window's fallback focus target, keep the handle and remove only the key listeners.
4. Install all bindings once, from `keymap::install(&registry, cx)`, called from `SharedCommands::new` (`shared_commands/mod.rs:43-91`).
   - Delete the lazy `bound` flag and the install block in `sync_shared_commands` (`scope.rs:148-165`).
   - Install the scale command bindings (`mod.rs:65-67`) through `keymap::install` too, in the `LotusMain` context.
   - Errors are `expect`ed (R7).
5. Un-ignore `every_bound_chord_is_unique_per_context`, `window_context_chords_have_modifiers`, `each_chord_dispatches_exactly_once` and `a_disabled_command_consumes_its_chord`, and make them pass.

**Deliverables**
- The command table in `keymap.rs`.
- The root key handler deleted.
- Bindings installed once.
- The tests passing.

**Avoidables**
- Do not keep a fallback raw handler "for keys the registry misses". If a key matters, it gets a command.
- Do not bind split chords per-target. They resolve the current split at invoke time.

**Regression traps**
- **GPUI on Windows reports Ctrl+Shift+, as `<` without shift** (`lotus_window.rs:2462-2465`). That is why the split chords use letters and arrows. Keep exactly these chords. K2 runs the Windows check.
- **Escape order is fixed by Silvestris: transient surface, then modal sheet, then app** (`silvestris:docs/modal.md`, "Escape order"). A menu open over the console must close on Escape without also refocusing the console. Test: open the Actions menu, press Escape, and assert the menu closed and the focused element did not change.

## D4. Move guest-key forwarding onto the console

**Grounding**
- GSG §Don't implement APIs in non-leaf modules (behaviour belongs with its owner).
- Phase doc 3.1 regression trap: "After a modal key is handled, ensure the guest never receives the same key".
- `silvestris:docs/commands.md:74-78` (`capture_keys` canvas role).
- The guest-key path is at `lotus_window.rs:2195-2221` (focus check, reserved-key filter, `button`).
- `publish_input` is at `:2115-2129`.

**Depends on:** D3.

**Instructions**
1. On the console tile element (`console.rs`, next to `track_focus` at `:366`), add `.on_key_down` and `.on_key_up` listeners:
   - Skip events with any of `control`, `alt`, `platform` or `function` held. Those are never guest keys.
   - Skip keys where `lotus_input::layout::reserved_key(key).is_some()`.
   - Skip repeated key-down events (`is_held`) unless the key is already held.
   - Otherwise notify the console's owner of a `GuestKey { session, key, down }`.

   Until H2 moves ownership, the owner is `LotusWindow` through the existing `parent: WeakEntity<LotusWindow>`. H2 retargets it.
2. The owner records the press with the existing `InputState::press`/`release_key` and publishes with `publish_input`. **The target is the console that received the event**, not "the focused console" resolved later.
3. Add the S13 allowlist entries for `console.rs` and `settings_window/bindings.rs`, and remove any other file from the allowlist.
4. Tests:
   - pressing `z` in console B while A is selected reaches B only (worker trace);
   - holding `z` in B, then clicking A, releases `z` on B and never presses it on A. This extends `input_routing::moving_keyboard_focus_releases_the_key_to_the_worker_that_received_it`.

**Deliverables**
- Console-owned guest key handling.
- S13 clean with a three-file allowlist.
- The tests.

**Avoidables**
- Do not use `capture_keys` to deliver guest keys. It swallows *commands*, and guest keys are not commands. Use it only if a future shell shortcut must be suppressed while a console is focused, and record why.

**Regression traps**
- **A key-down can arrive after focus returns from another app with the key already held** (`lotus_window.rs:2204-2207`). Keep the "fresh press only" rule.

## D5. Present confirmations as Silvestris modal sheets; delete Lotus modality guards

**Grounding**
- GSG §Implement known standard library traits instead of custom methods; prefer framework facilities, in the same spirit.
- `silvestris:docs/consumers.md:26-36` ("Do not paint a generic control yourself"; Silvestris owns "modality, transient surfaces").
- Silvestris API:
  - `silvestris:crates/silvestris-windows/src/alert.rs:184` (`on_result`) and `:347-369` (`Alert::begin_sheet`, which creates a `ModalSession` and presents a `sheet::Sheet`);
  - `silvestris:docs/modal.md:15-23` (a document session blocks the window's commands) and "Escape order".
- The Lotus guards to delete:
  - `dispatch.rs:32-37` (comment: "Silvestris's modal routing is not wired for this Lotus-owned confirmation yet");
  - `dispatch.rs:130-132`;
  - `lotus_window.rs:2140-2144`.
- Lotus confirmation state is at `lotus_window/modal.rs:13-26` and `:113-…`; the overlay is mounted in `render` (`lotus_window.rs:3134-3136`).

**Depends on:** D3.

**Instructions**
1. Replace `open_confirmation` and `render_confirmation` with code that builds a Silvestris `Alert`:
   - the title and message from the existing match (`modal.rs:124-…`);
   - Cancel as the default focus, matching the current `focus_cancel` behaviour;
   - a destructive accept button.

   Call `.begin_sheet(window_handle, cx)`. In `on_result`, on accept, re-resolve the captured `SessionTarget` against the current sessions. If it resolved, dispatch the action. If the epoch changed, refuse with the stale-target error. This keeps `shared_commands::tests::a_confirmation_keeps_its_target_when_selection_moves_and_drops_a_replaced_epoch` true.
2. Delete:
   - `PendingConfirmation`, `ConfirmationAction`'s rendering half, `Modals::confirmation` and `has_confirmation`;
   - the `previous_focus` bookkeeping (Silvestris restores focus, `silvestris:docs/modal.md:47-52`);
   - the three guards listed above;
   - the `confirmation` overlay child in `render`.
3. Call `silvestris::modal::cancel_owned(window_handle, cx)` from the window's `on_window_should_close` (`lotus_window.rs:406-421`) before minimizing or closing, as `silvestris:docs/modal.md:57-60` requires.
4. Tests:
   - with the Stop sheet open, `ctrl-b`, Space and a toolbar click on Run all resolve `Disabled` and change nothing;
   - Escape rejects the sheet and the session keeps running;
   - Tab cycles between the two buttons only;
   - closing the window with the sheet open delivers `Cancelled` and stops nothing.

**Deliverables**
- Confirmations through `Alert::begin_sheet`.
- The guards deleted.
- The tests.
- R8 satisfied.

**Avoidables**
- Do not keep `ConfirmationSheet` (the bare control) mounted by Lotus. Use the alert sheet, which carries the session.

**Regression traps**
- `begin_sheet` creates an **Application** scope session (`silvestris:crates/silvestris-windows/src/alert.rs:357-358`), which blocks every window. Settings is a separate window. Decide and test whether Settings must stay usable while a Stop confirmation is open. If it must, build the sheet with `sheet::Sheet::new` and a `ModalSession::new(ModalScope::Document)` instead (`silvestris:crates/silvestris-windows/src/sheet.rs:161`), and record the choice in `docs/keymap-spec.md`.

## D6. Quit, Settings Escape and the generated help, with the keyboard guard on

**Grounding**
- GSG §Goals.
- `main.rs:21` (`gpui::actions!(lotus, [QuitSharedHost])`) and `:276-279` (direct `bind_keys`).
- `settings_window/shared.rs:256-261` (raw Escape).
- `lotus_window.rs:182-199` (`KEYS`) and `dispatch.rs:103-110` (the Keyboard menu built from `KEYS`).
- `silvestris:crates/silvestris-runtime/src/command.rs:18-28`: `RESERVED_SHORTCUTS` includes `secondary-shift-q`.

**Depends on:** D3, D5.

**Instructions**
1. **Quit.**
   - Delete `QuitSharedHost` and its binding.
   - Give `app.quit` the chord `ctrl-shift-q`, written literally rather than as `secondary-shift-q`, so macOS's reserved Log Out chord is untouched. Bind it only in shared-host mode.
   - Its handler starts the one quit sequence (E2). Until E2 lands it calls `cx.quit()`, as `dispatch.rs:48` does now.
2. **Settings Escape.** Register `settings.close` with chord `escape` in `LotusSettings`, and delete the raw handler (`settings_window/shared.rs:256-261`). Keep the `on_key_up` capture release (`:262-264`) only if it belongs to the guest-binding editor; otherwise move it into `bindings.rs` with the other capture code.
3. **Generated help.**
   - Delete `KEYS`.
   - Add `keymap::help_rows(&registry, cx) -> Vec<HelpRow>`, which returns (chord, label) from the registry for bound commands, plus the reserved keys from `RESERVED_KEYS`, plus the default guest layout's keys.
   - Build the Keyboard menu (`dispatch.rs:103-110`) from it.
4. **Golden doc.** Add a test that renders `help_rows` to markdown and compares it with `docs/keymap.md`. Run it with `UPDATE_GOLDENS=1` to regenerate. This keeps the doc honest (R9).
5. Un-ignore the remaining D1 tests. Remove every `[keyboard_allowlist]` entry except the three in S13. Run `cargo xtask check`.

**Deliverables**
- Quit and Settings Escape as commands.
- The generated help and `docs/keymap.md`.
- All D1 tests passing.
- S13 clean.

**Avoidables**
- Do not keep a hidden debug chord outside the registry.

**Regression traps**
- **In Settings, Escape inside a text field no longer closes the window**, because text clients get keys first (R1, `silvestris:docs/commands.md:30-36`). That is a behaviour change. Write it in `docs/keymap.md`'s changed-shortcuts table and test it both ways: Escape in a field leaves the window open; Escape with the window root focused closes it.

---

# Phase E — Shared host, transport, lifecycle and asset correctness

## E1. Typed launch arguments, and no process-global configuration channel

**Grounding**
- GSG §Prefer enum over bool in APIs (`#prefer-enum-over-bool-in-apis`).
- GSG §Reporting errors (`#reporting-errors`).
- GSG §Do not run code before `main()`, in spirit: no hidden global setup.
- `crates/desktop/src/main.rs`:
  - `:26-34` tracks the mode as `mcp: McpMode` **plus** `bridge: bool`;
  - `:87-95` parses `--mcp`, `--mcp-stdio` and `--mcp-host`;
  - `require_first_mcp_mode` `:353-358` only checks `mcp`. So `--mcp --mcp-stdio` passes: `bridge` is set, `mcp` becomes `Stdio`, and `:131-134` runs the bridge and silently ignores `--mcp-stdio`.
- `main.rs:120-122` calls `std::env::set_var("LOTUS_DESKTOP_PREFERENCES", …)` so that `preferences::default_path()` (`preferences.rs:134-139`) can read it back later. This is a process-global variable used as a parameter.
- `ui_framework::initialize_with(path, …)` already accepts an explicit path (`ui_framework.rs:12-17`).

**Depends on:** A4.

**Instructions**
1. Create `crates/desktop/src/launch_args.rs` with:
   - `pub(crate) enum LaunchMode { Desktop, SharedHost, Bridge, IsolatedStdio }`;
   - `pub(crate) struct LaunchArgs { mode, config_path, data_dir, backend, fixture, configure_only, asset_dirs, theme }`;
   - `pub(crate) fn parse(args: impl IntoIterator<Item = OsString>) -> Result<LaunchArgs, UsageError>`.

   `UsageError` is an enum, one variant per error: `MissingValue { flag }`, `InvalidValue { flag, value }`, `ConflictingModes { first, second }`, `UnexpectedArgument`. It implements `Display` with the exact messages `main.rs` prints today, and `Error`.
2. `main.rs` calls `parse(std::env::args_os().skip(1))`. On `Err` it prints the error and `USAGE`, then exits with code 2. On `--help` it prints usage and exits 0, as today.
3. Map the modes:
   - `Desktop` → the old `McpMode::Off`, which `:136-138` upgrades to `Shared`;
   - `SharedHost` → `--mcp-host`;
   - `Bridge` → `--mcp`;
   - `IsolatedStdio` → `--mcp-stdio`.

   Delete the `bridge: bool`.
4. **Delete the `set_var`.**
   - Compute the preferences path once in `main`: `LOTUS_DESKTOP_PREFERENCES` if set, else `resolved.desktop_preferences`. Pass it to `ui_framework::initialize_with(Some(path), …)`.
   - Change `preferences::default_path` to stop reading the environment and rename it to `platform_default_path`. The environment variable is read only in `main` (one place, documented).
5. Unit-test `parse`:
   - every flag;
   - every pair of mode flags in both orders (each must be `ConflictingModes`);
   - missing values;
   - `--theme` with a bad value;
   - unknown arguments;
   - the positional config path.

**Deliverables**
- `launch_args.rs` with tests.
- `main.rs` reduced to orchestration.
- No `set_var` anywhere. Add `std::env::set_var` to xtask's banned-call list under rule S12's file, with a reason.

**Avoidables**
- Do not add a CLI parsing crate (`clap`) in this plan. It is a dependency decision for the owner, and the hand parser is small.
- Do not change any user-visible message text.

**Regression traps**
- `tests/test_installed_launch.py`, `tests/test_packaged_appdir.py` and `packaging/linux/AppRun` pass flags in specific orders. Run them through `cargo xtask accept linux` after this task.
- `--configure-only` must still print the config path to stdout and nothing else (A3 trap).

## E2. One quit sequence through Silvestris's `QuitCoordinator`; release the storage root last

**Grounding**
- GSG §Reporting errors.
- GSG §Handling poison (no hidden recovery), in the same spirit: shutdown failures are surfaced, not swallowed.
- Phase doc 4.4 instruction 4: "explicit Quit stops accepting clients, signals bridges, shuts down workers and GDB resources, flushes desktop preferences, then releases storage" (`04-shared-host-and-assets.md:66`).
- Silvestris:
  - `silvestris:docs/lifecycle.md:11-66` and `:68-92`: `AppDelegate`, `Terminate::Later`, and `QuitCoordinator`, which says "lotus flushes coalesced divider saves and stops workers";
  - `silvestris:crates/silvestris-windows/src/lifecycle.rs:28` (`AppDelegate`), `:112` (`install`), `:130` (`reopen`), `:305` (`request_quit`), `:328` (`deferred_finished`), `:440` (`timeout_elapsed`).
- Lotus defects:
  1. `main.rs:330`: `let _ = shared_host::write_state(root, policy, HostState::Ready, None);`. A failed Ready write turns into a 20-second "did not become ready" for every bridge (`shared_host.rs:366-374`). The Failed writes at `main.rs:308-313` and `:334-339` are discarded the same way.
  2. `desktop_controller.rs:683-688` discards the Quitting write.
  3. `Supervisor::close` drops the root lock (`supervisor.rs:1950-1953`, added in `0a8a6f8`). But `DesktopController::drop` clears `host-state.json` *afterwards*, under the comment "The root is still ours, so no successor can have published its own state under this path" (`desktop_controller/lifecycle.rs:221-231`). That is no longer true.
  4. Quit is `cx.quit()` (`dispatch.rs:48`).
  5. The preferences flush is scattered over `cx.on_app_quit` (`ui_framework.rs:32-33`), the window close (`lotus_window.rs:406-409`) and `settings_window.rs:1073`.

**Depends on:** D6, E1.

**Instructions**
1. **Session crate.**
   - Change `Supervisor::close` so it no longer drops `ownership`: delete `supervisor.rs:1951-1953`.
   - Add `pub fn release_root(&self) -> Option<HostLock>`. It takes the lock out of the `Mutex<Option<HostLock>>` and returns it; the caller drops it. Document that it must be called after `close` and after any cleanup that relies on owning the root.
   - Update `crates/session/tests/settings_layers.rs:80` (`cards_inherit_global_and_secondaries_keep_their_snapshot`) to call `release_root()` explicitly after `close()`. Document in the test why.
   - Update `lotus-mcp`'s shutdown (`crates/mcp/src/main.rs:77-80`) to call `release_root()` after `host.close()`.
2. **Desktop: a `Shutdown` owner** in `crates/desktop/src/shutdown.rs`.
   - Its state is a `ShutdownPhase` enum: `Running`, `Flushing`, `StoppingHost`, `ClearingState`, `Released`, `Done`.
   - It has one method, `begin(&mut self, cx) -> Task<ShutdownReport>`. It is idempotent: a second call returns a task that resolves with the first report.
   - It runs, in this order. Every step returns `Result` and failures are collected into the report; **a failed step never aborts the steps after it**:
     1. Flush desktop preferences, including the deferred Settings field (`desktop_preferences::flush_on_quit`, `desktop_preferences.rs:252-265`).
     2. Ask the controller to shut down. `DesktopController` gets `pub fn shutdown(&self) -> oneshot::Receiver<ControllerShutdown>`, and the controller thread performs, in order:
        1. write `Quitting` (log on failure, continue);
        2. stop accepting clients (end the serve loop from E4);
        3. cancel active debug work and abort background tasks (`desktop_controller.rs:689-694`);
        4. `gdb.close()`;
        5. `host.close()`;
        6. `shared_host::clear_state(root)`;
        7. `drop(host.release_root())`.

        It then sends the report. Clearing the state *before* releasing the root makes the comment at `lifecycle.rs:227-229` true again. Rewrite that comment to describe the new order.
     3. Mark `Done`.
3. **`LotusApp`** in `crates/desktop/src/lotus_app.rs` implements `silvestris::lifecycle::AppDelegate`:
   - `should_terminate` returns `Terminate::Later(task)`, where `task` awaits `Shutdown::begin`;
   - `reopen` restores and activates the main window (used by E3's activation).

   Install it with `lifecycle::install` in `main.rs`'s `run_window` before opening the window. Pass `lifecycle::reopen` to GPUI's `Application::on_reopen`.
4. **The `app.quit` command handler** (D6) calls `QuitCoordinator::request_quit`.
   - On `Deferred`, spawn a task that awaits `take_deferred()`, then calls `deferred_finished`, then `cx.quit()` on `Terminate`.
   - Start a 45-second timer that calls `timeout_elapsed()` (the same bound as `main.rs:237`). Silvestris leaves the timeout to the app (`silvestris:docs/lifecycle.md:90-92`).
5. Keep `cx.on_app_quit` (`ui_framework.rs:32-33`) only as a guard: if `Shutdown` has not reached `Done`, flush preferences synchronously and log that the quit bypassed the coordinator. It must not try to stop workers.
6. **Startup state writes** (`main.rs:308-343`).
   - Handle the `Result` of every `write_state`.
   - **Ready failure:** print `LOTUS: cannot publish the ready state at <path>: <error>; bridges cannot attach to this host`, run `Shutdown::begin`, then quit with exit code 1. A host that cannot be discovered is not a shared host.
   - **Failed write failure:** print both errors to stderr and exit as today.
7. `DesktopController::drop` (`lifecycle.rs:221-231`) no longer clears state. It sets `shutdown`, joins the thread, and if the sequence never ran, logs `tracing::error!("controller dropped without an orderly shutdown")` in release builds and `debug_assert!`s in debug builds.
8. **Tests.**
   - Unit-test `Shutdown`: each step's failure is recorded and the later steps still run; `begin` twice runs the sequence once.
   - **Ordering test:** a fake controller records the sequence of calls. Assert the exact order `flush`, `Quitting`, `stop_accepting`, `gdb.close`, `host.close`, `clear_state`, `release_root`.
   - **Root-handoff test, in two processes:** quit host A while launcher B waits on the same root. Assert that B's `host-state.json` (written after B acquired the root) exists after A exits. Use `tests/test_host_ownership.py`'s structure; add a case there.
   - **Ready-write failure test:** make the storage root read-only after `HostLock` is taken (or inject a writer that fails). Assert exit code 1, the printed message, and that no bridge waits 20 seconds.

**Deliverables**
- `Supervisor::release_root`.
- `shutdown.rs`, `lotus_app.rs`, the coordinator wiring.
- Checked state writes.
- The tests.
- S11 entries for `main.rs` and `desktop_controller.rs` removed.

**Avoidables**
- Do not keep `cx.quit()` as the Quit command's handler.
- Do not let `Supervisor::close` decide when the root is released. The owner of the host-state file decides.
- Do not add a sleep anywhere in the sequence.

**Regression traps**
- `tests/test_shared_desktop_gestures.py` checks that "Ctrl+Shift+Q stopped the host, worker and both bridges … root reacquired after Quit" (`evidence/shared-host/report.json`, `gestures.checks`). Run it.
- **Closing the window in shared mode must still only minimize** (`lotus_window.rs:417-420`) and must not start `Shutdown`.
- `Terminate::Later` runs before document review in Silvestris (`silvestris:docs/lifecycle.md:94-98`). Lotus has no documents, so `request_quit` returns `Terminate` once the deferred task finishes. Test that path.

## E3. Real instance identity and a versioned handshake on the connection, with activation as a message

**Grounding**
- GSG §Newtypes versus type aliases (`#newtypes-versus-type-aliases`).
- GSG §Prefer named fields over tuples and non-newtype tuple structs (`#prefer-named-fields-over-tuples-and-non-newtype-tuple-structs`).
- Phase doc 4.4 instruction 2 asks to "Separate endpoint discovery from compatibility negotiation … through a versioned handshake before connecting a client" (`04-shared-host-and-assets.md:64`).
- Today:
  - `shared_host.rs:36` declares `HANDSHAKE_VERSION`, which is only used in the endpoint *name* (`local_socket.rs:50`, `local_mcp.rs:70-71`);
  - compatibility is a comparison of `host-state.json` against the request (`shared_host.rs:236-292`) done *before* connecting, so a host that restarts between the check and the connect is never re-checked;
  - `StateDocument.pid` is documented as the "instance generation" (`shared_host.rs:82-84`), but PIDs are reused;
  - `backend_of` guesses the backend from any path component named `azahar` or `citnlo` (`shared_host.rs:134-146`), although `host_resolve::Backend` exists (`crates/session/src/host_resolve.rs:25-28`).
- Activation is a nonce file (`shared_host.rs:318-343`) that the window polls on the GPUI thread on every `poll` (`lotus_window.rs:1595-1600` → `desktop_controller/lifecycle.rs:161-170` → `fs::read_to_string`). Phase doc 4.3 instruction 3 says filesystem work stays off GPUI.

**Depends on:** E2.

**Instructions**
1. **Types.** In `crates/desktop/src/shared_host/` (E4 creates the module tree; do E4 step 1 first if needed):
   - `pub(crate) struct InstanceId(u128)`. It is generated once per host from `SessionUuid::generate()` bytes (`lotus_protocol::envelope::SessionUuid`, already used in tests) and implements `Display`/`FromStr` as 32 lowercase hex digits.
   - `RequestPolicy` gains `backend: host_resolve::Backend` (or `BackendKind::Custom` for explicit workers), taken from the resolver. `main.rs` passes `resolved.backend`. Delete `backend_of`.
   - `RequestPolicy::digest(&self) -> PolicyDigest` (newtype over `[u8; 32]`) computes SHA-256 of the canonical JSON (sorted maps, normalized paths).
   - `StateDocument` v3 adds `instance` and `policy_digest`. Bump `STATE_VERSION` to 3 and `HANDSHAKE_VERSION` to 2.
2. **Wire protocol.** Messages are one line of JSON each, at most 4 KiB per line, with a 5-second read timeout on both sides:
   1. Host → client after accept: `{"lotus":2,"instance":"…","pid":N,"state":"ready","policy":"<hex digest>"}`.
   2. Client → host: one of `{"intent":"bridge","policy":"<hex>"}`, `{"intent":"activate"}` or `{"intent":"probe"}`.
   3. Host, by intent:
      - `bridge` with a matching policy: hand the stream to `server.for_connection().serve(stream)` (E4).
      - `bridge` with a different policy: write `{"error":"incompatible","detail":"…"}` naming the first differing setting (reuse `check_compatible`'s messages), then close.
      - `activate`: increment the controller's activation counter, write `{"ok":true}`, close.
      - `probe`: write `{"ok":true}`, close.
   4. Bridge: read the hello and check that `instance` equals the instance in the `host-state.json` it read. If not, the host restarted: re-run `wait_or_spawn` once. Send the intent, then copy bytes (E4).

   Put the codec in `shared_host/handshake.rs` as pure functions over `AsyncBufRead`/`AsyncWrite`, with unit tests over `tokio::io::duplex`.
3. **Activation.**
   - `main.rs`'s `activate_and_exit` (`:224-234`) sends the `activate` intent instead of writing the nonce file.
   - The controller's activation counter is published in `Update` as `activation: u64`.
   - The window compares the counter in `poll` (no filesystem access) and calls `silvestris::lifecycle::reopen(cx)`, which reaches `LotusApp::reopen` (E2).
   - Delete `request_activation`, `take_activation`, `activation_seen` and the `activate-request` file.
4. **Probing.** `Endpoint::probe` (`local_socket.rs:68-70`; `local_mcp.rs:84-86`) sends the `probe` intent and requires `{"ok":true}`, instead of treating "connect succeeded" as proof of a host.
5. **Tests.**
   - Codec round-trips and malformed lines.
   - A `bridge` intent with a different policy is refused before any MCP byte is exchanged: assert the server's `serve` was never called.
   - A hello whose instance differs from the state file makes the bridge re-wait.
   - Two `activate` intents increment the counter twice and the window activates twice.
   - Update `tests/test_shared_desktop_linux.py`'s activation checks ("the live window consumes activate-request…") to the new mechanism. Assert behaviour, not the file.

**Deliverables**
- `InstanceId`, `PolicyDigest` and the v3 state document.
- The handshake codec and its wiring.
- Activation over the transport.
- The nonce file removed.
- The tests.

**Avoidables**
- Do not keep the file-based activation "as a fallback".
- Do not put the policy in the socket or pipe name. That re-creates the "pinned to an old listing" problem Phase doc 4.4.2 warns about.
- Do not let an MCP byte reach a client before the handshake succeeded.

**Regression traps**
- **MCP clients send `initialize` immediately after spawning the bridge.** The bridge must buffer stdin until the handshake completes; `tokio::io::copy` starts only afterwards. Test: write `initialize` to the bridge's stdin before the host is ready, and assert the response arrives.
- **A recycled PID** (Phase doc 4.4 regression traps) is now handled by `probe` plus `instance`. Keep the zombie check (`shared_host.rs:203-221`) for liveness.

## E4. One portable bridge and serve implementation, robust to errors

**Grounding**
- GSG §When to define a trait versus an inherent implementation (`#when-to-define-a-trait-versus-an-inherent-implementation`): a trait is justified "to enable generic programming" across two real implementations.
- GSG §Generics versus `dyn Trait` (`#generics-versus-dyn-trait`).
- GSG §Prefer enum over bool in APIs.
- GSG §Reporting errors.
- The two transports duplicate each other: `bridge` at `local_socket.rs:125-154` and `local_mcp.rs:101-130`; `serve` at `local_socket.rs:94-122` and `local_mcp.rs:186-205`.
- Defects:
  1. `listener.accept().await?` (`local_socket.rs:104`) and `listener.connect().await?` (`local_mcp.rs:196`) end serving for good on any error.
  2. The peer check fails open: `.is_ok_and(|c| c.uid() != uid)` (`local_socket.rs:108-113`) accepts a peer whose credentials cannot be read.
  3. The bridge returns as soon as stdin reaches EOF (`tokio::select!` over the two copies, `local_socket.rs:144-147`, `local_mcp.rs:119-122`). The server's reply to the last request can be lost.
  4. `listen(first: bool)` on Linux (`local_socket.rs:74-91`) returns `AlreadyExists` *after a successful bind* when `first` is false. The flag only means something on Windows (`ServerOptions::first_pipe_instance`, `local_mcp.rs:154-181`).
  5. `runtime_directory()` (`local_socket.rs:189-210`) returns `/nonexistent-lotus-runtime` when the directory is unsafe, which later fails with an unrelated "No such file or directory".

**Depends on:** E3 (or do steps 1–2 before E3 and the rest after).

**Instructions**
1. **Turn `shared_host.rs` into a module tree.** This is a move-only commit. The leaves are:
   - `state_document.rs` (`HostState`, `StateDocument`, `write_state`, `read_state`, `live_state`, `clear_state`);
   - `request_policy.rs` (`RequestPolicy`, `check_compatible`, `Blocked`);
   - `process_liveness.rs` (`pid_alive`, `zombie`);
   - `spawn.rs` (`wait_or_spawn`, `try_spawn`, `coordination_lock`, `await_ready`);
   - `handshake.rs` (E3);
   - `bridge.rs`;
   - `serve.rs`.

   `shared_host.rs` keeps only `mod` lines, `pub(crate) use` re-exports, the version constants and the platform `Endpoint` re-export (`:28-31`). That satisfies S02.
2. **`serve.rs`.**
   - Define `pub(crate) trait LocalListener { type Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static; async fn accept(&mut self) -> io::Result<Self::Stream>; }`. Implement it for the Unix listener (in `local_socket.rs`) and the named-pipe listener (in `local_mcp.rs`, which owns the "create the next instance" step currently inline at `:197-199`).
   - Write `pub(crate) async fn serve_connections<L: LocalListener>(listener: L, server: LotusServer, shutdown: ShutdownSignal) -> io::Result<()>`. It holds the `MAX_CLIENTS` bound (one `const` here; delete the two copies), the per-connection handshake (E3) and the client `JoinSet`.
   - **Accept errors:**
     - classify `Interrupted`, `ConnectionAborted`, `ConnectionReset` and `WouldBlock`, plus `raw_os_error()` in {`EMFILE`, `ENFILE`, `ENOBUFS`, `ENOMEM`} on Unix and `ERROR_NO_DATA`/`ERROR_PIPE_CONNECTED` on Windows, as *transient*: log at `warn` with the count, back off (50 ms doubling to 1 s), continue;
     - anything else is *fatal*: write `HostState::Failed` with the error (E2's checked write), publish it in `Update` so the window shows "Local MCP stopped: …", and return.
   - `shutdown` resolving ends the loop cleanly (E2 step 2.2).
3. **Peer authorization (Unix).** Write `fn authorize_peer(credentials: io::Result<UCred>, expected_uid: u32) -> Result<(), PeerRefusal>`:
   - `Ok` only for a matching UID;
   - a mismatch and a failure to read credentials are both refused and logged.

   Unit-test all three cases.
4. **`bridge.rs`.** Write `pub(crate) async fn pipe_stdio<S: AsyncRead + AsyncWrite>(stream: S) -> io::Result<()>`:
   - copy stdin → stream;
   - **on stdin EOF, call `shutdown()` on the stream's write half**, then keep copying stream → stdout until EOF or a 10-second drain limit;
   - copy stream → stdout concurrently the whole time.

   Both `Endpoint::bridge` methods become: `wait_or_spawn` → connect → handshake (E3) → `pipe_stdio`. Delete the duplicated bodies.
5. **Listen APIs.**
   - Linux `listen()` takes no flag. It removes a stale socket path, binds, and sets mode `0o600`. Its doc says the caller must own the storage root, and `start_owned` is the only caller (`desktop_controller/lifecycle.rs:54-63`); add `debug_assert!(host.owns_root())`, a new `Supervisor` accessor.
   - Windows: `listen(PipeInstance::First | PipeInstance::Additional)` with a two-variant enum.
6. **Runtime directory.** `runtime_directory() -> io::Result<PathBuf>`. On refusal, return an error that names `XDG_RUNTIME_DIR` (or its absence), the fallback path, and which check failed (owner UID or mode).
7. **Tests.**
   - A fake `LocalListener` yields `EMFILE`, then a stream: `serve_connections` serves the stream.
   - A fake yields a fatal error: the state becomes `Failed` and `Update` carries the message.
   - **Drain test with `tokio::io::duplex`:** the client writes a request then EOF; the server replies after 200 ms; `pipe_stdio`'s stdout buffer contains the reply.
   - `authorize_peer` cases.
   - **Python:** add a case to `tests/test_shared_desktop_linux.py` that sends `initialize` and `tools/list` and then closes stdin. Both responses must be printed.

**Deliverables**
- The `shared_host/` tree.
- One `serve_connections`, one `pipe_stdio`.
- The `PipeInstance` enum.
- Fail-closed peer checks.
- The tests.
- `win-check` green: the Windows half compiles. Its runtime tests are K2.

**Avoidables**
- Do not use `dyn LocalListener` (GSG §Generics versus `dyn Trait`).
- Do not add a TCP listener (Phase doc 4.4 avoidable).
- Do not spawn a thread per connection.

**Regression traps**
- **The named-pipe server must create the next instance *before* handing the connected one to a client** (`local_mcp.rs:197-199`), or a second client sees `ERROR_PIPE_BUSY`. Keep that order inside the Windows `accept`.
- Half-closing a Windows named pipe is not the same as on Unix. On Windows, after stdin EOF, keep reading until the server closes or the drain limit passes; do not call `shutdown` if the pipe type does not support it. K2 tests this on Windows.

## E5. Asset approvals go through the refresh worker and the shared file UI (Phase doc 4.3 completion)

**Grounding**
- GSG §Prefer borrows over deep copies (`#prefer-borrows-over-deep-copies`): `local_approvals` clones two maps on every Settings render (`supervisor.rs:922-924`).
- GSG §Reporting errors.
- Phase doc 4.3:
  - instruction 1: "Add local file/directory selection and removal through the shared preferences/file UI";
  - instruction 3: "Use a bounded refresh worker with a dirty generation, one scan in flight and a coalesced follow-up … Move filesystem scans … off GPUI".
- Lotus today:
  - `approve_local_asset`, `approve_asset_directory` and `revoke_asset` call `rescan_assets()` synchronously on the caller (`supervisor.rs:946-966`, scan at `:933-937`), bypassing the single-in-flight worker;
  - `Command::OpenFile` runs `approve_local_asset` on the controller's async executor (`desktop_controller/commands.rs:202-203`);
  - Settings uses the OS picker `cx.prompt_for_paths` (`settings_window/assets.rs:137-176`), and so does `open_trace` (`lotus_window.rs:2938-2956`), while Open Content uses Silvestris's `OpenPanel` (`lotus_window.rs:2061-2079`).
- Silvestris: `silvestris:docs/consumers.md:548-556` (the Chaus example: `OpenPanel` in a `WindowRole::OpenPanel` window).

**Depends on:** E4 is not required; A4 is.

**Instructions**
1. **Approvals use the refresh worker.** In `supervisor.rs`, `approve_local_asset`, `approve_asset_directory` and `revoke_asset` write the catalog durably (unchanged) and then call `self.asset_index.request()` instead of `rescan_assets()`.
   - `resolve_asset` already re-checks authorization at use time (`supervisor.rs:2170-2198`), so a just-approved file loads before the listing refreshes, and a just-revoked file is refused even while a scan is in flight. **Write a test for each of those two statements first.**
   - Keep `rescan_assets` for tests and for hosts without a worker (`:931-932`). Rename it `rescan_assets_now` and document that it blocks.
2. **`Command::OpenFile`** (`commands.rs:202-229`) runs `host.approve_local_asset(&path)` inside `tokio::task::spawn_blocking`. Errors propagate unchanged.
3. **`local_approvals`** returns `LocalApprovals { files: &…, directories: &… }`, or a snapshot `Arc` taken from the catalog under one lock, instead of two cloned `BTreeMap`s. Settings reads it once per render.
4. **Settings "Add File…" / "Add Folder…"** present Silvestris `OpenPanel`, configured like Open Content (`lotus_window.rs:2071-2079`):
   - `can_choose_files(!directory)` and `can_choose_directories(directory)`;
   - `allowed_types(["3dsx"])` for files;
   - a `PanelStateStore` persisting `assets_panel` state through `DesktopPreferences`, exactly as `OpenPanelStates` does (`lotus_window/modal.rs:36-56`).

   Run the approval on the background executor, as `assets.rs:155-166` already does.
5. **`open_trace`** presents `OpenPanel` with `allowed_types(["jsonl"])`.
6. **Tests.**
   - With a deliberately stalled enumerator (reuse the existing stalled-scan test support), `approve_local_asset` returns before the scan completes, and `resolve_asset` succeeds.
   - A revoke during an in-flight scan is refused immediately.
   - The Settings Add-File button opens an `OpenPanel` (use the selectors pattern from `lotus_window/file_panel_acceptance.rs`).

**Deliverables**
- Asynchronous listing refresh after approval.
- `spawn_blocking` around approval in the controller.
- `OpenPanel` for asset and trace selection.
- The tests.

**Avoidables**
- Do not turn approval into an MCP tool, and do not expose host paths (Phase doc 4.3 avoidables).
- Do not scan from a GPUI callback.

**Regression traps**
- **The listing that MCP `lotus_list_cards` and the Settings pane show is now briefly stale after an approval.** The UI must not claim the asset is "approved and listed" until the refresh lands. Show "Approved; refreshing…" until the next snapshot generation (`asset_index`'s generation) includes the handle.

---

# Phase F — Workspace bridge, input and inspection-selection correctness

## F1. Remove the fake host generation; keep the revision ordering honest

**Grounding**
- GSG §Newtypes versus type aliases.
- `AGENTS.md:75` ("Avoid speculative architectural abstractions that lack a second backend or a concrete test").
- Phase doc 3.4 instruction 5: "Compare host generation first, then Lotus revision" (`03-workspace-console-and-targeting.md:76`).
- Production passes the **public revision as the generation**: `self.workspace_bridge.acknowledge(update.workspace.clone(), update.workspace.revision)` (`lotus_window.rs:1697-1699`). So the generation-first branch of `WorkspaceBridge::acknowledge` (`workspace_bridge.rs:299-322`) never does what its tests claim (`generation_wins_before_revision`, `:676`; `one_generation_cannot_change_a_public_revision`, `:778`).
- The window's supervisor lives in the same process and is created once per window. The only place a controller is replaced is a test (`shared_navigation.rs:698`). A host "restart with a smaller revision" therefore means a new process, a new window and a fresh bridge.

**Depends on:** G2 (for the test harness); can start after A4.

**Instructions**
1. **Decide and record.** Write in `errata.md` (B2) and `docs/architecture/ownership.md`:
   - the in-process host cannot restart under a live window, so Phase doc 3.4.5's generation comparison has nothing to compare;
   - the bridge orders acknowledgements by public revision only;
   - a future feature that replaces a window's controller must add a real generation, carried in `Update`, together with a test.

   Ask the owner to confirm this entry. It changes how a spec deliverable is satisfied.
2. **Remove the parameter.**
   - Delete the `generation` parameter, the `generation` field and `Admission::StaleGeneration` from `WorkspaceBridge` (`workspace_bridge.rs:225-254`, `:299-322`).
   - `acknowledge(snapshot)` refuses a snapshot whose revision is lower than the acknowledged one, or equal to it with a different layout (`:304-311`). It applies a newer one.
3. **Fix the tests.**
   - Delete `generation_wins_before_revision` and `one_generation_cannot_change_a_public_revision`, which test the removed concept.
   - Keep `acknowledgement_barriers_do_not_move_backwards` (`:800`).
   - Add a **window-level** test through G2's detached controller: publish revision 5, then revision 4 with a different layout. The window still shows revision 5's layout, and no input target moved backwards.

**Deliverables**
- The parameter removed.
- The errata and ownership entries.
- The window-level ordering test.

**Avoidables**
- Do not keep the parameter "for later".
- Do not pass a counter that is always 1.

**Regression traps**
- `TelemetryOnly` (an equal revision with an equal layout) must still refresh telemetry without touching layout (Phase doc 3.4.5). Keep a test for it.

## F2. Projection correctness: no discarded focus, one set of constants

**Grounding**
- GSG §Reporting errors.
- GSG §Avoid abbreviations / magic values, in spirit.
- `workspace_bridge.rs:125-139` builds the widget projection and discards a failed `Focus` with `let _ = controller.apply(...)`. The widget can then show focus on the first pane while the public snapshot says `Second`, so UI and MCP disagree (Phase doc 3 exit).
- `workspace_bridge.rs:111` hard-codes `ratio.clamp(0.2, 0.8)` instead of `lotus_session::workspace::{RATIO_MIN, RATIO_MAX}` (`session/src/workspace.rs:25-26`).
- `WorkspaceId(1)` is repeated at `session/src/workspace.rs:267`, `workspace_bridge.rs:118`, `:120` and `lotus_window.rs:819`.

**Depends on:** C5.

**Instructions**
1. Add `pub const WORKSPACE_ID: WorkspaceId = WorkspaceId(1);` in `lotus_session::workspace`, with a doc comment saying Lotus has exactly one workspace per host. Use it at all four places.
2. Use `RATIO_MIN` and `RATIO_MAX` in the clamp.
3. Add `ProjectionError::Focus(String)`, and return it when the `Focus` operation is refused. `reconcile` (`workspace_bridge.rs:328-344`) propagates it. The window logs it with the snapshot revision and keeps the previous widget projection, rather than install a wrong one.
4. **Test:** a snapshot with a split focused on `Second` projects to a controller whose focused group is the second group. Assert on `controller.workspace().focused_group()`.

**Deliverables**
- The constants.
- The error variant and its propagation.
- The test.

**Avoidables**
- None specific.

**Regression traps**
- `project` is also used by `reject` (`:387-391`). A focus failure during rejection must not leave the widget on the stale proposal. Test reject-then-focus-failure: the previous acknowledged projection stays.

## F3. Input publication order and an honest input owner

**Grounding**
- GSG §Use context strings to clarify assertions.
- GSG §Don't overuse type inference (clarity of what is published).
- `lotus_window.rs:2225-2230`: `touch_at` publishes once if the touch moved sessions, then publishes again unconditionally. By then `InputState::hold_touch` (`lotus_window/input.rs:49-57`) has already set both the new session and the new coordinates, so both publications are identical.
- The comment at `input.rs:47-48` says the move is reported "so the caller publishes the new target before coordinates"; the code does not do that.
- `input.rs:1-6` claims the owner guarantees "a release reaches the worker that received the press". That guarantee lives in `lotus_input`'s router, reached through `InputRouting::keyboard_keys` (`input_routing.rs:297-302`).

**Depends on:** D4.

**Instructions**
1. Split `hold_touch` into two methods:
   - `retarget_touch(&mut self, session: &str) -> TouchTarget`, where `TouchTarget` is a two-variant enum `Unchanged` / `Moved`;
   - `set_touch(&mut self, coordinate: Option<(u16, u16)>)`.
2. `touch_at` calls `retarget_touch`. On `Moved` it publishes with `touching = None` first (the release on the old target and the new target with no contact). Then it calls `set_touch` and publishes once.
3. Rewrite `input.rs`'s module doc:
   - this owner records which keys are held and where the pointer touch started;
   - the router behind `InputRouting` turns target changes into releases on the old target;
   - name the router type and file.
4. **Tests with the worker input trace** (the mock-native harness used by `input_routing` tests):
   - a touch moved from A to B produces A-release, then B-target-without-contact, then B-contact, in that order;
   - an unmoved drag produces exactly one publication per pointer event.

**Deliverables**
- The two methods.
- The ordered publication.
- The corrected doc.
- The tests.

**Avoidables**
- Do not move the router's invariant into the window.

**Regression traps**
- **Touch coordinates are bottom-screen guest pixels from the drawn rectangle** (Phase doc 3.5.4). Do not change how coordinates are computed (`console.rs:803-811`).

## F4. Inspection selection by message, not by reaching into the controller's mutex

**Grounding**
- GSG §Avoid `Rc` and `Arc` (`#avoid-rc-and-arc`): shared mutable state across layers.
- GSG §Prefer `expect` over `unwrap`.
- The window writes the controller's shared state directly: `*controller.inspection_selection.lock().unwrap() = …` at `lotus_window.rs:494-499` and `:2844`. The inspector loop reads the same `Arc<Mutex<InspectionSelection>>` (`desktop_controller/polling.rs:59`, field `inspection_selection` in `Loops`, `desktop_controller.rs:459`).

**Depends on:** A4.

**Instructions**
1. Replace the `Arc<Mutex<InspectionSelection>>` with a `tokio::sync::watch` channel:
   - the controller keeps the `Sender` and exposes `pub fn select_inspection(&self, selection: InspectionSelection)`, which calls `send_replace`;
   - the inspector loop holds the `Receiver` and reacts to `changed()` instead of re-reading on every tick.
2. Replace both window writes with `controller.select_inspection(...)`.
3. Delete the public `inspection_selection` field from `DesktopController`.
4. **Test:** a selection change reaches the loop. With a stalled worker, the loop picks up the newest selection once and drops the stale one. Extend `responsive_controller::a_stalled_preview_and_inspector_do_not_delay_the_next_selection`.

**Deliverables**
- The channel.
- The two `unwrap`s gone.
- The test.

**Avoidables**
- Do not wrap the channel in another `Arc<Mutex<…>>`.

**Regression traps**
- `InspectionSelection` carries an offset and a CPU query (`lotus_window.rs:2833-2843`). Make sure `send_replace` gets the *full* value; a partial update would race.

---

# Phase G — Tests that exercise production

## G1. Remove `#[cfg(test)]` from production bodies

**Grounding**
- GSG §Use the right per-codebase test framework.
- Phase doc 1.3 regression trap: "Inspect both the painted child and hit box at 100% and 150%. A growing parent around a 32 px static image gives a false pass" (`01-release-and-toolbar.md:61`).
- Today:
  - `shared_navigation.rs:248-253` and `:488-493` wrap the artwork in an extra `div` **only in test builds**, so the hit-box test measures a tree that never ships;
  - `lotus_window.rs:2007-2023` mutates the workspace locally under `#[cfg(test)]` when there is no controller.
- GPUI records `debug_selector` in any debug build (`.github/workflows/linux.yml:56`, "GPUI only records debug selectors with debug assertions enabled"). Production code already calls `.debug_selector` unconditionally, for example `settings_window/shared.rs:253` and `console.rs:363-366`.

**Depends on:** G2 (for the `lotus_window.rs` branch).

**Instructions**
1. In `shared_navigation.rs`, make the wrapper `div().flex_none().debug_selector(...)` **unconditional** in both places, so test and production trees are identical. Then:
   - add an assertion to the existing hit-box test (`e7375aa`'s test) that the wrapper's bounds equal the artwork's bounds at 100% and 150%, so the wrapper cannot hide growth;
   - add a test that the **row's** interactive bounds are unchanged by the wrapper.
2. Delete the `#[cfg(test)]` branch in `set_focused_screens` (`lotus_window.rs:2007-2023`). Tests that exercised Screens without a controller now use G2's detached controller and assert the `Command::Workspace(SetScreenLayout{…})` that is sent.
3. `cargo xtask check` must show S09 empty.

**Deliverables**
- S09 empty.
- The new bounds assertions.

**Avoidables**
- Do not move the test-only branch into a `#[cfg(test)]` helper method; that is still a different production path.

**Regression traps**
- A `flex_none` wrapper around an `img` can still change baseline alignment in the row. Compare the row capture at 100% before and after. Use `tools/capture_toolbar_matrix_linux.py`'s single-row mode, or a GPUI bounds test of the label.

## G2. A detached controller handle and a live test host

**Grounding**
- GSG §Avoid `Rc` and `Arc`; GSG §Generics versus `dyn Trait` (no trait object for test seams).
- `AGENTS.md:79-83` (definition of done: a test that would fail without the change).
- `LotusWindow::test_preview` (`lotus_window.rs:366-372`) builds a window with `controller: None`. Many command tests run with no controller and exercise paths production never takes. For example, `shared_commands/tests.rs:116`, `:505` and `:573` all call `test_preview`.
- `crate::mock_native_worker()` (`desktop/src/lib.rs:51-66`) already supports live mock-worker tests.

**Depends on:** A4.

**Instructions**
1. **Inventory** every `self.controller` and `controller.` use in `crates/desktop/src/lotus_window*`, with `git grep -n "controller\b"`. List the operations the window needs:
   - send a `Command`;
   - read the latest `Update`;
   - wait for window updates;
   - the `UiMetrics` sink;
   - the input routing handle;
   - the runtime handle for Settings;
   - the host `Arc` (for Settings and MCP status);
   - `set_preview_visible`, `set_visible_sessions`, `select_inspection` (F4);
   - activation (E3).
2. **Create `crates/desktop/src/desktop_controller/controller_handle.rs`** with `pub(crate) struct ControllerHandle`, holding exactly what the inventory found as cloned channel ends and `Arc`s. `DesktopController::handle(&self) -> ControllerHandle` builds it. The window stores `Option<ControllerHandle>` instead of `Option<DesktopController>`; the controller itself is owned by `LotusApp` (E2).
3. **Add `ControllerHandle::detached() -> (ControllerHandle, DetachedController)`** under `#[cfg(any(test, feature = "test-support"))]`. It is a separate constructor; S09 only bans `cfg(test)` inside bodies. `DetachedController` exposes:
   - `commands(&self) -> Vec<Command>`, draining the receiver;
   - `publish(&self, update: Update)`;
   - `input_trace(&self)`, from a recording `InputRouting` built over a mock-native `Supervisor`.
4. **Replace `test_preview`.** A window under test always has a `ControllerHandle`, detached or live. Delete the "no controller" test paths. Production still allows `None` for a window whose controller failed to start (`main.rs:320-346`). Add a test for that path: the window shows the startup error and every command is disabled.
5. **Create `TestHost`** in `crates/desktop/src/test_host.rs` under `#[cfg(test)]`. It starts a real `Supervisor` with the mock-native worker in a temp root and a real `DesktopController`, and returns `(ControllerHandle, TestHost)`, where `TestHost::drop` runs the E2 shutdown. The live tests (`tiled_workspace…`, `mcp_single_presents_b…`) use it.

**Deliverables**
- `ControllerHandle`, `detached()`, `TestHost`.
- `test_preview` rewritten.
- Every window test on a production path.

**Avoidables**
- Do not introduce a `trait Controller` with a fake implementation. One concrete handle with channel ends is enough (GSG §When to define a trait…).

**Regression traps**
- `DetachedController::publish` must wake the window exactly the way the real controller does (`window_updates` watch, `desktop_controller/lifecycle.rs:89`). Otherwise tests pass without exercising `poll`'s wake-up path. Assert that `poll` ran, using a counter in `UiMetrics`.

## G3. Split the mega-tests into scenario tests

**Grounding**
- GSG §Use context strings to clarify assertions.
- GSG §Use the right per-codebase test framework.
- Tests over 120 lines:
  - `lotus_window.rs:4311` `tiled_workspace_keeps_layouts_screens_and_two_workers` (645 lines);
  - `lotus_window/breakpoints.rs:765` (457);
  - `settings_window/shared.rs:923` `settings_window_matches_a_headless_server_on_the_same_host_configuration` (309);
  - `lotus_window/shared_shell.rs:1018` (277);
  - `lotus_window.rs:4090` `mcp_single_presents_b_while_a_stays_selected_in_the_window` (216);
  - `lotus_window/shared_toolbar.rs:487` (190);
  - every other test S03 reports over 120 lines.

**Depends on:** G2.

**Instructions**
1. For each mega-test, first list its assertions in order (`grep -n "assert"` within the function). Group them into scenarios: each group shares setup and checks one behaviour, for example "vertical split at 0.3 ratio paints both consoles".
2. Move the shared setup into fixture functions in the test module. For the tiled test that means: start the two-worker host, open a window at a size, tile A and B, and wait for both previews.
3. Write one `#[test]` per scenario. Each name states the behaviour. Each test is at most 120 lines. Every assertion has a context string.
4. **Prove that no assertion was lost.** The commit body contains the old assertion list and, for each assertion, the new test that holds it.
5. Delete the mega-test in the same commit as its replacements.

**Deliverables**
- S03's test-tier baseline empty.
- The assertion mapping in each commit.

**Avoidables**
- Do not share mutable state between tests through statics.
- Do not make tests depend on run order.

**Regression traps**
- **The live two-worker tests spawn processes.** Splitting one test into many multiplies startup cost. Use one fixture per test, not one per assertion, and keep the scenario count reasonable (about 8–12 for the tiled test). Mark the slowest with a comment naming their runtime.

## G4. One regression test per fixed defect, and mutation testing on the policy modules

**Grounding**
- GSG §Use the right per-codebase test framework.
- `AGENTS.md:81` ("Include a test that would fail without the change").
- Appendix A maps every audit defect to a task. Every task in phases C–F must leave a test behind, except pure deletions, which leave a coverage map (C2).

**Depends on:** A7, phases C–F.

**Instructions**
1. For each Appendix A row, add the test name to the row's "test" column. A row with no test and no "deletion" note blocks this task.
2. Run `cargo xtask mutants` on the `[mutation_targets]` (A7). For each surviving mutant, either add a test that kills it, or add an entry to `xtask/mutants-allow.toml` with a reason explaining why the mutant is equivalent (for example "`>=` vs `>` on a value that is never equal by construction, see `<file:line>`").
3. Record the before and after mutant counts in `docs/cleanup/testing.md`.

**Deliverables**
- Appendix A fully populated.
- Zero unexplained surviving mutants in the target modules.

**Avoidables**
- Do not exclude a whole function from mutation testing to silence it.

**Regression traps**
- cargo-mutants rebuilds once per mutant. Run it with a warm shared target directory, and on one module at a time when iterating.

---

# Phase H — Decompose for real

**Read Phase 0.3 again before every task in this phase.** The measure of success is the type-level numbers, not file lengths:

| Type | Now (`46f7244`) | Target at the end of phase H |
|---|---|---|
| `LotusWindow` | 68 fields; 177 methods in 21 impl blocks across 19 files; 9,382 impl lines | ≤ 16 fields; all inherent methods in one file; ≤ 30 methods |
| `Supervisor` | 23 fields; 126 methods in 5 files; 3,792 impl lines | ≤ 16 fields; ≤ 40 methods (facade exception); one file |
| `Loops` (controller) | 25 fields; 6 impl blocks in 6 files | deleted; one struct per loop, each holding only what it uses |
| `SettingsWindow` | 20 fields; 9 impl blocks; holds `WeakEntity<LotusWindow>` | ≤ 16 fields; one file; does not name `LotusWindow` |
| Functions > 80 lines (production code, test modules excluded) | 123 | 0, except entries in `exceptions.toml` |
| `pub(crate)` items in `lotus-debugger` | 116 | ≤ 20 |

`cargo xtask structure --report` produces these numbers. Paste the before and after into each task's last commit.

**Module naming for this phase.** A parent module and the type it is named after use the inception layout: `supervisor.rs` (only `mod`s and re-exports) plus `supervisor/supervisor.rs` (the `Supervisor` type). Callers keep their paths (`lotus_session::supervisor::Supervisor`) through the parent's `pub use`. A3 turns `clippy::module_inception` off for this reason.

## H0. Write the ownership map before writing code

**Grounding**
- GSG §Name source files and leaf modules after the primary user-defined item.
- GSG §Don't implement APIs in non-leaf modules.
- Phase doc 5.1 deliverable: "A state-owner map tied to actual modules".
- The phase 5 map (`evidence/decomposition.md:9-24`) does not match the code. For example, it says `lotus_window.rs` owns "controller handle, workspace bridge, tiled-workspace entity, console entities, pane widths, zoom, preferences entity", while `lotus_window.rs:259-363` also holds 18 inspector fields, 7 status fields and the dead drag fields.

**Depends on:** phases C–G complete.

**Instructions**
1. Create `docs/architecture/ownership.md`. For every type below, write a section with: file, state (fields), invariants, inputs, outputs, `Entity` or plain struct (Phase 0.3 step 2), and the source fields and methods it takes over (with `lotus_window.rs:N` citations).
2. Use this target field assignment for `LotusWindow`. Line numbers are those of `lotus_window.rs:259-363`:

   | Today's field(s) | New owner (file) | Kind |
   |---|---|---|
   | `command_palettes` 269, `gdb_panel` 270, `gpu_capture` 271, `registers` 326, `inspection` 327, `debug_request` 328, `debug_history` 329, `snapshot_forms` 330, `timeline_forms` 331, `kernel_panels` 333, `toggled_debug_details` 334, `inspection_panel` 335, `inspector_state` 336, `memory_panels` 337, `cpu_forms` 338, `breakpoint_panels` 339, `surface_image` 340, `surface_target` 341, plus `Selection::inspected` (`selection.rs:15`) | `InspectorPane` (`crates/desktop/src/inspector/inspector_pane.rs`) | `Entity` |
   | `workspace_bridge` 276, `tiled` 278, `_tiled_events` 279, `tiled_stale` 281, `consoles` 283, `tiles` 298, `split_held` 309, `tile_over_sidebar` 311, `console_visibility` 315, `visibility_measured` 318, `cancel_active_drag` 321, `workspace_rejection_seen` 323, `resolved_sent` 325, `zoom` 362, `input` 352 | `WorkspacePane` (`crates/desktop/src/workspace_pane/workspace_pane.rs`) | `Entity` |
   | `workspace` 296 | **deleted**: it duplicates `WorkspaceBridge::acknowledged()` (see the `clone_from` at `lotus_window.rs:1700-1701`, `:1714-1715`) | — |
   | `shared_sources` 264, `navigation` 272, `source_branches` 273, `source_context` 274 (a 3-tuple; becomes a named struct), plus `Selection::selected` (`selection.rs:13`) | `NavigationPane` (`crates/desktop/src/navigation_pane/navigation_pane.rs`) | `Entity` |
   | `shared_plan` 260, `shared_plan_key` 263, `overlay_width` 301, `overlay_drag` 302, `recent` 359, `drag` 360, plus `Selection::inspect_tile` (`selection.rs:18`) | `ShellLayout` (`crates/desktop/src/lotus_window/shell_layout.rs`) | plain struct |
   | `error` 342, `dismissed_error` 343, `mcp` 344, `pending` 345, `waiting` 346, `artifacts` 347, `gauges_expanded` 361, `startup_error` 285 | `StatusModel` (`crates/desktop/src/lotus_window/status_model.rs`) | plain struct |
   | `sessions` 288, `cards` 289, `assets` 290, `max_sessions` 291, `control` 292, `controllers` 349 | `HostView` (`crates/desktop/src/lotus_window/host_view.rs`), an immutable snapshot built once per update and shared as `Arc<HostView>` | plain data |
   | `modals` 357 (after D5 only the Open Content provider and state remain) | `OpenContent` (`crates/desktop/src/lotus_window/open_content.rs`) | plain struct |
   | `shared_commands` 265 | `SharedCommands` (stays; descriptors read `CommandInputs`, not `&LotusWindow`; see H4) | plain struct |
   | `focus` 350, `window_handle` 287, `controller` 284 (now `Option<ControllerHandle>`, G2), `preferences` 355, `_scale_observation` 268 | `LotusWindow` (composition root) | — |

   `selection.rs` disappears. Its three fields belong to three different owners, which is a sign phase 5 grouped them by "things about which session" rather than by invariant.
3. Write the target for `Supervisor` (H7), `DesktopController` (H6), `SettingsWindow` (H8), `lotus-debugger::variables` (H9) and the non-leaf modules (H10) in the same document. Use the tables in those tasks.
4. Add H03-style link checking: every file path in `ownership.md` must exist once the owning task is done. Add a `--allow-missing-planned` flag for paths marked `(planned)`.

**Deliverables**
- `docs/architecture/ownership.md` with every section, reviewed by the owner before H1 starts.

**Avoidables**
- No code changes in this task.

**Regression traps**
- If an invariant cannot be stated in one sentence, the owner is wrong. Split it, or choose different state.

## H1. Extract the inspector: panels first, then `InspectorPane`

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Name source files and leaf modules after the primary user-defined item.
- GSG §Prefer borrows over deep copies (narrow inputs).
- Phase doc 5.1 instructions 1–2 and avoidable: "no … 1,000-line impl blocks moved wholesale into child files that still borrow the entire window" (`05-decomposition-and-release.md:24-31`).
- The panels are `impl LotusWindow` blocks today:

  | File | Impl block | Lines | Functions |
  |---|---|---|---|
  | `inspector.rs` | `:21` | 756 | 5 |
  | `breakpoints.rs` | `:191` | 531 | 9 |
  | `kernel_panel.rs` | `:77` | 515 | 3 |
  | `memory_panel.rs` | `:62` | 503 | 6 |
  | `event_timeline.rs` | `:37` | 483 | 2 |
  | `command_palette.rs` | `:180` | 433 | 6 |
  | `gpu_capture.rs` | `:185` | 428 | 5 |
  | `cpu_panel.rs` | `:50` | 418 | 4 |
  | `snapshots_panel.rs` | `:99` | 274 | 1 |
  | `memory_search.rs` | `:105` | 270 | 1 |
  | `gdb_panel.rs` | `:44` | 187 | 3 |
  | `builds_panel.rs` | `:8` | 124 | 1 |

- Their coupling to the window is small and known. Each panel only reads its own form map plus `sessions`, `control`, `inspection_panel`, `inspector_state`, `debug_request`/`debug_history` and `error`. It calls only these window methods:
  - `inspection_target` (`lotus_window.rs:2908`);
  - `debug_command` (`:2918`);
  - `send` (`:1945`);
  - `show_panel` (`:2958`);
  - `sync_inspection_selection` (`:2829`);
  - `change_inspection_page` (`:2848`);
  - `inspection_offset` (`:2817`);
  - `cpu_query` (`:2823`);
  - `open_trace` (`:2938`);
  - `dispatch_inspector_command` (`shared_commands/dispatch.rs:170`);
  - `inspector_control` and `panel_history` (`shared_commands/scope.rs:36-90`);
  - `jump_to_*` (`memory_panel.rs:63`, `breakpoints.rs:220-239`).
- `kernel_panel.rs:47` takes a closure typed `Fn(u32, &mut LotusWindow, &mut Context<LotusWindow>)` (P2).

**Depends on:** H0.

**Instructions**
1. **Shared vocabulary.** Create `crates/desktop/src/inspector.rs` (non-leaf: `mod` lines and `pub(crate) use`) with these leaves:
   - `inspector_intent.rs`: `pub(crate) enum InspectorIntent`. One variant per thing a panel asks of the outside world, derived from the call list above:
     - `Debug { target: SessionTarget, panel: Panel, command: DebugCommand }` (replaces `debug_command` and `dispatch_inspector_command`);
     - `Controller(Command)` (replaces `send` for non-debug commands: GDB, inspect, cancel);
     - `SelectInspection(InspectionSelection)` (F4);
     - `ShowPanel(Panel)`;
     - `OpenTrace`;
     - `ReportError(String)`;
     - `Confirm { action, target }` (destructive debugger commands, presented by D5's sheet).
   - `panel_input.rs`: `pub(crate) struct PanelInput { target: Option<SessionTarget>, control: ControlState, host: Arc<HostView>, history: Arc<VecDeque<DebugRequest>> }`. `ControlState` is an enum with `Allowed`, `Denied`, `LeaseBlocked` and `Busy`, computed once with the logic of `inspector_control` (`scope.rs:78-90`). It replaces the `bool`, following GSG §Prefer enum over bool in APIs.
2. **One panel per commit, in this order**, from least to most coupled: builds, gdb, snapshots, kernel, event timeline, memory search with memory (one commit, because `memory_panel.rs` calls `render_memory_search`), GPU capture, breakpoints, CPU, command palette. For each panel X:
   1. **Move the existing tests** for X into the new file's test module first, as a move-only commit if they live in X's file today.
   2. **Create `crates/desktop/src/inspector/<x>_panel.rs`** with `pub(crate) struct XPanel`:
      - its state is the per-target form map that was a `LotusWindow` field (for example `cpu_forms: BTreeMap<SessionTarget, CpuForm>`), and nothing else;
      - it implements `Render` and `EventEmitter<InspectorIntent>`;
      - it has `pub(crate) fn set_input(&mut self, input: PanelInput, cx: &mut Context<Self>)`.
   3. **Move the render and helper functions** from the `impl LotusWindow` block into `impl XPanel`, changing every:
      - `self.<form map>` to `self.<field>`;
      - `self.inspection_target()` to `self.input.target`;
      - `self.debug_command(..)`, `self.send(..)`, `self.show_panel(..)` etc. to `cx.emit(InspectorIntent::…)`;
      - `self.error = …` to `cx.emit(InspectorIntent::ReportError(…))`.

      **A function longer than 80 lines may not be moved as is.** Split it while moving: rows built by a pure function from `PanelInput` into small view-model structs, a renderer per section, and listeners that only emit intents. Test the pure functions directly.
   4. **In `LotusWindow`:**
      - replace the form-map field with `x_panel: Entity<XPanel>`, created in `build`;
      - subscribe to its intents with one handler, `fn apply_inspector_intent(&mut self, intent: InspectorIntent, window, cx)`, which maps each variant to the existing behaviour;
      - push `set_input` from `poll` when the inputs change.

      **Delete the old `impl LotusWindow` block from X's file in the same commit**, and delete X's file if it is now empty.
   5. **Fix `kernel_panel.rs:47`'s closure.** The closure becomes an `InspectorIntent::SelectThread { … }` or a method on `KernelPanel`.
3. **Then extract `InspectorPane`:**
   - It owns the panel entities, the shared state from the H0 table and `render_inspector`.
   - Split `render_inspector` (`inspector.rs:54`, 500 lines) into a header (target, pin and close), the view rail, the body (a `match` on `Panel` returning the panel entity), the request history, and the utilities menu. Each piece is at most 80 lines.
   - Move these window methods into `InspectorPane`, and fix callers:
     - `debug_details_visible`, `choose_inspection`, `persist_inspection_panel` (it now uses the `DesktopPreferences` entity directly), `inspection_offset`, `cpu_query`, `sync_inspection_selection` (now emitting `SelectInspection`), `change_inspection_page`, `set_inspection`, `retain_current_inspection` and `inspection_target` (`lotus_window.rs:2782-2916`);
     - `panel_history`, `reply_data`, `inspector_action` and `inspector_control` (`shared_commands/scope.rs:35-90`).

     These four do not belong in "scope", P13.
   - `show_panel` (`:2958-2974`) splits: the inspector part (choose and persist the view) goes into `InspectorPane`, and the pane-opening part becomes `InspectorPaneIntent::Reveal`, handled by `ShellLayout` (H4).
4. After the last commit: `cargo xtask structure --report` shows no `impl LotusWindow` outside `lotus_window.rs`, and no file under `crates/desktop/src/inspector/` mentions `LotusWindow` (S17).

**Deliverables**
- `crates/desktop/src/inspector/` with one file per panel plus `inspector_pane.rs`, `inspector_intent.rs` and `panel_input.rs`.
- 18 fields removed from `LotusWindow`.
- The panel tests moved and green.
- New pure tests for each panel's row builders.

**Avoidables**
- Do not give a panel a `WeakEntity<LotusWindow>`.
- Do not create an "InspectorContext" struct with every field in it. That is P3 again.
- Do not let a panel read another panel's state. If two panels need the same data, it goes in `PanelInput`.

**Regression traps**
- **Frozen GPU captures must stay detached from live actions** (Phase doc 5.2 instruction 2). `GpuCapturePanel` must check `snapshot.target` currency exactly as `retain_current_inspection` does (`lotus_window.rs:2883-2906`).
- **Images must be released with `cx.drop_image`** when a result is replaced (`lotus_window.rs:2869-2881`), or GPU memory leaks. The owner of `surface_image` is now `InspectorPane`. Test that replacing a result drops the old image once.
- **A delayed response for target A must never paint into target B** (Phase doc 5.2 instruction 3). Keep `snapshot_current` checks at the `InspectorPane` boundary, and keep the existing test.

## H2. Extract `WorkspacePane`: bridge, consoles, guest input and drags

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Avoid `Rc` and `Arc`.
- Phase doc 3.4 and 3.5; Phase doc 5.1 instruction 1.
- `decomposition.md:45-48` defers "workspace drag geometry and … tiled-workspace snapshot" projection out of the window. This task does it.
- Window methods to move:
  - `tiled_workspace` (`lotus_window.rs:~607`) and the workspace event handler (`:706-…`);
  - `drag_view`, `console_drag` and `drop_console_on_sidebar` (`:790-864`);
  - `prepare_console_views` (`:868`), `sync_consoles` and `stash_empty_workspace` (`:1244-1249`), `reconcile_tiled`;
  - `refresh_auto_axis` (`:1079-1134`), `publish_render_observations` (`:1139-1240`) and `report_resolved`;
  - `screens_of`, `focused_screens` and `set_focused_screens` (`:1982-2028`);
  - `keyboard_target` (`:2109`), `publish_input`, `release_input`, `button` and `touch_at` (`:2115-2235`);
  - `tile_with` (`:2383-2406`) and `tile_gauges` (`:955-…`).
- `console.rs:837-846` holds `Rc<RefCell<ConsoleViews>>` and `parent: WeakEntity<LotusWindow>`.

**Depends on:** H1.

**Instructions**
1. Create `crates/desktop/src/workspace_pane.rs` (non-leaf) with:
   - `workspace_pane/workspace_pane.rs` (`WorkspacePane`);
   - `workspace_pane/guest_input.rs` (the `InputState` from `lotus_window/input.rs`, renamed `GuestInput` after what it holds);
   - `workspace_pane/workspace_intent.rs`.

   Move `console.rs`, `console_policy.rs` and `targeting.rs` under `workspace_pane/`. Those are move-only commits.
2. `WorkspaceIntent` has these variants:
   - `Controller(Command)` (workspace operations, select, inspect);
   - `VisibleSessions(Vec<String>)` (to `ControllerHandle::set_visible_sessions`);
   - `PreviewVisible(bool)`;
   - `ToggleTileInspector(String)` (to `ShellLayout` and `InspectorPane`);
   - `ReportError(String)`;
   - `FocusedConsoleChanged(Option<String>)` (to toolbar descriptors and `StatusModel`).
3. Move the H0 fields and the methods listed above into `WorkspacePane`, in this order, one commit each:
   1. guest input (`GuestInput` with `publish_input`, `release_input`, the D4 key path, F3's touch path);
   2. console entities and the provider (`ConsoleViews`, `ConsoleProvider`, `prepare_console_views`, `sync_consoles`, `stash_empty_workspace`);
   3. the bridge and the mounted `TiledWorkspace` (`tiled_workspace`, events, `reconcile_tiled`, rejection handling from `poll` `:1694-1721`);
   4. visibility and paint observations (`publish_render_observations`, `report_resolved`, `console_visibility`, `visibility_measured`);
   5. Auto axis and screens (`refresh_auto_axis`, `split_held`, the screens methods);
   6. drags (`drag_view`, `console_drag`, `drop_console_on_sidebar`, `tile_over_sidebar`, `cancel_active_drag`) and `tile_with`/`tile_gauges`.
4. `ConsoleView` (`console.rs`) changes its `parent` to `WeakEntity<WorkspacePane>`. Keep `Rc<RefCell<ConsoleViews>>`; it is required because the framework's `ViewProvider` cannot borrow the pane while the widget renders (`console.rs:833-834`; Phase doc 3.5.1). Add an `exceptions.toml` entry under GSG §Avoid `Rc` and `Arc`, with that reason and the Silvestris API (`silvestris:crates/silvestris-tiling/src/provider.rs:82`, `ViewProvider`).
5. Delete `LotusWindow::workspace` (the duplicate snapshot). Callers read `workspace_pane.read(cx).acknowledged()`.

**Deliverables**
- `WorkspacePane` with all H0 fields.
- About 15 fields removed from `LotusWindow`.
- No `impl LotusWindow` in console code.
- The Phase 3 live tests green unchanged:
  - `tiled_workspace…` (after G3's split);
  - `mcp_single_presents_b…`;
  - `input_routing::*`;
  - the `responsive_controller` stall tests.

**Avoidables**
- Do not keep a second copy of the acknowledged snapshot anywhere.
- Do not let `NavigationPane` or `InspectorPane` read `WorkspacePane` fields. They receive what they need in their inputs.

**Regression traps**
- **The order matters: install a newer acknowledgement, then reconcile the widget, then stop the active drag** (`lotus_window.rs:1697-1720` and `render` `:3105-3125`). Keep it exactly, and keep the test that an external commit cancels a widget gesture (`workspace_bridge.rs:1213`).
- **Visibility events can arrive after a newer projection** (Phase doc 3.6 regression traps). Keep the filtering by stable `ViewInstanceId` (`lotus_window.rs:312-315`).

## H3. Extract `NavigationPane`: source list, rows and row actions

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Prefer named fields over tuples and non-newtype tuple structs: `source_context: (u64, bool, String)`, `lotus_window.rs:274`.
- Phase doc 5.1 instruction 1 ("Move source-list rows, stable selection/reveal and row actions to a navigation owner").
- `shared_navigation.rs:93` holds `impl LotusWindow`, 467 lines with 10 functions.
- `render_sidebar` is at `lotus_window.rs:2239` and `session_name` at `:2568`.

**Depends on:** H2.

**Instructions**
1. Create `crates/desktop/src/navigation_pane.rs` (non-leaf) with `navigation_pane/navigation_pane.rs` (`NavigationPane`, an `Entity`) and `navigation_pane/source_context.rs`. `SourceContext { revision: u64, controllers_changed: bool, selected: String }` replaces the 3-tuple; name the fields after what `lotus_window.rs:1930` actually compares.
2. Merge today's `crate::navigation::Navigation` (`crates/desktop/src/navigation.rs`, 283 lines) into `NavigationPane`'s module as its row model, or keep it as the pure row builder that `NavigationPane` owns. Decide by its invariants (H0) and write the decision down.
3. Move `shared_navigation.rs`'s `impl LotusWindow` methods and `render_sidebar` into `impl NavigationPane`. Row actions emit `NavigationIntent`:
   - `Select(String)`;
   - `RowCommand { target: SessionTarget, command: SessionCommand }` (Stop and Reset go through D5's sheet);
   - `OpenSettings(settings_window::Target)`;
   - `StartCard(String)`;
   - `Fork(...)`.
4. Move `session_name` (`lotus_window.rs:2568-2573`) to `session_tree.rs` as `pub(crate) fn session_name(sessions: &[SessionSummary], id: &str) -> String`. It needs only those two arguments.
5. The sidebar half of `render_drop_sidebar` (the "Return to sidebar" highlight for `TileDrag`, kept by C2) becomes a `NavigationPane` drop target that emits `NavigationIntent::ReturnTileToSidebar(TileDrag)`. The window forwards it to `WorkspacePane::drop_console_on_sidebar`.

**Deliverables**
- `NavigationPane`.
- `shared_navigation.rs` gone or reduced to row presentation helpers that take `&SourceRow`.
- `LotusWindow` minus 4 fields and `Selection::selected`.

**Avoidables**
- Do not let `NavigationPane` hold a `WeakEntity<WorkspacePane>`; communicate through intents.

**Regression traps**
- **Selection survives a rescale by stable row id** (`cc05d9f` "Keep global scale on Global and selection across a rescale"). Keep that test.
- **Row actions keep the row's captured target** (Phase doc 3.1 instruction 3). The test that a Stop sheet opened from a row keeps its target when the selection moves must stay green.

## H4. `ShellLayout`, `StatusModel`, `HostView`, `OpenContent` and command inputs

**Grounding**
- GSG §Prefer named fields over tuples…: `shared_plan_key: Cell<Option<(u64, u32)>>`, `lotus_window.rs:263`.
- GSG §Avoid `Rc` and `Arc`: `Cell` inside a GPUI entity used to mutate during `&self` render.
- Phase doc 2.3 instruction 3: one measured plan for handlers and drawing.
- `shared_shell.rs:33` holds `impl LotusWindow` (348 lines, 14 functions).
- `shared_status.rs` renders the status bar from window fields.
- `shared_commands/descriptors.rs:95-…` computes descriptors from `view: &LotusWindow`, reading `zoom`, `controller`, `control`, `preferences` and `sessions` (`descriptors.rs` accesses; see H0).

**Depends on:** H3.

**Instructions**
1. **`ShellLayout`** is a plain struct in `lotus_window/shell_layout.rs` holding:
   - `measured: Option<MeasuredPlan>`, where `MeasuredPlan { key: PlanKey, plan: ShellPlan }` and `PlanKey { scale_revision: u64, viewport_width: u32 }` replace the `Cell<Option<(u64, u32)>>` and the `Cell<Option<ShellPlan>>`;
   - `overlay_width`, `overlay_drag`, `recent` and `drag`;
   - `inspect_tile`.

   Its methods:
   - `plan(&mut self, inputs: &ShellInputs) -> Plan` measures or reuses, invalidating on a key change;
   - `begin_drag`, `drag_to` and `end_drag` return a `ShellChange` (a width to persist, or nothing);
   - `toggle_tile_inspector`, `reveal_inspector`.

   **Render no longer needs `Cell`.** Measure in the root's `render(&mut self, …)`, which has `&mut`, before building children.
2. **`StatusModel`** is a plain struct in `lotus_window/status_model.rs` holding the H0 status fields:
   - `apply(&mut self, update: &Update)`;
   - `report_error(&mut self, String)`;
   - `dismiss_error`;
   - `render(&self, host: &HostView, cx) -> AnyElement`, moved from `shared_status.rs` and the status parts of `shared_shell.rs:382-…` (`status_value`).
3. **`HostView`** in `lotus_window/host_view.rs` is an immutable snapshot built from `Update` once per `poll`: `sessions`, `cards`, `assets`, `max_sessions`, `control` and `controllers`. Children receive `Arc<HostView>`. Record in `exceptions.toml` under GSG §Avoid `Rc` and `Arc` that one `Arc` per update is shared read-only by three entities.
4. **`OpenContent`** in `lotus_window/open_content.rs` holds the Open Content provider and panel state (`modal.rs:59-95` after D5) and `open_file` (`lotus_window.rs:2061-…`). `modal.rs` is deleted.
5. **`CommandInputs`.**
   - Change `GlobalCommand::descriptor` and `SessionCommand::descriptor` (`descriptors.rs`) to take `&CommandInputs`, a struct built by the root from `HostView`, `ShellLayout`, `WorkspacePane::focused` and the preferences values, instead of `&LotusWindow`.
   - Move `invoke_global` and `invoke_session` (`dispatch.rs:25-…`, 467 lines in 2 functions) out of `impl LotusWindow`: they become `fn route_global(command) -> RootAction` and `fn route_session(command, target) -> RootAction`, pure mappings to an enum the root applies (`RootAction::Inspector(..)`, `RootAction::Workspace(..)`, `RootAction::Shell(..)`, …).
   - Test the mapping exhaustively: every `GlobalCommand` and `SessionCommand` variant has a test asserting its `RootAction`.

**Deliverables**
- The four owners and the pure command routing.
- `LotusWindow` at ≤ 16 fields: `focus`, `window_handle`, `controller`, `host`, `preferences`, `commands`, `navigation`, `workspace`, `inspector`, `shell`, `status`, `open_content`, `_subscriptions` (one `Vec<Subscription>` replacing `_scale_observation` and the per-child subscriptions).

**Avoidables**
- Do not keep `Cell` for render-time mutation. If something must change during render, do it in `render(&mut self)` before building the tree.

**Regression traps**
- **Divider drags persist baseline widths** (Phase doc 2.3 instruction 3, `9618fe3`). `ShellLayout::end_drag` must return the baseline value computed with `baseline_length`. Keep `divider_saves_coalesce_and_write_the_latest_preference` (`shared_shell.rs:708`).

## H5. The composition root and the update reducer

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Don't use iterator combinator chains when direct iteration is clearer (`#dont-use-iterator-combinator-chains-when-direct-iteration-is-clearer`), for the reducer's readability.
- `poll` is 353 lines (`lotus_window.rs:1591`) and `build` is 206 lines (`:394`).

**Depends on:** H4.

**Instructions**
1. Move `LotusWindow` into `crates/desktop/src/lotus_window/lotus_window.rs`. `lotus_window.rs` keeps only `mod` lines and `pub use lotus_window::LotusWindow;`. `main.rs`'s import stays valid.
2. **Rewrite `poll` as `apply_update(&mut self, update: &Update, window, cx)`.** At most 60 lines, it:
   1. builds `Arc<HostView>`;
   2. calls `self.status.apply(update)`;
   3. updates `workspace`, `inspector` and `navigation` entities with their inputs;
   4. handles activation (E3);
   5. triggers preference saves.

   Each child's `apply` is at most 80 lines and tested on its own.
3. **Split `build`** into `create_children(window, cx)`, `subscribe_children(cx)` and `install_window_hooks(window, cx)`, each ≤ 80 lines.
4. Every child intent handler is a single `match` that calls one root method per variant. Each root method is ≤ 30 lines.
5. Write `lotus_window/lotus_window.rs`'s module doc with the child map and one sentence per child.

**Deliverables**
- The root at ≤ 30 methods and ≤ 16 fields.
- `apply_update` ≤ 60 lines.
- No `impl LotusWindow` elsewhere.
- S01, S02, S04 and S17 clean for `LotusWindow`.

**Avoidables**
- Do not put "glue" logic in the root that belongs to a child. If the root decides anything about a child's state, move that decision into the child.

**Regression traps**
- **An on-focus subscription moved into a temporary silently stops working** (Phase doc 5.1 regression traps). Keep every `Subscription` in `_subscriptions`. Add a test that the window still releases guest input on blur after the move.

## H6. Replace the controller's `Loops` context with one struct per loop

**Grounding**
- GSG §Avoid `Rc` and `Arc` ("Prefer unique ownership").
- GSG §Don't start new threads through the Rust standard library, Chrome-only and informational here; Lotus keeps its supervisor thread.
- Phase doc 5.3 instruction 1: "Pass the appropriate shared handle or narrow sender to each loop" (`05-decomposition-and-release.md:57`).
- `Loops` (`desktop_controller.rs:450-484`) has 25 fields and is `impl`ed in six files: `desktop_controller.rs:486`, `audio.rs:9`, `commands.rs:24`, `debug.rs:29`, `polling.rs:26`, `preview.rs:10`.
- What each loop actually uses (measured at `46f7244`):
  - `audio_focus_loop` (`audio.rs:14`): `host`, `selected`;
  - `preview_loop` (`preview.rs:51`): `host`, `preview_visible`, `published`, plus `visible`, `preview_sequence` and `metrics` through `visible_state`/`preview_is_current`;
  - `inspector_loop` (`polling.rs:59`): `active_debug`, `generation`, `host`, `inspected`, `inspection_selection` (F4: now a `watch::Receiver`), `inspector`;
  - `drain_commands`/`execute` (`commands.rs:67`, `:174`): `pending`, `published`, `result_generation`, `host`, `gdb`, `selected`, `reveal`, `active_debug`, `debug_sequence`, `in_flight`;
  - `run` (`desktop_controller.rs:495`, 203 lines): the status tick, using `published`, `ui`, `presence`, `controllers`, `metrics`, `pending`, `in_flight`.

**Depends on:** F4, G2, E2.

**Instructions**
1. Create `crates/desktop/src/desktop_controller/` leaves, one per loop:
   - `audio_focus_follower.rs` (`AudioFocusFollower { host, selected: watch::Receiver<String> }`);
   - `preview_scheduler.rs` (`PreviewScheduler { … }`);
   - `inspector_poller.rs` (`InspectorPoller { … }`);
   - `command_executor.rs` (`CommandExecutor { … }`);
   - `status_ticker.rs` (`StatusTicker { … }`).

   Each holds exactly the fields listed above, as owned values or the narrowest shared handle: a `watch::Receiver`/`Sender` end instead of `Arc<watch::Sender>`, an `Arc<AtomicU64>` only when two loops truly share a counter. Record each shared handle and its sharers in `ownership.md`.
2. Each struct has one `async fn run(self, shutdown: Shutdown)`, where `Shutdown` is the controller's shutdown signal (E2). `run` is at most 60 lines. Its body is a `loop { select! { … } }` that calls small methods.
3. **Write the lock order once**, in `desktop_controller/desktop_controller.rs`'s module doc: which `Mutex` may be taken while holding which. Add a debug-build lock-order assertion helper if two or more mutexes are ever held together; otherwise state that no two are.
4. **One commit per loop:** create the struct, move the loop body and its helper methods, construct it in `DesktopController::start_owned` (`desktop_controller/lifecycle.rs:39-141`), spawn it, and delete the methods from `impl Loops`. **The last commit deletes `Loops`.**
5. Move `DesktopController` into `desktop_controller/desktop_controller.rs` (inception layout). `desktop_controller.rs` keeps only `mod` and `pub use`. `Update`, `Command` and the other public types each go into a leaf named after them.

**Deliverables**
- Five loop structs.
- `Loops` deleted.
- The lock order written down.
- `responsive_controller` tests green, including the stalled-worker tests.

**Avoidables**
- Do not create a `LoopContext` that re-bundles the fields.
- Do not remove `Arc` around truly shared cross-thread services (Phase doc 5.3 avoidable).

**Regression traps**
- **Admission limits and backpressure** (`in_flight`, `pending`; Phase doc 5.3 instruction 1) must keep the same bounds. `tests/test_control_backpressure.py` runs in J2. Until then, the Rust responsiveness tests are the guard.

## H7. Decompose `Supervisor` into owners behind a thin facade

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Name source files and leaf modules after the primary user-defined item.
- GSG §Apply API design rules in context ("library code … binding").
- Phase doc 5.3 instruction 2 ("Leave Supervisor in charge of session registry and worker lifetimes. Move the remaining large coherent settings or debugger dispatch blocks behind their own private modules").
- Today:
  - `supervisor.rs` defines 19 types (`:29` `RegressionFixture`, `:56` `DebugCancellation`, `:123` `DebugPrecondition`, `:136` `DebugScope`, `:175` `HostConfig`, `:323` `SessionKind`, `:333` `SettingsTarget`, `:344` `SettingStatus`, `:351` `SettingChange`, `:360` `SessionInfo`, `:382` `SessionSummary`, `:389` `SessionHandle`, `:424` `SessionSettings`, `:482` `Registry`, `:493` `Supervisor`, `:2238` `Reservation`, `:2322` `AssetSnapshot`, `:2330` `AssetIndex`) in 2,540 production lines;
  - `Supervisor` has 23 fields (`:493-537`) and is `impl`ed in `supervisor.rs:539`, `settings_dispatch.rs:25`, `debug_dispatch.rs:40`, `recording.rs:165` and `experiments.rs:5`;
  - `debug_inner` (`debug_dispatch.rs:254`) is 604 lines: a chain of `if let DebugCommand::X = command { … return … }` interceptors followed by two large `match`es.

**Depends on:** H6 (desktop callers settle first), E2 (`release_root`).

**Instructions**
1. **Move each type into a leaf named after it**, one move-only commit per type or tight group:
   - `supervisor/host_config.rs`, `supervisor/session_kind.rs`, `supervisor/session_info.rs`, `supervisor/session_summary.rs`, `supervisor/session_handle.rs` (with its `impl`s, including those now in `supervision.rs`);
   - `supervisor/registry.rs` (`Registry` and `Reservation`);
   - `supervisor/asset_index.rs` (`AssetIndex` and `AssetSnapshot`);
   - `supervisor/debug_scope.rs` (`DebugScope`, `DebugPrecondition`, `DebugCancellation`, `DebugPhase`);
   - `supervisor/settings_change.rs` (`SettingsTarget`, `SettingStatus`, `SettingChange`);
   - `supervisor/regression_fixture.rs`;
   - `supervisor/supervisor.rs` (`Supervisor`).

   `supervisor.rs` keeps `mod`s and `pub use`s only. External paths do not change.
2. **Extract owners from `Supervisor`'s fields.** For each owner: inventory the methods, create the type, move the fields and methods, make `Supervisor` hold one field of it, and expose it through an accessor (`pub fn workspace_authority(&self) -> &WorkspaceAuthority`). Update every caller in desktop, MCP, CLI and GDB in the same commit. One owner per commit:

   | Owner (file) | Fields (`supervisor.rs:493-537`) | Methods today |
   |---|---|---|
   | `SessionRegistry` (`registry.rs`) | `registry` | `handle`, `sessions`, `summary`, reservation logic |
   | `WorkspaceAuthority` (`workspace_authority.rs`) | `workspace`, `workspace_resolved`, `workspace_available` | `workspace` (`:1838`), `enable_workspace`, the apply/resolved methods. Document the registry → workspace lock order here (Phase doc 3.3.2). |
   | `SettingsService` (`settings_service.rs`) | `settings`, `settings_edits`, `settings_revision` | everything in `settings_dispatch.rs` (629 lines). Methods that need sessions take `&SessionRegistry`. |
   | `PresentationFocus` (`presentation_focus.rs`) | `focus_request`, `audio_focus`, `focused` | focus request/take, audio focus |
   | `RootOwnership` (`root_ownership.rs`) | `ownership`, `ownership_path` | `ownership_path`, `release_root` (E2), `owns_root` (E4) |
   | `AssetService` (`asset_service.rs`) | `catalog`, `asset_index` | `approve_*`, `revoke_asset`, `local_approvals`, `unavailable_asset_directories`, `content_directory`, `refresh_assets`, `resolve_asset` (`:910-966`, `:2170-2215`) |
   | `ProfileComparison` (`profile_comparison.rs`) | — | `experiments.rs`'s `browse_storage`, `matrix`, `publish_json` (`experiments.rs:6-190`). Also remove its `use super::*;` (`:2`). |
   | `RecordingService` (`recording_service.rs`) | — | `recording.rs:165-…` |

3. **Debug dispatch.** Create `crates/session/src/debug_router.rs` (non-leaf) with these leaves:
   - `debug_route.rs`: `pub(crate) enum DebugRoute { HostPresentation, Build, Lifecycle, Content, Lease, Fork, Symbols, Source, MemoryPrecondition, Execution }` and `fn classify(command: &DebugCommand) -> DebugRoute`, an **exhaustive `match` with no wildcard arm**, so a new `DebugCommand` variant fails to compile until routed.
   - One handler module per route: `host_presentation.rs` (AudioFocus, CaptureScaled, Matrix), `build_operations.rs` (Build, BuildStatus, BuildCancel, CompareBuilds, RelaunchBuild), `content_operations.rs` (StorageBrowse, InstallCia, ContentTransform, AssetMount), `lease_operations.rs`, `fork_operation.rs`, `symbol_operations.rs` (Disassemble, LoadSymbols, Symbolize, ResolveSymbol), `source_operations.rs` (Source*), `execution.rs` (the mutating commands, the epoch check, `rebind_source_breakpoints`).

   Each handler takes the narrow things it uses (`&SessionHandle`, `&mut NativeSession`, `&Builds`, `&ArtifactStore`, `&DebugScope`), never `&Supervisor`.

   `Supervisor::debug_inner` becomes at most 60 lines: resolve the handle, `classify`, apply the shared preconditions in the **same order as today** (scoped target check `:266-…`, closed/inactive check `:342-346`, pause `:348-360`, required feature `:361`, scan generation `:364`), then call the route's handler.

   Write the precondition order as a numbered list in `debug_route.rs`'s module doc, and test it: a closed session with a mutating command returns the closed error before the feature check.
4. Re-check every `lock()` site in the moved code against the lock order. Wherever a lock is held across `.await`, narrow it before the await (Phase doc 5.3 instruction 2, "narrow the critical section before blocking IPC").

**Deliverables**
- `Supervisor` in one file, at ≤ 16 fields and ≤ 40 methods (the exception entry).
- Eight owners.
- `debug_router/` with an exhaustive `classify`.
- `debug_inner` ≤ 60 lines.
- `cargo test -p lotus-session` and the MCP tests green.
- The MCP `tools/list` digest unchanged (`7bbdb12c…`, `evidence/wire/mcp-parity.json`).

**Avoidables**
- No redesign of the worker exchange or the card lifecycle (Phase doc 5.3 avoidable).
- Do not change error text or `isError` behaviour seen by MCP clients.

**Regression traps**
- **The precondition order in `debug_inner` is behaviour.** A reordering changes which error a client sees. The order test in step 3 is mandatory.
- **`SessionHandle`'s `native: tokio::sync::Mutex<NativeSession>` serializes native commands** (Phase doc 5.4 instruction 2). Moving handlers must not acquire it twice, or acquire it before a std `Mutex` that another path takes in the opposite order.

## H8. Make `SettingsWindow` independent of the main window

**Grounding**
- GSG §Don't use glob imports: `settings_window/bindings.rs:8` and `settings_window/controllers.rs:6` hold `use super::*;`.
- GSG §Prefer named fields….
- Phase doc 2.1 instruction 1: "UI entities request field-level mutations from it", meaning the preference service.
- Phase doc 5.2 instruction 1.
- Settings holds `lotus: WeakEntity<LotusWindow>` (`settings_window.rs:209`) and uses it to:
  - persist bounds (`:189`);
  - read the MCP line (`editors.rs:99`);
  - change the theme and appearance (`appearance.rs:13-19`);
  - read controllers (`controllers.rs:21`);
  - close (`:170`, `shared.rs:258`).
- `form_row` is 274 lines (`settings_window/editors.rs:162`).
- `SettingsWindow` has 20 fields (`settings_window.rs:208-240`).

**Depends on:** H5, D6.

**Instructions**
1. Replace `lotus: WeakEntity<LotusWindow>` with:
   - `preferences: Entity<DesktopPreferences>`, the global service (`desktop_preferences::get`). Bounds, theme and appearance edits go through `DesktopPreferences::mutate`.
   - `mcp_status: McpStatusText`, a value passed when Settings opens (`lotus_window.rs:2287-2292` `open_settings`). It is updated by an explicit `SettingsWindow::set_mcp_status` call from the root when it changes.
   - The input routing handle for controllers, passed at open.
   - A `SettingsEvent::Closed` emitted on close; the root subscribes if it needs to.
2. Replace `use super::*;` in `bindings.rs` and `controllers.rs` with explicit imports.
3. **Split `form_row`** by descriptor kind: `bool_row`, `enum_row`, `number_row`, `text_row`, `path_row` and `binding_row`. Each takes the descriptor, the current value and the draft, and returns the row. Keep the editor identity (focus) stable across re-renders (Phase doc 5.2 regression trap).
4. Move `SettingsWindow` to `settings_window/settings_window.rs` (inception layout). The panes (`controllers::Panel`, `bindings::Editor`, `shared::PreferencesState`) are each the only mutator of their state. Bring `SettingsWindow` to ≤ 16 fields by grouping report state (`report`, `report_error`, `generation`) into a `ReportState` owner with the stale-report guard (`a_late_report_for_the_previous_target_is_dropped`).
5. S17 must show `SettingsWindow` named only in its own file and `main_window`'s open call.

**Deliverables**
- Settings decoupled from `LotusWindow`.
- No globs.
- `form_row` split.
- ≤ 16 fields.

**Avoidables**
- Do not move registry (emulation) settings into `desktop.json` (Phase doc 5.2 avoidable).
- No generic form engine.

**Regression traps**
- **Card scope must never edit global Appearance** (`cc05d9f`, Phase doc 5.2 instruction 3). Keep the test.

## H9. `lotus-debugger::variables`: real leaves with private internals

**Grounding**
- GSG §Don't use glob imports: `variables/mod.rs:89-92` holds `pub(crate) use dwarf::*;` and three more.
- GSG §Type names should be imported and used unqualified (`#type-names-should-be-imported-and-used-unqualified`): leaves import `BTreeMap`, `HashSet`, `Debug` and `Value` through `super::` (`variables/location.rs:6-27`).
- GSG §Prefer pattern matching over check-then-unwrap (`#prefer-pattern-matching-over-check-then-unwrap`): `dwarf.rs:307`, `materialize.rs:166`, `:187`, `variables/mod.rs:208`.
- `pub(crate)` went from 2 to 116 items (`dwarf.rs` 55, `location.rs` 43, `materialize.rs` 10, `expression.rs` 3, `mod.rs` 5).
- `variables/mod.rs:94-…` holds `impl Symbols { pub async fn inspect … }` for a type defined in `debugger/src/symbols.rs` (S01).
- `node` is 319 lines (`variables/location.rs:715`).
- Phase doc 5.4 instruction 1 ("Expose only the internal fields actually needed across the new leaves").

**Depends on:** A4. Can run in parallel with H1–H8.

**Instructions**
1. **Imports.** Every leaf imports what it uses from its real source (`std::collections::BTreeMap`, `serde_json::Value`, `gimli::…`, or a sibling leaf by path). Delete the four glob re-exports. `variables.rs` (renamed in A3) keeps only `mod` lines and the public API's `pub use`.
2. **Fix `impl Symbols`.** Move `inspect` into a new leaf `variables/variable_inspector.rs` as `pub struct VariableInspector<'a> { symbols: &'a Symbols }` with `pub async fn inspect(&self, …)`. Update callers (`git grep -n '\.inspect('` in `lotus-session`) in the same commit.
3. **Shrink visibility.**
   - For each `pub(crate)` item, find its users. If it is used only inside its own leaf, make it private. If it is used by exactly one other leaf, consider moving it there.
   - Struct fields become private; add a constructor or accessors only where another leaf needs them.
   - Bring the count to ≤ 20 and record each remaining `pub(crate)` with its user in the module doc.
4. **Split `node`** by DWARF tag: base types, pointers and references, structure/class/union members, arrays, enumerations, typedef/const/volatile chains, and subroutine types. Each piece is a function. The dispatch is one `match` on the tag. Keep the depth, node, byte and string budgets exactly (`MAX_*` constants, `location.rs:22-27`).
5. **Replace each `unwrap`** with pattern matching. Where an invariant guarantees presence, use `expect` with the invariant in the message, for example `frames.last_mut().expect("a frame is pushed before its first scope")`.
6. **Tests.** `cargo test -p lotus-debugger` stays at 6 passed (verified compiled at `46f7244` on rustc 1.97 in an isolated workspace). Add tests for each `node` branch using small synthetic DWARF, built with `gimli::write` if feasible; otherwise run the J1 fixture.

**Deliverables**
- Explicit imports.
- No globs.
- `VariableInspector`.
- ≤ 20 `pub(crate)`.
- `node` split.
- No production `unwrap`.

**Avoidables**
- No change to DWARF semantics, budgets or the expression grammar (Phase doc 5.4 avoidables).

**Regression traps**
- **Budgets are checked at specific points.** Moving a budget check after a recursion changes the error for cyclic types. `corrupt_type_chains_are_bounded` must pass unchanged. Add the depth-8 and depth-9 `record.ring` cases from `decomposition.md:103` with the J1 fixture.

## H10. Non-leaf conformance for the remaining module trees

**Grounding**
- GSG §Don't implement APIs in non-leaf modules.
- GSG §Name source files and leaf modules after the primary user-defined item.
- Non-leaf files with production code:
  - `session/src/native_session.rs` (754 production lines; leaves `frame.rs`, `preview.rs`, `profile.rs`);
  - `mcp/src/server.rs` (659; leaves `workspace.rs`, `investigations.rs`, `resources.rs`);
  - `desktop/src/inspection.rs` (after the A3 rename; 55 production lines with `InspectionSnapshot` and `snapshot_current`);
  - `desktop/src/lotus_window/shared_commands.rs` (after the A3 rename);
  - `desktop/src/settings_window/shared.rs` and other module roots that S02 reports.

**Depends on:** H1–H9.

**Instructions**
1. Run `cargo xtask structure --report --rule S02`. For each file:
   - move each type into a leaf named after it, using the inception layout when the leaf's type has the parent's name (`native_session/native_session.rs`, `server/lotus_server.rs`);
   - keep the parent file at `mod` and `use` lines only.
2. **MCP router.** rmcp's `#[tool_router]` requires the tool functions in one `impl` block. Keep that block whole in `server/lotus_server.rs`, with each tool body delegating to the leaf modules (`server/workspace.rs` etc.). This is the Phase doc 5.3 instruction 3 shape. Re-run the `tools/list` digest test (`mcp::server::tests::the_registered_tool_surface_is_stable`) and the per-connection investigation test.
3. Rename `shared_commands/scope.rs` after what it holds once H1 has moved the inspector helpers out (P13). The remainder is `SessionCommand::id` and target resolution, so name it `session_command_id.rs`, or merge it into `descriptors.rs`.

**Deliverables**
- S02 baseline empty.

**Avoidables**
- Do not split the rmcp router impl. It changes tool registration.

**Regression traps**
- `rmcp` macros generate code that references the router type by path. Build the MCP crate's tests and the desktop's embedded server after each move.

## H11. Bring every remaining function under the length limit

**Grounding**
- GSG §Don't use iterator combinator chains when direct iteration is clearer.
- GSG §Use context strings to clarify assertions.
- GSG §Goals ("readability and maintainability over writeability").
- Long functions not already handled by H1–H10, with their lengths at `46f7244`:
  - `inspection/decode.rs:279` `from_value` (289);
  - `session/src/source_debug.rs:585` `walk` (231);
  - `settings_window/bindings.rs:289` `render_binding_preview` (176);
  - `lotus_window/console.rs:293` `tile` (174);
  - `session/src/mock_native.rs:128` `handle` (188);
  - `settings/src/lotus.rs:272` `descriptors` (458; a table of setting descriptors);
  - `protocol/src/debug.rs:608` `validate` (343; a `match` over `DebugCommand`);
  - `runner/src/recording.rs:134` `export` (292);
  - `gdb/src/lib.rs:383` `handle` (291; an RSP packet dispatcher);
  - every other S03 entry. There are 123 production functions over 80 lines at `46f7244`.

**Depends on:** H1–H10.

**Instructions**
1. For each function, classify its shape and apply the matching split. **Never split by line count**: "first half" and "second half" functions are rejected in review.

   | Shape | How to split |
   |---|---|
   | **Renderer** (builds an element tree) | Build small view-model structs with a pure function, render each section with a function that takes only the view-model it draws, attach listeners that only emit intents. Test the pure function. |
   | **Dispatcher** (`match` over a command or message) | A `classify` function returning a route enum, plus one handler per route (see H7 step 3). |
   | **Parser or decoder** (`from_value`, `node`) | One function per variant or tag; the dispatcher calls them; shared validation is a separate function. |
   | **Loop with phases** (`walk`, controller loops) | One function per phase; the loop body only sequences them. |
   | **Test double** (`mock_native::handle`) | One function per protocol message type. |
   | **Declarative table** (`settings/src/lotus.rs` `descriptors`) | One function per settings category returning that category's descriptors; `descriptors()` concatenates them. Keep the order and the IDs byte-identical, and test that `descriptors()` returns the same list as before (snapshot the IDs). |
   | **Validator over a wire enum** (`protocol/src/debug.rs` `validate`) | One `validate_<family>` per command family. The top-level `match` stays exhaustive with no wildcard. **Do not change the wire format or any error string** (the C++ worker and MCP clients depend on both). |

2. Each new function has a doc comment stating what it returns and any panic case (GSG §When and how to write documentation).
3. Remove each entry from the ratchet as you finish it.

**Deliverables**
- S03 production baseline empty, or only entries in `exceptions.toml` with a GSG-cited reason. The only acceptable reason is an exhaustive `match` whose arms are one call each.

**Avoidables**
- No helpers whose name ends in `_part1`, `_rest` or `_inner` without meaning.
- No new `pub(crate)` to make a split work.

**Regression traps**
- **Splitting a function can change evaluation order** (for example, a `?` that used to return before a side effect). For every split, keep the order of side effects, and run that crate's tests after each commit.

---

# Phase I — Style-guide sweeps that bring the ratchet to zero

After phase H, the ratchet still lists violations that no structural task removed. Each task here clears one rule's entries across the whole workspace. Phases C–H have already rewritten most files, so these sweeps touch the final code, not code that is about to move.

## I1. Never reach inside a poisoned mutex

**Grounding**
- GSG §Handling poison (`#handling-poison`): "Never reach inside a poisoned mutex to get at its insides, no matter how tempting the use case may seem."
- The release profile already aborts on panic (`Cargo.toml:74-78`, `panic = "abort"`), so poisoning can only be observed in unwinding builds (tests and dev). Recovering from it there only hides bugs.
- Sites at `46f7244`:
  - helpers that recover for every caller: `desktop_controller.rs:825-827`, `input_routing.rs:160`, `supervisor.rs:2502`, `asset_catalog.rs:209` (added in phase 4, `8ae8257`);
  - single sites:
    - `ui_metrics.rs:155-159`;
    - `debugger/src/symbols.rs:319`;
    - `gdb/src/manager.rs:125`, `:198`, `:221`;
    - `input/src/lib.rs:249`;
    - `mcp/src/server.rs:301`;
    - `session/src/build.rs:76`, `debug_image.rs:209`;
    - `native_session.rs:211`, `:391`, `:696`, `:709`;
    - `settings_store.rs:563`;
    - `process_group.rs:33`, `:44`;
    - `source_debug.rs:31`;
    - `policy.rs:320`.

**Depends on:** H (the helpers move with their owners).

**Instructions**
1. Replace every helper and site with `mutex.lock().expect("<owner>.<field> mutex poisoned: a thread panicked while holding it")`. Name the actual owner and field in each message (GSG §Prefer `expect` over `unwrap`).
2. Delete the generic `lock` helpers. If a crate keeps a helper for brevity, it must `expect` with a message that includes a caller-supplied name, for example `fn lock<'a, T>(m: &'a Mutex<T>, what: &'static str) -> MutexGuard<'a, T>`.
3. Add one test in `lotus-session` that poisons a mutex on a spawned thread and asserts the next `lock` panics with the owner's name. It runs under the test profile, which unwinds.
4. S12 is empty.

**Deliverables**
- 22 sites changed.
- S12 empty.
- The test.

**Avoidables**
- Do not switch to `parking_lot` in this plan. It is a dependency decision, and it removes poisoning altogether.
- Do not add `catch_unwind` (GSG §Don't call `panic::catch_unwind`).

**Regression traps**
- **A test that deliberately panics while a shared lock is held would now cascade.** Search for `#[should_panic]` and `std::panic::` in tests touching these types, and give each its own fixture.

## I2. Imports: no globs, one module per `use`, unqualified types, no single-letter aliases

**Grounding**
- GSG §Don't use glob imports.
- GSG §A use statement should import items from one module.
- GSG §Type names should be imported and used unqualified.
- GSG §Qualify calls to top-level functions with a module name (`#qualify-calls-to-top-level-functions-with-a-module-name`).
- GSG §Avoid abbreviations (`#avoid-abbreviations`).
- Sites:
  - globs left after H: `mcp/src/evidence.rs:2` (`use base64::prelude::*;`);
  - braces with paths (S07):
    - `record_test_window.rs:6`, `:11`;
    - `investigation_window.rs:11`;
    - `debugger_palette.rs:4`;
    - `regression_window.rs:8`;
    - `debugger_coverage.rs:5`;
    - `lotus_window/event_timeline.rs:7`;
    - `lotus_window/gpu_capture.rs:5`;
    - `session/src/assets.rs:3`, `disassembly.rs:2`;
    - `mcp/src/evidence.rs:3`;
    - `debugger/src/symbols.rs:10`;
    - the `cli` and `runner` sites S07 reports;
  - `use lotus_protocol::debug::DebugCommand as D;` in 15 places (for example `inspection/decode.rs:3`, `shared_commands/dispatch.rs:6`, `session/src/variables.rs:10`, `native_session.rs:96`, `:244`, `gdb/src/lib.rs`);
  - long qualified type paths used repeatedly, for example `std::collections::BTreeMap` in `LotusWindow` fields (`lotus_window.rs:273`, `:329-333`) and `silvestris::tiling::model::…` throughout `lotus_window.rs`.

**Depends on:** H.

**Instructions**
1. Replace `base64::prelude::*` with `use base64::Engine as _;` and `use base64::engine::general_purpose::STANDARD;`. GSG §Don't use glob imports leaves preludes to the reviewer; choose explicit.
2. Split every S07 site into one `use` per module.
3. **Rename `D` to `DebugCommand` everywhere.** GSG permits renaming imports only to resolve ambiguity (`use std::io::Error as IoError`), and a one-letter name is an abbreviation (GSG §Avoid abbreviations). Where a file also uses another `DebugCommand`, use `ProtocolDebugCommand`.
4. Add the xtask report `--report qualified-types` (non-failing). It lists type paths with three or more segments that are used two or more times in one file. Import each at the top of the file, or locally in the function. Leave a qualified path only under a GSG exception (ambiguity such as `io::Error`, generated code, macros), and add a comment naming it.
5. Add the xtask report `--report imported-functions`. It lists `use a::b::function_name` imports of free functions. Change them to import the module and call `module::function_name(...)`, except functions from small single-purpose modules (GSG §Qualify calls…, exceptions). Record the exceptions you keep in `docs/cleanup/imports.md`.

**Deliverables**
- S06, S07 and S08 empty.
- Both reports at zero, or listed exceptions.
- No `as D`.

**Avoidables**
- Do not reorder imports by hand; `cargo fmt` does it.

**Regression traps**
- Renaming `D` in match arms, for example `D::Step { .. }`, is mechanical, but `D` is also a common generic parameter name. Rename only the import alias and its uses, by compiling after each file.

## I3. No silent failures (`let _ =`)

**Grounding**
- GSG §Reporting errors.
- Phase doc 2.1 avoidable: "silent failure using let-underscore" (`02-appearance-scaling-and-preferences.md:18`).
- There are 126 production `let _ =` sites. The ones added by the migration include:
  - `main.rs:308`, `:330`, `:334` (state writes, fixed in E2);
  - `desktop_controller.rs:683` (E2);
  - `local_socket.rs:77`, `:117`, `:197-198`;
  - `workspace_bridge.rs:135` (F2);
  - `debug_dispatch.rs` (`let _ = self.stop(&sibling.id, …)`);
  - `host_resolve.rs` (`let _ = package;`);
  - `shared_host.rs:131`, `:198`, `:218`.

**Depends on:** H.

**Instructions**
1. List every remaining site in `docs/cleanup/let-underscore.md` with its category and its replacement:

   | Category | Replacement |
   |---|---|
   | Result of an I/O or a fallible operation whose failure matters | Handle it: propagate with `?`, or `if let Err(error) = … { tracing::warn!(%error, path = %…, "what failed") }` |
   | Cleanup whose failure is harmless except `NotFound` (temp files, stale socket) | `match fs::remove_file(p) { Ok(()) => {}, Err(e) if e.kind() == ErrorKind::NotFound => {}, Err(e) => tracing::debug!(…) }`, in one helper per crate: `fn remove_if_present(path) -> io::Result<()>` |
   | `WeakEntity::update` / `WindowHandle::update` where the only error is "the entity is gone" | `.ok();`, allowed only on these two calls. xtask S11 accepts `<expr>.update(...).ok();` and `<expr>.read_with(...).ok();` statements and nothing else. |
   | Channel sends where a dropped receiver means shutdown | `if tx.send(x).is_err() { tracing::debug!("receiver gone; shutting down") }` |
   | `thread.join()` | `if let Err(panic) = thread.join() { tracing::error!("<thread name> panicked: {panic:?}") }` |
   | Unused parameter (`let _ = key;`, `let _ = package;`, `let _ = pid;`) | Remove the parameter, or for a `cfg` branch name it `_pid` in that branch's signature |

2. Change the sites file by file, one commit per crate.
3. S11 is empty.

**Deliverables**
- The table.
- S11 empty.
- clippy's `let_underscore_*` baseline empty.

**Avoidables**
- Do not replace `let _ =` with `drop(...)` to dodge the rule.
- Do not replace it with `.ok();` outside the GPUI weak-handle case.

**Regression traps**
- **Logging in a hot path** (the preview loop, input publication) can flood logs. Use `tracing::debug!` or a rate-limited counter there (`AGENTS.md:62`: "bounded buffers, severity filters and loss counters").

## I4. No `unwrap` in production; check-then-unwrap becomes pattern matching

**Grounding**
- GSG §Prefer pattern matching over check-then-unwrap.
- GSG §Prefer `expect` over `unwrap`.
- Production `unwrap`s:
  - `pica_texture.rs:153`, `:159` (`try_into().unwrap()` on 8-byte slices);
  - `shared_navigation.rs:127-129` (`element.take().unwrap()` and `element.unwrap()` in a row decorator);
  - `mcp/src/evidence.rs:249`;
  - the debugger sites (H9);
  - the controller-mutex sites (F4).

**Depends on:** H.

**Instructions**
1. For the `pica_texture.rs` sites, use `slice.first_chunk::<8>()` (stable since 1.77), or index with a fixed-size array pattern, and `expect("<why the slice is 8 bytes>")`.
2. For `shared_navigation.rs:121-131`, restructure so the element is moved exactly once. Upgrade the owner first, then call `decorate_source_row` with the element on success, or return the element unchanged on failure. No `Option` dance.
3. `evidence.rs:249`: as in step 1.
4. Review every production `.expect(` for a message that states the invariant, not just "failed". Fix the messages that do not.
5. clippy's `unwrap_used` baseline is empty for production code.

**Deliverables**
- No production `unwrap`.
- Reviewed `expect` messages.

**Avoidables**
- Do not replace `unwrap` with `unwrap_or_default` where the default hides a bug.

**Regression traps**
- The row decorator runs during source-list rendering. A logic slip that drops the element blanks the sidebar row. Keep the row-render tests green.

## I5. Justify or remove every `Rc`, `Arc`, `RefCell` and `Cell`

**Grounding**
- GSG §Avoid `Rc` and `Arc`.
- GSG §Prefer borrows over deep copies.
- Shared state to review:
  - `ConsoleView.touch: Arc<Mutex<Option<TouchTransform>>>` (`console.rs:229`, `:254`) in a single-threaded GPUI entity;
  - `Rc<RefCell<ConsoleViews>>` (`lotus_window.rs:283`; H2 exception);
  - `Rc<RefCell<PanelState>>` and `Rc<StdFsProvider>` (`lotus_window/modal.rs:39`, `:63-72`; moved to `OpenContent` in H4);
  - `Rc::new(select)` (`kernel_panel.rs:52`; removed in H1);
  - `Cell`s in `LotusWindow` (`:260`, `:263`, `:309`, `:325`; removed in H4/H2);
  - the 207 `Arc` uses, most of them `Arc<Supervisor>` and cross-thread services.

**Depends on:** H.

**Instructions**
1. Create `docs/cleanup/shared-state.md` listing every `Rc`, `Arc`, `RefCell`, `Cell` and `Mutex` field in production code (xtask can list fields by type). For each, record: who shares it, whether the sharers are on different threads, and the GSG reason to keep it (cross-thread service, framework API that requires shared ownership, or a `'static` paint closure). If there is no reason, remove it.
2. Change `ConsoleView.touch` to `Rc<Cell<Option<TouchTransform>>>` if `TouchTransform: Copy`, or `Rc<RefCell<…>>` otherwise. The paint callback that writes it and the click handler that reads it run on the same thread. Add a `shared-state.md` row.
3. Each remaining `Rc`/`RefCell` gets an `exceptions.toml` entry citing GSG §Avoid `Rc` and `Arc`'s exception clause ("unreasonably complex to write…") and the framework API that forces it.

**Deliverables**
- `shared-state.md`.
- The touch-state change.
- The exceptions entries.

**Avoidables**
- Do not remove `Arc` around truly cross-thread services (Phase doc 5.3 avoidable).

**Regression traps**
- `Rc` is `!Send`. If any closure that captures the touch state is spawned onto a background executor, the build fails. That is correct: fix the closure, not the type.

## I6. Named fields instead of tuples; enums instead of boolean parameters

**Grounding**
- GSG §Prefer named fields over tuples and non-newtype tuple structs.
- GSG §Prefer enum over bool in APIs.
- Tuples with three or more elements, or a two-element tuple stored in a field or returned by an API:
  - `desktop_controller.rs:441` (`inspection: Option<(SessionTarget, InspectionSelection, u64)>`);
  - `lotus_window/breakpoints.rs:32` (`location: Option<(u32, u32, BreakpointKind)>`);
  - `lotus_window/gdb_panel.rs:15` (`latest: Option<(SessionTarget, Status, Option<GdbFeedback>)>`);
  - `session/src/telemetry.rs:118` (`window: Option<(Instant, u64, u64)>`);
  - `session/src/build.rs:325` (`VecDeque<(u64, &'static str, String)>`);
  - `session/src/source_debug.rs:101`, `:153`;
  - `main.rs:149`, `:272` (`(PathBuf, RequestPolicy, HostLock)`);
  - `desktop_controller/lifecycle.rs:201` (`(Vec<String>, u64, bool)`);
  - `lotus_window/console.rs:529`;
  - `lotus_window.rs:326` (`registers: Option<(SessionTarget, Arc<Value>)>`).
- Boolean parameters: `InputRouting::assign(device, session, replace: bool)` (`input_routing.rs:312-317`), plus the S19 and clippy `fn_params_excessive_bools` reports.

**Depends on:** H.

**Instructions**
1. Add xtask S19: flag tuple types with three or more elements in struct fields, function return types and type aliases. Flag two-element tuples in `pub`/`pub(crate)` struct fields. Do not flag test code.
2. Give each flagged tuple a named struct, named after what it is: `InspectionRequest { target, selection, generation }`, `BreakpointLocation { line, column, kind }`, `GdbSnapshot { target, status, feedback }`, `RateWindow { started, frames, samples }`, `BuildLogLine { sequence, stream, text }`, `PreparedHost { root, policy, ownership }`, `VisibleSessions { sessions, generation, measured }`, `RegisterSnapshot { target, registers }`.
3. Replace `replace: bool` with `enum AssignMode { KeepExisting, ReplaceExisting }`.
4. Add the xtask report `--report bool-params`, listing `pub`/`pub(crate)` functions with a `bool` parameter. For each, either convert it to an enum or keep it with a comment at the definition saying why the meaning is obvious (GSG allows bools where the purpose is obvious). Record the decisions in `docs/cleanup/bool-params.md`.

**Deliverables**
- S19 empty.
- The structs and enums.
- The bool-parameter decisions.

**Avoidables**
- Do not change serialized forms. Where a tuple is (de)serialized, keep the wire shape with `#[serde(...)]` attributes and add a round-trip test proving the bytes are unchanged.

**Regression traps**
- `Update` (`desktop_controller.rs:314-…`) is cloned on every publish. Adding named structs must not add clones; move the values.

## I7. Documentation, `unsafe`, `#[must_use]` and `#[non_exhaustive]`

**Grounding**
- GSG §When and how to write documentation (`#when-and-how-to-write-documentation`).
- GSG §Unsafe code (`#unsafe-code`).
- GSG §`#[must_use]` on functions (`#must_use-on-functions`) and §`#[must_use]` on types (`#must_use-on-types`).
- GSG §Apply `#[non_exhaustive]` to publicly-exposed enums (`#apply-non_exhaustive-to-publicly-exposed-enums`).
- Unsafe code:
  - every `unsafe` block but one has a `// SAFETY:` comment. The exception is `session/src/native_session.rs:626`, which has an explanation but not the `SAFETY:` marker clippy's `undocumented_unsafe_blocks` requires;
  - the FFI is spread through business modules instead of isolated as GSG asks: `session/src/preview_ring.rs:138-180`, `process_job.rs:30`, `:94`, `process_group.rs:53`, `native_session.rs:618-640`, `desktop/src/shared_host.rs:176-194`, `:513`, `desktop/src/main.rs:367-387`, `desktop/src/local_mcp.rs:154-181`, `:238`;
  - none of them states GSG's technical justification (why not safe code; whether performance is the reason).

**Depends on:** H, I1–I6.

**Instructions**
1. **Unsafe.**
   - Every `unsafe` block gets `// SAFETY:` stating the invariants that make it sound (clippy `undocumented_unsafe_blocks`, A3).
   - Move OS FFI into a leaf per crate named after what it wraps: `session/src/platform/windows_shared_memory.rs` for `preview_ring`'s mapping, `desktop/src/platform/window_visibility.rs` for `ensure_visible`, `desktop/src/platform/process_identity.rs` for `kill(pid, 0)`, `geteuid` and `OpenProcess`.
   - Each leaf exposes a safe function. Its module doc answers GSG's two questions: why this is not done in safe code, and whether performance is the reason (the answer here is "OS API; no safe binding in our dependencies").
2. **Docs.**
   - Enable `missing_docs = "warn"` per library crate, one crate per commit: `lotus-session`, `lotus-mcp`, `lotus-protocol`, `lotus-debugger`, `lotus-settings`, `lotus-input`, `lotus-gdb`, then `lotus-desktop`'s library.
   - Write docs that say what the code does not. **Do not restate the function name** (GSG example: `/// Removes an element.` on `remove_element` is wrong).
   - Enable clippy `missing_panics_doc` and document every panic case.
3. **`#[must_use]`.** Add it to the result types introduced in this plan whose value must be acted on: `ShutdownReport`, `TouchTarget`, `Admission`, `Refusal`, `Proposal`, `RootAction`, `DebugRoute`, `PeerRefusal`. Add it to functions returning them only if the type is not already `#[must_use]` (GSG §`#[must_use]` on functions).
4. **`#[non_exhaustive]`.** Record in `docs/cleanup/non-exhaustive.md` that all enums crossing crate boundaries are inside one workspace owned by one team, so GSG's exception ("used only a small number of times"; "committed to fixing resulting breakages via an LSC") applies. Do not add `#[non_exhaustive]`. The protocol crate's wire enums are versioned through the protocol schema, not through Rust attributes (`AGENTS.md:70`).

**Deliverables**
- SAFETY comments and platform leaves.
- `missing_docs` on every library crate.
- The `must_use` additions.
- The non-exhaustive decision record.

**Avoidables**
- Do not generate docs with a macro (GSG: "Prefer to document things in a straightforward manner").
- Do not write documentation that only repeats the item name.

**Regression traps**
- Moving `unsafe` into a platform leaf changes which `cfg` gates apply. `win-check` must stay green after every commit in this task.

## I8. Empty the ratchet

**Grounding**
- GSG §Goals.
- `xtask/baseline.toml` (A4).

**Depends on:** I1–I7.

**Instructions**
1. Run `cargo xtask check` and `cargo xtask structure --report`.
2. For each remaining baseline entry, either fix it, or move it to `exceptions.toml` with a GSG anchor and a reason the owner accepts.
3. The baseline file now contains only `[coverage]`. Commit it.

**Deliverables**
- An empty structural and clippy baseline.
- A reviewed `exceptions.toml`.

**Avoidables**
- No bulk move from the baseline into exceptions. Each exception gets its own reviewed reason.

**Regression traps**
- None.

---

# Phase J — Finish the migration's acceptance on Linux

Everything so far was verified with mock workers. This phase runs the real workers, the real fixtures and the real display paths on Linux, and fixes what they show.

## J1. Build the workers and the owned fixtures on Linux

**Grounding**
- GSG §Use the right per-codebase test framework.
- `AGENTS.md:72` (sensitive assets): only owned fixtures are used.
- The phase 5 record lists why the native half never ran: "no fixture content is committed, there is no `LOTUS_NATIVE_WORKER` … no devkitARM installation … and `vendor/azahar` has no checkout" (`evidence/decomposition.md:109-114`; `release-acceptance.md:50-64`).
- But `tools/build-debug-fixture.py` builds the owned fixtures with **clang**, not only devkitARM (`tools/build-debug-fixture.py:1-3`, `:20-25`), from sources that are committed (`fixtures/debugger/fixture.c`, `fixtures/variables/fixture.c`, `fixtures/input/fixture.c`, …).
- The script's `--gcc` path hard-codes a Windows file name: `with_name("arm-none-eabi-objcopy.exe")` (`build-debug-fixture.py:26`).
- The worker submodule is `vendor/azahar` (`.gitmodules`) and is built by `scripts/build-azahar.sh`.

**Depends on:** phase I complete (so the code under test is final).

**Instructions**
1. Install clang, lld and llvm-objcopy from the distribution. Optionally install devkitARM from devkitPro's Linux packages for the GCC variant.
2. **Fix the `.exe` assumption.** Derive objcopy from the compiler's directory using `shutil.which("arm-none-eabi-objcopy", path=<compiler dir>)`, which handles Windows suffixes through `PATHEXT`. Add a Python unit test, `tests/test_build_debug_fixture.py`, that runs the path logic with a fake directory on both naming schemes.
3. Build each fixture into `target/fixtures/`, for example `python3 tools/build-debug-fixture.py target/fixtures/debugger --fixture debugger`, for every choice the native tests reference (`debugger`, `variables`, `source`, `input`, `markers`). Record the SHA-256 of each output in `docs/cleanup/linux-acceptance.md`, as `tests/fixtures/README.md` requires ("Each fixture needs a recorded SHA-256").
4. Initialize `vendor/azahar` at the pinned commit (`git submodule update --init vendor/azahar`; the index records `7b45415…`, `release-acceptance.md:35-36`). Build both workers with `scripts/build-azahar.sh` (integration → AZAHAR, experimental → CITnLO). Record the commit, the CMake options and the build time (`AGENTS.md:55`).
5. Add `cargo xtask accept linux --native` environment wiring (A7):
   - `LOTUS_NATIVE_WORKER` / `LOTUS_AZAHAR_WORKER` point at the built workers;
   - `LOTUS_DEBUG_FIXTURE`, `LOTUS_VARIABLES_FIXTURE`, `LOTUS_SOURCE_FIXTURE`, `LOTUS_INPUT_FIXTURE` and `LOTUS_FIXTURE` point at the J1 outputs. Read each ignored test's `#[ignore = "…"]` text to map variable to fixture. The files are `crates/desktop/tests/native_inspector.rs`, `native_controller.rs`, `crates/cli/tests/native_source_identity.rs`, `crates/mcp/tests/native_parity.rs`, `crates/runner/tests/native_recording.rs` and `crates/session/tests/native_process.rs`.

**Deliverables**
- The fixed fixture script and its test.
- The fixtures with recorded hashes.
- The built workers with a build record.
- `--native` wiring.

**Avoidables**
- No commercial or user content.
- Do not commit the built `.3dsx`/`.elf` files (`tests/fixtures/README.md`: "None of it is committed").

**Regression traps**
- The fixture's link addresses must match the worker's homebrew base (`build-debug-fixture.py:1-3`). If the worker pin changes, rebuild the fixtures.

## J2. Run the native tests, the extraction parity checks and the windowed MCP pixel test

**Grounding**
- GSG §Use the right per-codebase test framework.
- Phase doc 3.6 deliverable ("a windowed MCP test comparing the reported session to observable pixels"). `tests/test_windowed_mcp.py` was never run (`docs/50-silvestris-0.2.1-workspace-console-targeting.md:117-120`).
- Phase doc 5.4 instruction 3 (fixture parity). Only one of six scenarios fully ran (`evidence/decomposition.md:98-107`).
- Phase doc 5.6 instruction 2.
- `tests/test_control_backpressure.py` was never run (`release-acceptance.md:151-152`).
- The 2×/3×/4× `lotus_capture_image` path was never exercised on a real worker (`release-acceptance.md:153-156`).
- `tests/test_windowed_mcp.py:22-27` takes `desktop config asset [hold] --screenshots DIR`; `tests/test_control_backpressure.py:261-264` takes `output guest workers… [--baseline]`.

**Depends on:** J1.

**Instructions**
1. Run `cargo test --locked --workspace -- --ignored --skip discord` with the J1 environment. Record each of the 25 tests' result. **A failure is a defect to fix in this task**, with a `Fails-before:` test where the cause is in code, or recorded as a worker defect with an issue where the cause is in the native worker.
2. **Re-run the six Phase doc 5.4 scenarios** against the J1 fixtures, at the cleanup branch's head **and** at `2d4021a` (the pre-extraction revision) in a separate worktree. Record both results in a table like `decomposition.md:100-107`:
   - unavailable variable location;
   - `record.ring` depth 8 and depth-9 refusal;
   - invalid expressions `record.path[3]`, `record + 1`, `record.nope`, `nowhere`;
   - screen-region hash;
   - failed content load;
   - native preview.

   Any difference between the two revisions is a regression introduced by phase 5 or by this plan. Bisect it with `cargo xtask commits`.
3. Run `python3 tests/test_windowed_mcp.py target/debug/lotus-desktop <test host.json> <fixture handle> --screenshots target/xtask-accept/windowed` under Xvfb. Keep the screenshots. It must show, for MCP `single(B)` with A selected, that the reported session, epoch and painted bounds match B's pixels (Phase doc 3.1 deliverable at the UI level).
4. Run `tests/test_control_backpressure.py` with both workers and `--baseline`, then without. Record the bounds it checks and compare them with the phase 1 baseline (Phase doc 5.4 instruction 3: "compare equivalent host overhead and guest output against phase 1").
5. Run `tests/test_mcp_native.py` with a real worker through the 2×, 3× and 4× capture path.

**Deliverables**
- `docs/cleanup/linux-acceptance.md` sections for native tests, parity, the windowed pixel test, backpressure and scaled capture, with commands, outputs, PIDs and revisions.

**Avoidables**
- Do not treat mock-worker passes as substitutes (Phase doc 5.6 avoidable).

**Regression traps**
- **Native tests depend on GPU backends** (Vulkan or software). Record which renderer each run used; Phase doc 5.4 instruction 2 requires the software fallback on refused Vulkan admission. Run once with Vulkan and once forcing software.

## J3. Fix the visual defects that were recorded and waived

**Grounding**
- GSG §Use context strings to clarify assertions (for the new visual tests).
- Phase doc 2.4 regression trap: "Labels can clip vertically even with correct font size".
- Phase doc 2 exit: "Scaling is correct on both axes, including custom Lotus components".
- Waived defects:
  1. At UI 75% the Settings window opens shorter than its overview, so "the General icon is clipped and cannot be driven" (`evidence/scaling/report.json`, `not_produced.independent_extreme_appearance`).
  2. At UI 75% / font 200% the toolbar labels and the source row overlap (`docs/49-silvestris-0.2.1-appearance-scaling.md:180`). The capture `evidence/scaling/75-ui-200-font/main.png` also shows the session row label cut to ". paused".
  3. The inspector shows `Unsupported · Debug: Unsupported: null`, because `NativeSession` formats the worker's JSON `null` detail into the message: `format!("{method:?}: {status:?}: {data}")` (`session/src/native_session.rs:586-591`), displayed by `inspector.rs:169` and `gdb_panel.rs:202`.

**Depends on:** J2 (real workers produce the real messages).

**Instructions**
1. **Settings at UI 75%.**
   - Find why the window's content height falls below the overview's measured height. Start at `settings_window.rs:190-206` (bounds restore) and Silvestris `PreferencesHost` sizing (`silvestris:docs/preferences.md`; gap register row `silvestris:docs/consumers.md:507`, `fit_size`/`fit_pending`).
   - Fix it so the window's minimum content size is computed from the scaled overview, through the framework if it exposes the measurement, or else in Lotus's bounds code.
   - Add a GPUI test at UI 75 that clicks the General category and asserts the Appearance pane appears.
2. **Overlap at 75/200.**
   - Measure the source row and the toolbar label bounds in a GPUI test at UI 75 / font 200 and assert no overlap. If the overlap is inside a framework-owned cell (the claim at `docs/49:180`), prove it with the bounds. Then file a Silvestris gap with the measurements, record it in Appendix C, and make Lotus's row text use `fit_text_height` (Phase doc 2.3 instruction 1) so Lotus-owned text does not clip.
   - Make the session row label fit or ellipsize at the end, never clip at the start.
3. **Unsupported messages.**
   - In `native_session.rs:586-591`, omit `data` when it is `Value::Null`.
   - Produce a sentence for `Status::Unsupported`: `"{method:?} is not supported by this worker ({backend})"`. Keep `ErrorKind::Unsupported`.
   - Add a unit test over the mapping, and check that MCP's error text for an unsupported command is updated in the MCP parity record. This is a text change, so say so in the errata.
4. **Re-capture** with the scaling capture tool (`tools/capture_scaling_matrix_linux.py`) at linked 100/150 and independent 75/200 and 200/75, **including the Appearance pane at both independent extremes**, which was not produced before. Store the captures in `docs/silvestris-0.2.1/evidence/scaling-final/`. Do not overwrite the archived `scaling/`.

**Deliverables**
- Three fixes with tests.
- The new captures.
- The errata note about the MCP text change.

**Avoidables**
- Do not hide the overlap by shrinking text below the scale the user chose.

**Regression traps**
- Changing Settings' minimum size interacts with the saved-bounds restore (`settings_window.rs:198-205`: "restores only its origin"). Test a restore at 100% after a session at 75%.

## J4. Live toolbar, keyboard and activation evidence on X11 and Wayland

**Grounding**
- GSG §Use the right per-codebase test framework.
- Phase doc 1.4 instruction 4 and deliverables; Phase doc 1.4 regression trap: "Direct command tests miss these paths, so drive the physical control and overflow item".
- Phase doc 4.5 regression trap: "Check user-driven reopen on Wayland with the compositor recorded".
- Not produced before:
  - the four-theme menu captures (only Aqua light) and live keyboard delivery (`evidence/toolbar/interactions/report.json`, `not_produced`);
  - XTest routing and the raise after `_NET_ACTIVE_WINDOW`;
  - the Wayland focus grant (`evidence/shared-host/report.json`, `not_run`).

**Depends on:** D, E3, J3.

**Instructions**
1. **On Xvfb with a window manager (A7):** run `tools/capture_toolbar_interactions_linux.py` and `tools/capture_toolbar_matrix_linux.py` for **all four themes**, including the Actions menu and the constrained overflow at 720 px. Drive these keys through XTest: Ctrl+B, Ctrl+I, Ctrl+, Ctrl+O, Space, `.`, Ctrl+1…7, the Ctrl+Shift split chords and Escape. Assert each key's effect and that no guest input was published (worker input trace).
2. **Activation:** a second launch sends `activate` (E3) to a minimized host. Assert `WM_STATE` becomes `Normal` and `_NET_ACTIVE_WINDOW` names the host's window.
3. **On a headless Wayland compositor** (weston headless or sway headless; record which and its version):
   - start the host with `DISPLAY` unset;
   - check it reaches Ready;
   - check MCP works;
   - check a second launch's activation is consumed.

   Record whether the compositor granted focus. Wayland compositors may refuse activation without a recent input event; record that as observed, do not claim it.
4. Store everything in `docs/silvestris-0.2.1/evidence/linux-final/`.

**Deliverables**
- The four-theme toolbar evidence.
- The live keyboard evidence for every bound chord.
- The X11 and Wayland activation records.

**Avoidables**
- Do not fall back to window-directed `XSendEvent` when XTest works. Xvfb routes XTest, and the phase 4 fallback was for nested XWayland (`b982b54`).

**Regression traps**
- Keyboard layouts differ between hosts. Set `setxkbmap us` in the Xvfb session, or the punctuation chords (Ctrl+, Ctrl+[ ]) map to other keysyms.

## J5. Linux package on the documented release baseline

**Grounding**
- GSG §Follow public Rust style rules (toolchain discipline).
- The documented AppImage baseline is Ubuntu 24.04 with glibc 2.39, but the image was built on Fedora 45 with glibc 2.44 (`evidence/shared-host/report.json`, `appimage.minimum_glibc`), so it does not run on the baseline.
- The AppImage test used a home-made Python `xwininfo` because `x11-utils` was missing (`release-acceptance.md:103-106`).

**Depends on:** J4.

**Instructions**
1. Build in an Ubuntu 24.04 container (podman or docker) with rustup 1.98.1, mounting the repository read-only and a separate target directory. Follow `release-acceptance.md:68-79` for the commands, with `--version` from `Cargo.toml`.
2. Run `tests/test_appimage.py` **inside an Ubuntu 24.04 container with Xvfb and `x11-utils` installed**. Do not substitute tools.
3. Re-run `tests/test_packaged_appdir.py`, `tests/test_package_linux.py`, `tests/test_apprun.py`, `tests/test_shared_desktop_linux.py`, `tests/test_shared_desktop_gestures.py` and `tests/test_host_ownership.py` against the packaged binaries.
4. Record the image name, SHA-256, minimum glibc (it must be ≤ 2.39), worker pins and every test result.

**Deliverables**
- The baseline-compatible AppImage and its record.

**Avoidables**
- No `--appimage-extract-and-run` workarounds that change what runs.

**Regression traps**
- Container Xvfb has no GPU. The native workers fall back to software rendering; record it.

## J6. The Linux acceptance record

**Grounding**
- GSG §Goals.
- `AGENTS.md:77-85` (definition of done).
- Phase doc 5.6 deliverable ("One acceptance record in the repository with exact commits, commands, evidence and per-platform outcomes").

**Depends on:** J1–J5.

**Instructions**
1. Write `docs/silvestris-0.2.1/evidence/linux-acceptance.md`, with:
   - the exact commit;
   - the toolchain (1.98.1 via rustup, **required**);
   - display servers and compositors;
   - Silvestris, GPUI and worker revisions;
   - the eight commands from Phase doc 5.6 (`05-decomposition-and-release.md:111-120`), each with its exit code. Run `pwsh` from Microsoft's Linux package for the two PowerShell verifiers;
   - every row of the Phase doc 5.6 acceptance matrix (`05-decomposition-and-release.md:122-131`), each with the evidence file and observed result for Linux;
   - every Appendix A row, with the test name or evidence that closes it on Linux.
2. Update `docs/architecture/ownership.md` with `cargo xtask structure --report` at this commit.
3. Mark the Windows column "pending phase K" everywhere.

**Deliverables**
- `linux-acceptance.md`.
- The updated ownership map.

**Avoidables**
- Do not label anything "verified hardware" unless it ran on a 3DS (`AGENTS.md:64`).

**Regression traps**
- H03 checks every SHA in the record. Commit the record *after* the commits it cites exist on the branch.

---

# Phase K — Windows, last

Lotus was mainly tested on Windows before this migration, and phase 5 never built there. Throughout the plan `win-check` (A6) kept the Windows code compiling. This phase builds, runs and packages it on a real Windows host.

## K1. Windows toolchain and the three builds

**Grounding**
- GSG §Follow public Rust style rules.
- `rust-toolchain.toml:2-7`: Windows uses `1.98.1-x86_64-pc-windows-gnu`, set by `scripts/bootstrap.ps1`.
- Phase doc 5.5 instruction 3 ("Run default builds, then `--no-default-features --features wgi` and separately xinput").
- Phase doc 1.2 avoidable ("Keep mutually exclusive WGI and XInput features in separate builds").

**Depends on:** J6.

**Instructions**
1. On a Windows host, run `scripts/bootstrap.ps1`. Confirm `rustc -vV` shows `1.98.1` and host `x86_64-pc-windows-gnu`.
2. Make `cargo xtask` work on Windows:
   - no `/`-only path handling (use `Path`);
   - no Unix-only tools;
   - `accept windows` drives the Windows harnesses.

   Run `cargo xtask ci`. The Windows-only ratchet entries (if any) must be fixed here, not baselined.
3. Build: default (`wgi`), `--no-default-features --features wgi`, and `--no-default-features --features xinput`. Run the desktop test suite under each.
4. Run `pwsh scripts/verify-pins.ps1` and `pwsh scripts/verify-silvestris.ps1`. All checks must pass on this host, including the toolchain and host-triple checks that failed on Linux (`release-acceptance.md:33-40`).

**Deliverables**
- Green `cargo xtask ci`, the three builds and both pin scripts on Windows.

**Avoidables**
- Never `--all-features` (Phase doc 5.5 avoidable).

**Regression traps**
- `--all-targets` on Windows compiles the Windows-only test harnesses that `win-check` only type-checked. Expect link-time issues (MinGW); fix them in code, not by excluding targets.

## K2. Windows runtime: transport, lifecycle, preferences and input

**Grounding**
- GSG §Reporting errors.
- Phase doc 2.1 instruction 2 ("verify replacement on Windows as well as Linux"); the scaling report says this was not done (`evidence/scaling/report.json`, `not_produced.windows`).
- Phase doc 4.4 (Windows startup, compatibility and activation).
- `local_mcp.rs:154-181` (pipe security: current-user SDDL, `reject_remote_clients(true)`).
- `main.rs:360-387` (`ensure_visible` for `SW_HIDE` launches).
- D3 trap (GPUI on Windows reports Ctrl+Shift+, as `<`, `lotus_window.rs:2462-2465` at `46f7244`).

**Depends on:** K1.

**Instructions**
1. Run `tests/test_shared_desktop_mcp.py` (the Windows harness) in both launch orders with two clients. Record host and worker PIDs, isolated investigations, disconnect and reconnect, and Quit with clients holding stdin open (Phase doc 4.4 instruction 5).
2. **E4 behaviours on named pipes:**
   - a transient connect error does not stop serving: simulate it by exhausting instances with 64 clients plus one;
   - a remote client is refused;
   - the bridge drains the last reply after stdin EOF (E4 trap).

   Fix the Windows `accept` and `pipe_stdio` until these pass.
3. **E3 activation** of a **minimized** host and of a host launched hidden (`test_window_visible.py`).
4. **E2 Quit sequence** on Windows, including the job-object worker cleanup (`session/src/process_job.rs`). The root is released last, and a second launch reacquires it.
5. **`desktop.json` atomic replace on Windows:** a forced failure keeps the old file, a retry succeeds, and a reader holding the file open does not break the rename (`preferences.rs:264-297`, `write_atomic`). If `std::fs::rename` fails while another process has the file open without `FILE_SHARE_DELETE`, handle that case explicitly and test it.
6. **Keyboard on Windows:** every bound chord (D3 table) through real key events (`tools/capture_shortcut_parity.py`), WGI and XInput controller input to the focused console, and the Ctrl+Shift chords.
7. **The Windows-only windows** (investigation, regression history, record test; `#[cfg(windows)]` in `shared_commands/dispatch.rs:60-100` at `46f7244`) open, work and close after the decomposition.

**Deliverables**
- `docs/silvestris-0.2.1/evidence/windows-acceptance.md` sections for each step, with PIDs, revisions and logs.

**Avoidables**
- Do not add a TCP listener, and do not run a supervisor per client (Phase doc 4.4 avoidables).

**Regression traps**
- **A root-busy conflict can masquerade as a 20-second missing-host timeout** (Phase doc 4.4 regression traps). With E2/E3 the bridge must report `busy_root` immediately. Test it with an isolated `--mcp-stdio` host holding the root.

## K3. Windows package and the full acceptance matrix

**Grounding**
- GSG §Goals.
- Phase doc 5.6 instructions 1–3.
- Phase doc 4.2 instruction 4 ("Remove script-side rewrites on every invocation"; `packaging/windows/launch.ps1`).

**Depends on:** K2.

**Instructions**
1. Package the portable tree with `scripts/package-windows.py`. Run:
   - `tests/test_portable.py`, `tests/test_packaged.py`, `tests/test_window_visible.py`, `tests/test_focus_cycle.py`, `tests/test_idle_cadence.py`, `tests/test_settings_window.py` and `tests/test_renderer_default.py`;
   - `tests/test_windowed_mcp.py --screenshots`;
   - `tests/test_control_backpressure.py`.

   All of them go through the packaged launch entry point (Phase doc 5.6 instruction 2).
2. Capture the four themes at 720/1000/1280 with the Windows capture tools (`tools/capture_toolbar_matrix.py`, `tools/capture_toolbar_states.py`), and the scale matrix at linked and independent extremes.
3. Run every Phase doc 5.6 acceptance-matrix row on Windows. Fill the Windows column of the J6 record.

**Deliverables**
- `windows-acceptance.md` complete.
- The J6 record's Windows column filled.

**Avoidables**
- Do not copy Linux results into Windows rows.

**Regression traps**
- Packaged Windows launches are hidden by MCP clients that set `SW_HIDE` (`main.rs:360-366`). Test both a direct and a client-spawned launch.

## K4. Close the epic

**Grounding**
- GSG §Goals.
- Phase doc 5 "Epic exit": "Close only when Windows and Linux package evidence, source ownership review and every acceptance row are complete. Keep the passing commits, reproducible fixture commands and rollback revision with the release record" (`05-decomposition-and-release.md:141`).

**Depends on:** K3.

**Instructions**
1. Run `cargo xtask commits c4dce49..HEAD --keep-going` and attach the table.
   - Commits from *before* this plan that fail are recorded, not rewritten.
   - Every commit from this plan must pass.
2. Confirm:
   - `xtask/baseline.toml` holds only coverage;
   - every `exceptions.toml` entry has been reviewed by the owner;
   - Appendix A has evidence in every row for both platforms (or "Linux only" with the reason, for example Wayland).
3. Write `docs/silvestris-0.2.1/evidence/final-acceptance.md` linking the Linux and Windows records, the rollback tag (`silvestris-rollback-741f45a`, B2), the fixture commands (J1) and the ownership map.
4. Open the merge request to `main`. The description is a short summary plus links; the evidence lives in the repository.

**Deliverables**
- The final record.
- The merge request.

**Avoidables**
- Do not squash the branch. The per-task commits are the review record (0.1).

**Regression traps**
- None.

---

# Appendix A — Defect traceability

Every defect from the audit of `46f7244`, plus those found while writing this plan, mapped to the task that fixes it. Task G4 fills the "Test or evidence" column. J6 and K3 fill the platform columns.

| # | Defect (where) | Task(s) | Test or evidence | Linux | Windows |
|---|---|---|---|---|---|
| 1 | Windows never built after phase 5; final run on rustc 1.100, not 1.98.1 (`release-acceptance.md:12`, `:30`, `:141-143`) | A1, A6, K1 | docs/cleanup/baseline/README.md; cargo xtask win-check (K1 pending) | | |
| 2 | Old renderer code still compiled: `tiling.rs`; `SessionDrag`/`DividerDrag` listeners (`lotus_window.rs:2420-2460`, `:2524-2532`, `:3150-3154`); `layout.rs` math; `gauges.rs` cards/pills | C1, C2, C3 | deletion; docs/cleanup/dead-code.md; C2 commit coverage map | | |
| 3 | Record claims "No old tiling helper … remains" (`decomposition.md:166`); base 7085bc9a does not exist; recovery tag not on `origin` | B2 | docs/silvestris-0.2.1/evidence/errata.md | | |
| 4 | Host generation passed as the revision (`lotus_window.rs:1699`) | F1 | stale_revision_publish_never_moves_the_window_backwards; acknowledgement_barriers_do_not_move_backwards | | |
| 5 | Two handlers for Ctrl+B/I/,/O (`descriptors.rs:103-116` vs `lotus_window.rs:2152-2153`, `:3189-3203`); copied Ctrl+O target logic | D3 | keymap conformance tests (every_bound_chord_is_unique_per_context et al.) | | |
| 6 | Run/Step have two handlers with different semantics (`lotus_window.rs:2040-2059` vs `dispatch.rs:123-160`) | D2 | space_with_console_focused_toggles_focused_not_selected | | |
| 7 | Hand-written shortcut list `KEYS` (`lotus_window.rs:182-199`) | D6 | generated_keymap_doc_matches (+ generated docs/keymap.md) | | |
| 8 | Separate `QuitSharedHost` action and binding (`main.rs:21`, `:276-279`); Settings raw Escape (`settings_window/shared.rs:256-261`) | D6 | shared_host_quit_chord_quits_only_in_shared_mode; settings.close command (D6) | | |
| 9 | Lotus-side modal guards instead of Silvestris `ModalSession` (`dispatch.rs:32-37`, `:130-132`; `lotus_window.rs:2140-2144`) | D5 | a_confirmation_keeps_its_target_when_selection_moves_and_drops_a_replaced_epoch | | |
| 10 | Transport ends on any accept error (`local_socket.rs:104`; `local_mcp.rs:196`) | E4 | transient_accept_failure_is_tolerated | | |
| 11 | Peer credential check fails open (`local_socket.rs:108-113`) | E4 | authorize_peer_accepts_only_our_uid | | |
| 12 | Bridge exits on stdin EOF without draining replies (`local_socket.rs:144-147`; `local_mcp.rs:119-122`) | E4 | stdin_eof_still_delivers_the_reply | | |
| 13 | Ready/Failed/Quitting state writes discarded (`main.rs:308`, `:330`, `:334`; `desktop_controller.rs:683`) | E2 | sequence_order_failures_and_idempotence; test_host_ownership.py root-handoff case | | |
| 14 | "Versioned handshake" is a file comparison plus a name suffix (`shared_host.rs:36`, `:236-292`); backend guessed from path (`:134-146`); PID used as instance generation (`:82-84`) | E3 | hello_and_intents_round_trip; matching_bridge_reaches_the_server | | |
| 15 | Activation file read on the GPUI thread every poll (`lotus_window.rs:1595`; `desktop_controller/lifecycle.rs:161-170`) | E3 | activation_counter_published_in_update_is_consumed_by_poll | | |
| 16 | Asset approve/revoke rescan synchronously (`supervisor.rs:946-966`); approval on the async executor (`commands.rs:202-203`) | E5 | approve_returns_before_stalled_scan_and_resolves_immediately; revoke_during_stalled_scan_refuses_immediately | | |
| 17 | Assets and traces use the OS picker, not the shared file UI (`settings_window/assets.rs:137-176`; `lotus_window.rs:2938-2956`) | E5 | OpenPanel in settings_window/assets.rs + file_panel_acceptance tests | | |
| 18 | Root lock released before host state cleared; comment now false (`supervisor.rs:1951-1953` vs `desktop_controller/lifecycle.rs:221-231`) | E2 | real_controller_shutdown_releases_root_after_clearing_state | | |
| 19 | Quit is `cx.quit()`, not Silvestris's `QuitCoordinator`; flushes scattered (`dispatch.rs:48`; `ui_framework.rs:32-33`) | E2 | shutdown sequence tests (shutdown.rs); LotusApp delegate | | |
| 20 | Conflicting CLI modes accepted (`main.rs:87-95`, `:353-358`); `set_var` used as a configuration channel (`main.rs:120-122`) | E1 | every_mode_pair_conflicts_in_both_orders (+ launch_args tests) | | |
| 21 | `listen(first: bool)` is meaningless on Linux (`local_socket.rs:74-91`); unactionable runtime-directory error (`:189-210`) | E4 | PipeInstance enum; checked runtime_directory error (source inspected) | | |
| 22 | Projection discards a failed Focus (`workspace_bridge.rs:135-138`); magic ratio and workspace-ID constants | F2 | second_focused_snapshot_focuses_the_second_group; apply_focus_reports_refusal_for_an_unknown_group | | |
| 23 | `touch_at` publishes twice and not in the documented order (`lotus_window.rs:2225-2230`); input owner doc claims an invariant it does not hold (`input.rs:1-6`) | F3 | touch_moved_between_consoles_releases_the_old_target; retargeting_a_touch_drops_the_old_coordinates_until_set | | |
| 24 | Window writes the controller's mutex (`lotus_window.rs:496`, `:2844`) | F4 | newest_inspection_selection_wins_after_stall | | |
| 25 | `#[cfg(test)]` wrappers make the hit-box test measure a different tree (`shared_navigation.rs:248-253`, `:488-493`) | G1 | sidebar_artwork_child_follows_the_resolved_slot | | |
| 26 | `#[cfg(test)]` Screens path (`lotus_window.rs:2009-2023`); tests with no controller (`test_preview`, `:366-372`) | G1, G2 | set_focused_screens_sends_set_screen_layout_through_detached_controller; detached_publish_wakes_poll_and_drains_commands | | |
| 27 | Mega-tests (645, 457, 309, 277, 216, 190 lines) | G3 | G3 scenario tests (see docs/cleanup/appendix-a.md) | | |
| 28 | `LotusWindow` god object spread over 18 child files (P1, P2) | H0–H5 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 29 | `Loops` context of 25 fields shared by every loop (P3) | H6 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 30 | `Supervisor` with 19 types and 23 fields; `debug_inner` moved verbatim at 604 lines | H7 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 31 | `SettingsWindow` depends on `LotusWindow`; `form_row` 274 lines; production `use super::*` | H8 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 32 | Debugger leaves: `pub(crate)` 2 → 116, `super::` imports of std, glob re-exports, `impl Symbols` outside `symbols.rs`, `node` 319 lines | H9 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 33 | Non-leaf modules with implementation (`supervisor.rs`, `lotus_window.rs`, `desktop_controller.rs`, `settings_window.rs`, `native_session.rs`, `server.rs`, `inspection.rs`, `variables.rs`) | H5–H10 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 34 | 123 production functions over 80 lines | H1–H11 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 35 | Misnamed module holding inspector helpers (`shared_commands/scope.rs:35-90`) | H1, H10 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 36 | Reaching inside poisoned mutexes (22 sites, one added in phase 4 at `asset_catalog.rs:209`) | I1 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 37 | Glob imports, multi-module `use` trees, `DebugCommand as D`, qualified type paths | I2 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 38 | 126 `let _ =` sites | I3 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 39 | Production `unwrap` (`pica_texture.rs:153`, `:159`; `shared_navigation.rs:127-129`; …) | I4 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 40 | Unjustified `Rc`/`Arc`/`Cell`; `Arc<Mutex>` in a single-threaded entity (`console.rs:229`) | I5 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 41 | Tuples in fields and returns; `bool` parameters (`input_routing.rs:312-317`) | I6 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 42 | `unsafe` without the `SAFETY:` marker (`native_session.rs:626`); FFI spread through business modules | I7 | pending Phase H/I (see docs/cleanup/appendix-a.md) | | |
| 43 | Bare blocks, misused underscore names, forwarders, orphan helpers (`adopt_scale`, `install_at`, `focus_console`, `Store::save`), wrong `state_uid` doc, duplicate `sha2` | C4, C5 | C4/C5 commits; xtask S10/S11/S15/S16 baselines lowered | | |
| 44 | Agent transcript committed at the root (`c1a48ba`) | B1 | deletion; H01/H02 clean under cargo xtask check | | |
| 45 | Mojibake (`supervisor.rs:1272`) | B3 | H04 clean under cargo xtask check | | |
| 46 | CI does not run on branch pushes (`linux.yml:6-11`); no lint policy | A3, A8 | [workspace.lints] + linux.yml cargo xtask ci on branch pushes | | |
| 47 | Toolbar evidence: menus only in Aqua light; no live keyboard delivery | J4 | pending J4 | | |
| 48 | Settings at UI 75% cannot reach General; 75/200 overlap; raw `null` in error text (`native_session.rs:586-591`) | J3 | pending J3 | | |
| 49 | Windowed MCP pixel test, backpressure test and 2×–4× capture never run; 1 of 6 parity scenarios run | J2 | pending J2 | | |
| 50 | Fixture script assumes `.exe` (`tools/build-debug-fixture.py:26`) | J1 | pending J1 | | |
| 51 | AppImage built above the documented glibc baseline; `xwininfo` substitute | J5 | pending J5 | | |
| 52 | Wayland activation not verified | J4 | pending J4 | | |
| 53 | Windows shared host, package and `desktop.json` replacement never verified | K2, K3 | pending K2/K3 | | |
| 54 | Standard command IDs not used (`app.settings`, `descriptors.rs:68`) | D1, D3 | docs/keymap-spec.md R5 + keymap conformance tests | | |
# Appendix B — xtask rule reference

| ID | Introduced | Checks |
|---|---|---|
| X-TOOLCHAIN | A2 | `rustc -vV` equals `rust-toolchain.toml`'s channel |
| X-FMT | A2 | `cargo fmt --all -- --check` |
| X-CLIPPY | A3 | clippy with workspace lints, ratcheted per `(lint, file)` |
| X-TEST | A2 | unit tests in `check`; all targets and doc tests in `test` |
| X-WIN-CHECK | A6 | `cargo check` for `x86_64-pc-windows-gnu`, for both input backends |
| S01 | A4 | Inherent `impl T` only in `T`'s file |
| S02 | A4 | Non-leaf module files hold only declarations and re-exports |
| S03 | A4 | Functions ≤ 80 lines (production), ≤ 120 (tests) |
| S04 | A4 | Stateful types ≤ 16 fields, ≤ 30 methods |
| S05 | A4 | ≤ 800 production lines per file |
| S06 | A4 | No glob imports except the GSG exceptions |
| S07 | A4 | One module per `use` |
| S08 | A4 | `use super::X` only for items defined or re-exported by the parent |
| S09 | A4 | No `cfg(test)` inside production function bodies |
| S10 | A4 | No bare block statements |
| S11 | A4 / I3 | No `let _ =` in production; `.ok()` only on weak-handle `update`/`read_with` |
| S12 | A4 / I1 | No poison recovery; no `std::env::set_var` (E1) |
| S13 | A4 / D | Key-handling APIs only in the three allowlisted files |
| S14 | A4 | Every `pub mod` in a library root is used outside the library |
| S15 | A4 | Underscore-named bindings are never read |
| S16 | A4 | No pure forwarding functions |
| S17 | A4 | Composition-root types named only in their own file, `main.rs` and tests |
| S18 | A4 | Lowercase hex literals; invisible characters escaped |
| S19 | I6 | No tuples of three or more elements in fields, returns or aliases; no two-element tuples in `pub`/`pub(crate)` fields |
| H01 | A5 | Repo-root allowlist |
| H02 | A5 | No agent transcripts |
| H03 | A5 | SHAs and tags in records resolve (tags also on `origin` with `--remote`) |
| H04 | A5 | No mojibake |
| H05 | A5 | No new large files outside evidence |
| D01 | A5 | One Silvestris git source, equal to `config/pins.toml` |
| D02 | A5 | No unused dependencies |
| D03 | A5 | No duplicate dependency declarations across target tables |
| D04 | A5 | No `gpui` in the headless crates |
| Reports | I2, I6 | `--report qualified-types`, `--report imported-functions`, `--report bool-params` (non-failing) |
| Ratchet | A4 | `xtask/baseline.toml`: no new entries, no worsening, improvements must be recorded |
| Exceptions | A4 | `xtask/exceptions.toml`: each entry cites a GSG exception anchor; none for S01 |

# Appendix C — Recorded out of scope

These are real gaps, recorded so they are not lost. None blocks the Silvestris 0.2.1 migration as `docs/silvestris-0.2.1/01`–`05` define it.

- **Silvestris gap-register adoptions** (`silvestris:docs/consumers.md:505-522`):
  - `TableView`/`OutlineView` for the memory, register, breakpoint, kernel and snapshot tables (#32, #33, #40);
  - `SearchMenu` presentation for the command palette (#76);
  - `LevelIndicator`/`HistoryGraph` for gauges (#45; the dead card and pill renderers are deleted in C3);
  - the icon set (#48), `state_dot` (#4), status bar and toolbar values (#75, #26), secondary windows (#20, #27), and flat primary buttons (#10).
- **A typed host error enum** replacing `io::Error` plus `FailureCategory` payloads (`crates/session/src/error.rs`). The current design satisfies Phase doc 5.3. Replacing it touches every caller in four crates.
- **Adopting `clap`** for argument parsing (E1 keeps the hand parser).
- **Rewriting history** to purge the committed transcript (B1). This is the owner's decision.
- **Cleaning up `docs/chatlog*`.**
- **Native macOS menus.** Lotus does not ship on macOS.
- **Silvestris gaps found in J3** (filed upstream; add the issue numbers here).

