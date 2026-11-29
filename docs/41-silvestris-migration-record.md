# Silvestris migration record

This migration moves Lotus from its patched `vendor/silvestris` snapshot to one
clean, exact Silvestris source revision. It follows
[the migration plan](lotus-silvestris-migration-plan.md), whose tasks are
executed in order and committed separately.

## Exact revisions

* Lotus baseline: `bfdf8576f81abf1b035fdd72bb194d7f1d8ade50` (`main`, inspected
  2026-11-28 America/Toronto).
* Silvestris target: `7085bc9ad1ac6b891f7fadeabbe98d2b317bdaa0`.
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

## Style reference

Rust changes follow the
[Google Rust Style Guide](https://google.github.io/styleguide/rustguide.html).
Lotus's own rules in `AGENTS.md` remain authoritative where they are more
project-specific.
