# Silvestris migration record

This migration moves Lotus from its patched `vendor/silvestris` snapshot to one
clean, exact Silvestris source revision. It follows
[the migration plan](lotus-silvestris-migration-plan.md), whose tasks are
executed in order and committed separately.

## Exact revisions

* Lotus baseline: `bfdf8576f81abf1b035fdd72bb194d7f1d8ade50` (`main`, inspected
  2026-11-28 America/Toronto).
* Silvestris target: `8f9677c6d165ab3c8766f38fe0f9b3716672debd`.
* GPUI: `6b720973027999bae402df23d469026f4cced988`, unchanged.
* Rust toolchain: `1.98.1`, unchanged.

`devel/sil-cocoa-fixture` is a moving branch. This migration uses the exact
target SHA, not the branch name. At migration start the target was checked
against `git ls-remote` and the GitHub commits API: `7085bc9a` was the newest
available Silvestris commit. Any later commit is a separate pin bump.

## Non-goals

The migration does not authorize a general Lotus UI rewrite. In particular, it
does not migrate Lotus to Silvestris document/lifecycle APIs, undo, split-view
policy, drag-and-drop, table rewrites, command-palette infrastructure, generic
settings storage, or Save panels. PICA previews, debugger domain panels,
emulator/session policy, guest-input policy, target/epoch validation, and
settings persistence policy remain Lotus-owned.

The rollback renderer and its assets remain for this migration. The default
build and the non-`silvestris-ui` build must stay buildable at every step.

## Dependency and offline source strategy

Both desktop dependencies and `Cargo.lock` use the exact `7085bc9a` git
revision. `vendor/silvestris` is no longer a Cargo path dependency and its
private patch set is not part of the build. `scripts/verify-silvestris.ps1`
checks the manifest entries, lockfile source, resolved checkout and shared GPUI
and Rust pins; `scripts/verify-pins.ps1` checks the lockfile and manifest too.

Release packages stage fonts, notices and revision metadata from the checkout
Cargo resolved for that revision. `scripts/archive-source.py` adds a clean
snapshot of the same revision as release material under
`vendor/silvestris/` in the source ZIP. That snapshot is generated from the
pin, not edited in place, and is never used as a Cargo path dependency.

## Compatibility edits

The clean target compiles against every Lotus call site without local API
shims. The only Task 2 source edit is in
`crates/desktop/src/lotus_window/shared_commands.rs`: the stale
`LotusCommands && !SilvestrisTextField` predicate is replaced by the
application context `LotusCommands`, so Silvestris owns text-editing isolation
for its whole text-control family. Command IDs, shortcuts, reserved-key
handling and Settings bounds policy are unchanged.

## Presentation and geometry decisions

* Typography comes only from the active theme through `theme::from_theme`.
  Geist resolves `GEIST_SANS`/`GEIST_MONO`; Aqua resolves
  `INTER`/`SOURCE_CODE_PRO` in Silvestris 0.2.1 (see
  [phase 1](48-silvestris-0.2.1-release-and-toolbar.md)).
  The fixed Lotus palette is rollback-only and no longer claims to describe
  current Geist. Package staging copies every font notice in the pinned
  Silvestris manifest, including Geist Sans OFL.
* Window-control side is one Lotus-owned `WindowControlSide` preference in the
  `silvestris` metadata object. It defaults to `Right`, survives an Aqua
  interval and restart, is applied at startup through Silvestris runtime state,
  and is exposed by `WindowControlsSetting` in Global → General. The control
  reports a choice; it never writes storage.
* Main, Settings, Investigations, Regression History and Record Test use
  explicit window roles with matching `WindowFrame` roles. Main and the three
  secondary windows keep their existing default and minimum sizes over the
  generic role minimum. Settings keeps origin-only persistence and
  content-driven size. Windows `ensure_visible` is unchanged.

## Adopted presentation systems

* Main's toolbar is `silvestris::toolbar::Toolbar` with command-backed items,
  priorities for measured overflow, a `pop_down` Actions menu over the same
  `MenuModel`, and `.customizable(false)`. The old 1060 px visibility branch
  is gone. Session identity moved to the window title; the controller badge
  is not faked as a command.
* The status strip is `silvestris::bottom_bar::BottomBar` with stable status
  IDs and a command-free details bridge. Telemetry computation and the
  expanded panel are unchanged.
* Settings uses one `PreferencesHost` entity. Search and target scope are a
  Lotus-owned header inside the content area because the host has no public
  slot at this pin. `fit_size`/`fit_pending`/manual navigator ownership were
  removed; a target switch rebuilds the host and preserves the group.
* Settings categories use upstream `PictorialImage` artwork in Aqua and the
  matching `GeistPictogram` in Geist through `PreferencePane::icon`; only
  saved sessions and debugger tracing keep Lotus silhouettes where no honest
  framework role exists. Toolbar glyphs use `TemplateImage` roles. No
  framework raster asset is duplicated in Lotus.
* File > Open uses `OpenPanel::run_modal` and a single `StdFsProvider` with
  `std-fs` enabled. `PanelStateStore` is adapted over Lotus's existing
  preference file under an `open-content` key. The result callback
  re-resolves `SessionTarget` before dispatching Load and rejects stale
  targets. The final pin also carries upstream typed Go to Folder and durable
  last-directory persistence; Lotus consumes both without a private path-entry
  implementation.

* The pin was advanced to `8f9677c6d165ab3c8766f38fe0f9b3716672debd`, the
  newest commit inspected across every remote ref (`devel/sil-cocoa-fixture`,
  2026-11-29). It is a direct descendant of the earlier migration target and
  adds typed location entry/completion, responsive file-panel geometry, a
  minimal-scroll focused-column reveal, icon-view geometry repairs and column
  multi-selection parity. The bump needed two small Lotus adaptations:
  `PanelState` is no longer `Copy` (its store adapter clones instead of
  dereferencing), and the acceptance test now exercises three nested columns
  because the old off-screen-column workaround is gone. No Lotus-owned
  duplicate of the new framework features was added.

## Style reference

Rust changes follow the
[Google Rust Style Guide](https://google.github.io/styleguide/rustguide.html).
Lotus's own rules in `AGENTS.md` remain authoritative where they are more
project-specific.
