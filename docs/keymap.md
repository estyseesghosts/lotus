# Lotus keyboard shortcuts

Generated from the command registry, the reserved keys, and the default
guest layout by `keymap::help_rows`. Do not edit between the markers;
regenerate with `UPDATE_GOLDENS=1 cargo test -p lotus-desktop generated_keymap_doc_matches`.
The contract behind this table is `docs/keymap-spec.md` (R1–R9).

<!-- generated:start -->
## Window commands

| Chord | Action |
| --- | --- |
| `.` | Step One Frame |
| `ctrl-1` | CPU |
| `ctrl-2` | Breakpoints |
| `ctrl-3` | Threads |
| `ctrl-4` | Memory |
| `ctrl-5` | GPU |
| `ctrl-6` | Logs |
| `ctrl-7` | Snapshots |
| `ctrl-[` | Result |
| `ctrl-]` | Breakpoints |
| `ctrl-shift-d` | Equalize Split |
| `ctrl-shift-down` | Grow Split |
| `ctrl-shift-h` | Columns |
| `ctrl-shift-left` | Shrink Split |
| `ctrl-shift-r` | Swap Tiles |
| `ctrl-shift-right` | Grow Split |
| `ctrl-shift-up` | Shrink Split |
| `ctrl-shift-v` | Rows |
| `ctrl-shift-w` | Untile Unfocused |
| `escape` | Close Settings |
| `escape` | Focus Console |
| `secondary-,` | Settings |
| `secondary--` | Decrease Interface Size |
| `secondary-0` | Actual Interface Size |
| `secondary-=` | Increase Interface Size |
| `secondary-b` | Sidebar |
| `secondary-i` | Inspector |
| `secondary-o` | Open |
| `shift-tab` | Previous Control |
| `space` | Run |
| `tab` | Next Control |
## Reserved keys

| Chord | Action |
| --- | --- |
| `space` | run/pause |
| `.` | step one frame |
| `tab` | moves focus |
| `escape` | closes menus and refocuses the screen |
| `shift` | modifier |
| `control` | modifier |
| `alt` | modifier |
| `platform` | modifier |
| `function` | modifier |
## Guest keys (default layout)

| Chord | Action |
| --- | --- |
| `a` | x |
| `backspace` | select |
| `down` | down |
| `enter` | start |
| `left` | left |
| `q` | l |
| `right` | right |
| `s` | y |
| `up` | up |
| `w` | r |
| `x` | b |
| `z` | a |
<!-- generated:end -->

## Changed shortcuts

Behaviour changes from the Phase D keyboard migration, recorded here so
the generated table stays honest about what moved:

| Change | Before | After |
| --- | --- | --- |
| Escape in a Settings text field | Closed the Settings window (raw root handler) | The field gets the key; the window stays open (R1). Escape outside a field still closes Settings, via the `settings.close` command |
| Quit in a shared-host window | Hidden `QuitSharedHost` action on `ctrl-shift-q`, fired anywhere | `app.quit` on literal `ctrl-shift-q` in shared-host windows only, outside text fields. Plain `secondary-shift-q` (macOS Log Out) is untouched |
| Escape with a transient menu open in the main window | Escape closed the menu and also refocused the console | The menu closes first; focus stays put. Escape again refocuses the console (Silvestris escape order) |
| Guest keys while a toolbar or sidebar control is focused | Keys still reached the guest | Only the focused console receives guest keys; other focus keeps its keys |
