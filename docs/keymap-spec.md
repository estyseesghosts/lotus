# Keymap specification

The keyboard contract for the LOTUS desktop window. The conformance tests
in `crates/desktop/src/keymap.rs` enforce these rules; `docs/keymap.md`
(the generated shortcut list) is derived from the same registry.

## Rules

- **R1.** Every application shortcut is a registry command with a stable
  `CommandId`. Command IDs that embed a session target
  (`session.run.<len>:<id>:<created>:<epoch>`) are never bound to keys.
- **R2.** There are exactly three key contexts:
  - `LotusMain` — the window root;
  - `LotusConsole` — on each console's focus element;
  - `LotusSettings` — the Settings root.

  The context strings are `pub(crate) const`s (`MAIN`, `CONSOLE`,
  `SETTINGS`) in `crates/desktop/src/keymap.rs`. No other file contains
  them as literals.
- **R3.** A chord bound in `LotusMain` has a `ctrl`, `alt`, `secondary`
  or `platform` modifier, or is one of `escape`, `tab`, `shift-tab` or
  `f1`–`f12`. `LotusMain` is an ancestor of `LotusConsole`, so a bare
  key bound there would steal guest input.
- **R4.** Bare keys are bound only in `LotusConsole`, and only keys
  listed in `lotus_input::layout::RESERVED_KEYS`.
- **R5.** Standard commands use the Silvestris IDs from
  `silvestris::standard_menus::ids` (`app.preferences`, `app.quit`,
  `file.open`, `window.minimize`, `window.zoom`), via the constants,
  not string literals.
- **R6.** A second chord for the same command is an *alias*. Aliases are
  declared only in `keymap.rs` and are bound with `KeyBinding::load` to
  the same `InvokeCommand { id }` under the same context predicate.
- **R7.** A failed install is a programming bug. `keymap::install`
  returns `Result<(), KeymapError>`, and the caller `expect`s it with a
  context string. A unit test runs `install` against the full registry,
  so a conflict is caught before it can ship.
- **R8.** Modal sheets block commands through Silvestris `ModalSession`.
  No Lotus code checks "is a confirmation open" before handling a key
  or command.

  Scope decision: confirmation sheets use a **document** scope
  (`ModalScope::Document` via `sheet::Sheet::new` +
  `ModalSession::new`), so the separate Settings window stays usable
  while a Stop confirmation is open in the main window. `begin_sheet`'s
  application scope would block every window.
- **R9.** The keyboard help menu and `docs/keymap.md` are generated
  from the registry, `RESERVED_KEYS` and the default guest layout. No
  hand-written shortcut list exists.

## Changed shortcuts

Behaviour changes relative to the pre-D keyboard handling are recorded
in `docs/keymap.md`'s changed-shortcuts table (added in D6): notably,
Escape inside a Settings text field no longer closes the Settings
window (text clients receive keys first), and guest keys are forwarded
only while a console tile is focused.
