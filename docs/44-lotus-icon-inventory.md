# Lotus icon inventory (Task 7)

This is the explicit inventory required before deleting anything. It was built
from `rg "Icon::<variant>" crates/desktop/src` plus the enclosing `#[cfg]`
context of each call site. Build codes: **D** = `silvestris-ui` only, **R** =
rollback (`not(feature = "silvestris-ui")`) only, **B** = both builds.

Classification categories:

* **G** — generic command role already in Silvestris.
* **F** — generic file/object role already in Silvestris.
* **D** — Lotus/debugger domain concept with no honest Silvestris equivalent.
* **X** — dead or rollback-only use.

Paths are relative to `crates/desktop/src/`: `icons.rs` (ICONS), `inspection.rs`
(INS), `lotus_window.rs` (LW), `lotus_window/shared_navigation.rs` (NAV),
`settings_window.rs` (SET). `Panel::icon()` is consumed at LW:3383, LW:4127
and LW:4407, all under `#[cfg(not(feature = "silvestris-ui"))]`.

## Per-variant inventory

| Variant | Call sites (build, purpose) | Class |
| --- | --- | --- |
| `Cpu` | INS:229 (B, panel icon); LW:3737 (D, split-tile inspect) | D |
| `Threads` | INS:230 (B, panel icon) | D |
| `Breakpoints` | INS:231, INS:244 (B/D, panel + GDB icon) | D |
| `Memory` | INS:232 (B, panel icon) | D |
| `Settings` | INS:233 (B, settings *panel*, not the app Settings command) | D |
| `Ipc` | INS:234 (B, panel icon) | D |
| `Logs` | INS:235 (B, panel icon) | D |
| `Gpu` | INS:236 (B, panel icon) | D |
| `Audio` | INS:237 (B, panel icon) | D |
| `Snapshots` | INS:238 (B, saved-states panel icon) | D |
| `Timeline` | INS:239 (B, panel icon) | D |
| `Result` | INS:240, INS:242, INS:245 (B/D, result/commands/builds icon) | D |
| `More` | LW:2782 (R, legacy toolbar overflow); LW:4141 (R, legacy rail); LW:4460 (B, inspector utilities) | X |
| `ChevronLeft` | SET:815 (R); LW:1532 (B, runtime-disabled in default); LW:4239 (R) | X |
| `ChevronRight` | SET:816 (R); LW:1616 (R); LW:4239 (R) | X |
| `ChevronUp` | SET:836 (R); LW:5366 (R) | X |
| `ChevronDown` | SET:835 (R); LW:5364 (R) | X |
| `Play` | NAV:256 (D, source row start — now a typed domain glyph); LW:2315, LW:3415, LW:4181 (R) | D |
| `Pause` | LW:3415, LW:4181 (R) | X |
| `Step` | LW:2771, LW:3434, LW:4196 (R) | X |
| `Reset` | LW:2800 (R); SET:915 (R) | X |
| `Load` | LW:2817 (R) | X |
| `Stop` | LW:2838 (R) | X |
| `Zoom` | LW:2863 (R) | X |
| `Stacked` | LW:228 (B, screen-layout icon); LW:3680 (D when split) | D |
| `SideBySide` | LW:229 (B, screen-layout icon); NAV:292 (D, tile row — now a typed domain glyph); LW:2192, LW:2875, LW:3680 (R/D) | D |
| `Plus` | NAV:279 (D, source row fork — migrated to typed `Add`); LW:1555, LW:2158 (R) | X |
| `Close` | NAV:309 (D, source row stop — migrated to typed `Stop`); LW:2206, LW:3449, LW:3761, LW:5291 (R/B) | X |
| `Gear` | NAV:249, NAV:272 (D, card/session settings); LW:1717, LW:2178, LW:2302 (R) | D |

No Lotus `Icon` variant maps to the file/object (**F**) family: objects in the
Open panel use upstream `FileArtwork`, not this enum.

## Decisions applied

1. The main toolbar already uses typed `TemplateImage` roles (`Sidebar`,
   `Action`, `Inspector`) in the 19 px template slot. No 32 px `PictorialImage`
   or `DualThemeArtwork` is placed in that slot; full-colour Aqua artwork
   stays in the settings-category and file-object families.
2. The source-list row actions on the migrated `SourceList` surface now go
   through `crate::command_glyph::CommandGlyph`: generic roles resolve to
   `TemplateImage::Add`/`TemplateImage::Stop` in Aqua and
   `GeistCommandIcon::Add`/`GeistCommandIcon::Stop` in Geist. Card settings,
   primary start and side-by-side tiling have no honest small monochrome
   framework role, so they remain typed Lotus domain glyphs (`Domain`).
3. The remaining default-build `Icon` call sites are Lotus-owned controls —
   debugger panel icons, split-tile headers, inspector utilities and the error
   banner — not migrated Silvestris surfaces. They are kept, per the plan,
   until a framework role names the same domain concept honestly.
4. The 21 rollback-only variants (Chevron*, Pause, Step, Reset, Load, Stop,
   Zoom, Plus, Close, More and the panel icons whose only renderers are
   rollback-only) are **kept**: "Do not delete rollback-only assets while the
   rollback feature is still part of the build." `Plus` and `Close` became
   rollback-only after the row-action migration and are likewise retained.
5. No generic variant was deleted merely because a visually similar framework
   role exists (for example CPU → monitor or debugger → settings).

## Verification

* `command_glyph.rs` tests paint every generic role plus a domain silhouette
  in both theme families.
* `shared_toolbar.rs::toolbar_artwork_matrix_covers_all_themes_and_states`
  checks every command item mounts in Aqua Light, Aqua Dark, Geist Light and
  Geist Dark, that the disabled Open command stays inert, and that the Sidebar
  toggle's checked state changes. The framework owns the 19 px template glyph
  and external label of each item, so those are verified by the item selectors
  and descriptor state rather than copied into Lotus.
* `package_silvestris.py` verifies the pinned checkout contains the Aqua raster
  masters and stages their provenance and licence notices; no Silvestris art
  asset is copied into Lotus's `assets/`.
