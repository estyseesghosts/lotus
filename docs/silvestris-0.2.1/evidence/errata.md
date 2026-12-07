# Errata for the phase 5 records

Corrections to `decomposition.md` and `release-acceptance.md` as preserved
at `5ce3821`. The bodies of those records are not rewritten; each row below
states what was written, what is true, the evidence, and the repair task in
`06-final-repair.md` that fixes the underlying defect. Evidence labels follow
`AGENTS.md`: **verified compiled** means the command was run on rustc 1.98.1
and exited 0; **source inspected** means the cited file and line were read.

| Record | What it says | What is true | Repair task |
| --- | --- | --- | --- |
| `decomposition.md:3` | Source baseline Lotus 7085bc9a | No such commit exists: `git cat-file -e` on that token exits 128 (`fatal: Not a valid object name`). The real migration base is `c4dce49`; new documents use `c4dce49` for it (**verified compiled**) | B2 (this errata) |
| `release-acceptance.md:3` | Code under test `2dabbc3` on branch `migration/silvestris-7085bc9a` | The branch name embeds the same nonexistent 7085bc9a; the branch tip at the migration base is `46f7244` on `migration/silvestris-7085bc9a`, whose real parent base is `c4dce49` (**source inspected**) | B2 (this errata) |
| `decomposition.md:166-169` | "No old tiling helper or second model remains" | `crates/desktop/src/tiling.rs` is still compiled (`crates/desktop/src/lib.rs:34` `pub mod tiling;`) and wired to the drag listeners: `use crate::tiling::{DividerDrag, SessionDrag}` at `lotus_window.rs:42`, `drop_session` at `:2420`, `on_drop` handlers at `:2529` and `:3150` (**source inspected**). Appendix A row 2 assigns its deletion to C1/C2/C3 | C1, C2, C3 |
| `decomposition.md:148`, `release-acceptance.md:163` | Recovery tag `silvestris-rollback-741f45a` presented as existing | The annotated tag now exists locally on `741f45abc4828c83019dddd1d5353d48e542541b` (the parent of `36deaa6`) but is not on `origin`: `git ls-remote --tags origin silvestris-rollback-741f45a` prints nothing, and `cargo xtask check --remote` fails H03 with "tag silvestris-rollback-741f45a does not exist on origin". Pushing the tag is the owner's action (**verified compiled**) | B2 (owner push) |
| `decomposition.md:11-24` | State-owner map, "Window composition" row lists controller handle, workspace bridge, tiled entity, consoles, pane widths, zoom, preferences | `LotusWindow` at `crates/desktop/src/lotus_window.rs:259` still carries the inspector, status and drag fields the row omits (for example `overlay_drag`, `ratio_drag`, `cancel_active_drag`, `inspector_state` in the same field block); the map understates the god object (**source inspected**) | H0-H5 |
| `lotus_window/input.rs:1-6` | Input owner "only guarantees ... a release reaches the worker that received the press" | The window input module holds keys and touch streams; the press/release pairing is enforced by the router in `crates/input/src/router.rs` (held/suppressed sets at `:156`, `:175-188`) reached through `desktop/src/input_routing.rs:291-302`, not by the window owner (**source inspected**). Appendix A row 23 assigns the corrected invariant to F3 | F3 |
| `03-workspace-console-and-targeting.md` instruction 5 | "Compare host generation first, then Lotus revision" when acknowledging workspace snapshots | Production passed the public revision as the generation (`lotus_window.rs` poll: `acknowledge(update.workspace.clone(), update.workspace.revision)`), so the generation-first branch never operated in production while its tests claimed it did. The in-process host cannot restart under a live window, so no generation exists to compare; the bridge now orders by public revision only. A future in-process controller replacement must add a real generation in `Update` with a test (**source inspected**; decision recorded in `docs/architecture/ownership.md`, owner confirmation pending) | F1 |

## Recovery tag check

Checked out `741f45a` in a separate worktree (`/tmp/lotus-rollback`) and ran,
on rustc 1.98.1 with `RUSTUP_TOOLCHAIN` unset (**verified compiled**):

```text
cargo check --locked -p lotus-desktop --no-default-features --features wgi
```

Exit 0 (`Finished dev profile`, 5 pre-existing warnings in `lotus-desktop`).
The annotated tag `silvestris-rollback-741f45a` already points at
`741f45abc4828c83019dddd1d5353d48e542541b` locally with message "Last revision
with the rollback renderer". It is not pushed: pushing a tag is the owner's
action. After the owner pushes it, `cargo xtask check --remote` must pass
H03 for the two records above.
