# Toolbar and sidebar pictogram artwork

Task 05/14 inventory and upstream change ledger. All Silvestris APIs below are
from the exact pin `8f9677c6d165ab3c8766f38fe0f9b3716672debd`.

## Pin move

Lotus moved from `018e4ddc38f9d5dd133332d1f70bb5788c645aa4` to the exact
revision `8f9677c6d165ab3c8766f38fe0f9b3716672debd` on
`estyseesghosts/silvestris` branch `lotus-toolbar-pictograms`. Both
`config/pins.toml`, the two `crates/desktop/Cargo.toml` dependency lines and all
six `Cargo.lock` source lines carry the new rev. GPUI and the Rust toolchain are
unchanged. No branch name or local patch is pinned.

## Upstream change ledger

Each entry is a proven blocker, not a speculative addition. The upstream commit
adds only generic APIs, has focused tests in Silvestris, and all Silvestris tests
pass at that commit.

| Blocker | Evidence at old pin | Narrow generic fix |
| --- | --- | --- |
| Pictorial pop-down | `toolbar.rs:450-465` built `PopDown` with a `MenuModel` and monochrome `ToolbarGlyph` only | `ToolbarItem::pictorial_pop_down` carries `ToolbarPictorial` on the same `PopDown` kind; `render_pop_down` keeps the popup menu, bounds canvas, overflow model and dispatch path |
| No Geist role for Play/Pause/Step/ScreenLayout/Zoom/Debugger | `icons.rs:291-330` had 18 command roles; `ToolbarPictorial::geist_command_icon()` is `None` for built-in pictograms, so Geist fell back to text-only | Six general Lucide 0.468.0 roles added to `GeistCommandIcon` and the generated `geist_pictograms.rs`; generic geometry tests updated |
| No compact-size pictorial element | `PictorialImage::element` fixed 32 px; `ConsumerArtwork::sized_element` private | `PictorialImage::element_at_size(size, state)` reuses `paint` and its raster cache |
| No checkable compact render | `PictorialImage::paint` accepts arbitrary bounds but no public wrapper did | covered by `element_at_size` |
| No accessible name on pictorial pop-down | The new unframed pop-down control had an `id` and `debug_selector` only, unlike `ToolbarIconButton`'s `Role::Button` plus `aria_label` | `render_pop_down` sets `.role(Role::Button).aria_label(label)` on the pictorial control, so Actions stays accessible in both families |

Upstream tests added: pictorial pop-down opens exactly one menu and dispatches
its command in all four themes (`tests/toolbar_artwork.rs`); new roles round-trip
through the generated table (`tests/icons.rs`); compact element mounts in a
sized slot (`tests/icons.rs`).

## Toolbar artwork inventory

| Slot | Aqua (32 px) | Geist (16 px) | Source |
| --- | --- | --- | --- |
| Open | `PictorialImage::Open` | `GeistCommandIcon::Open` | existing pair |
| Run / Pause | `PictorialImage::Play` / `Pause` | `Play` / `Pause` | new Geist roles |
| Stop | `PictorialImage::Stop` | `Stop` | existing pair |
| Step | `PictorialImage::FastForward` (explicit user choice) | `StepForward` | new Geist role |
| Screens | Lotus `pictograms/screens.svg` | `ScreenLayout` | Lotus-owned + new Geist role |
| Zoom | Lotus `pictograms/zoom.svg` | `Zoom` | Lotus-owned + new Geist role |
| Sidebar | Lotus `pictograms/sidebar.svg` | `Sidebar` | Lotus-owned + existing role |
| Inspector | `PictorialImage::DocumentInspect` | `Inspector` | existing pair |
| Debugger | `PictorialImage::Inspector` (bug), visibly distinct from Inspector | `Debugger` | new Geist role |
| Actions | `PictorialImage::Wrench`, distinct from the settings cog | `Overflow` | existing pair, pictorial pop-down |
| Settings | `PictorialImage::Preferences` | `Settings` | existing pair |

All pairs go through `DualThemeArtwork`, so Aqua never draws a monochrome
command glyph and Geist never draws a 32 px raster. The Lotus-owned SVGs are
small front-facing pictograms in the same teal/blue family, used only where no
honest built-in artwork exists.

## Four-group layout and overflow contract

The toolbar is four measured groups separated by `ToolbarItem::flexible_space`,
so the leftover width is shared equally and the groups are evenly spaced:

| Group | Slots | Edge | Overflow |
| --- | --- | --- | --- |
| Session | Open, Run/Pause, Stop, Step | far left | never |
| Display | Screens, Zoom | centre left | may hide (priority 192) |
| Panels | Sidebar, Inspector | centre right | may hide first (priority 128) |
| App | Debugger, Actions, Settings | far right | never |

Session and App both hold priority 255, so `fit_toolbar` cannot move either edge
group into overflow at a supported width. Debugger belongs to App: this keeps
the user's exact eleven-item order while making the far-right group the three
commands the user named. Only the two centre groups may hide, as whole groups,
in Panels-then-Display order; hidden groups stay reachable through the labelled
overflow submenu with the same registry dispatch. A group never leaves a lone
child direct, and the overflow control never overlaps a direct item.

## Status artwork derivation

The two amber/red variants are derived from the pinned green master
`power-on.png` (sha256 `ee5ef8abaee20cd8d05eb4fd3a6bac84aaf0848e5bcc625876d72c3df7f2a96b`)
by `scripts/derive_power_states.py`. The script re-hues only pixels whose green
channel exceeds both other channels by 25; it preserves saturation, value,
alpha and every non-emissive pixel. Verified against the master: both outputs
are 256×256, alpha is byte-identical, and exactly 24,816 emissive pixels changed
colour. No silhouette, rotation, highlight position or perspective changed.

| Output | sha256 |
| --- | --- |
| `power-on-amber.png` | `9feb441bf15badb64e725c1b1912422ca130361fd8d850a584b256753f585e01` |
| `power-on-red.png` | `db34f12a4f245b8e1a5dc31d763aeaa153edc02eb435796b873a0b480a6a13c3` |

Mapping: Running -> stock green `PowerOn`; Starting/Idle/Paused -> amber;
Crashed -> red; Stopped and offline cards -> stock `PowerOff`. The textual
badge from `session_detail` remains authoritative in every state; the red X is
only the Stop action, never a status. No animation or per-row timer was added.
