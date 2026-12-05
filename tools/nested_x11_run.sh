#!/usr/bin/env bash
# Run a command against a private headless X11 display.
#
#   tools/nested_x11_run.sh python tools/capture_toolbar_interactions_linux.py out \
#       target/debug/lotus-desktop
#
# Starts a headless mutter with its own Xwayland, points DISPLAY and XAUTHORITY
# at it, and removes the compositor on exit. Used for live window captures that
# must not touch the person's session.
set -euo pipefail
command=("$@")
[ ${#command[@]} -gt 0 ] || { echo "usage: $0 <command...>" >&2; exit 2; }

log=$(mktemp "${TMPDIR:-/tmp}/nested-x11.XXXXXX.log")
wayland=nested-x11-$$
# Mutter writes a fresh MIT-MAGIC-COOKIE file per Xwayland. Remember the files
# that already exist so the compositor's own auth file can be told apart from
# the person's session files.
runtime=${XDG_RUNTIME_DIR:-/run/user/$(id -u)}
auth_before=$(ls "$runtime"/.mutter-Xwaylandauth.* 2>/dev/null || true)
mutter --wayland --headless --virtual-monitor 1600x1200 \
  --wayland-display="$wayland" >"$log" 2>&1 &
mutter_pid=$!

cleanup() {
  kill "$mutter_pid" 2>/dev/null || true
  wait "$mutter_pid" 2>/dev/null || true
  rm -f "$log"
}
trap cleanup EXIT

number=
for _ in $(seq 1 100); do
  number=$(sed -n 's/.*Using public X11 display :\([0-9][0-9]*\).*/\1/p' "$log" | head -1)
  [ -n "$number" ] && break
  sleep 0.1
done
[ -n "$number" ] || { echo "mutter did not publish an X11 display" >&2; exit 1; }

auth=
for _ in $(seq 1 100); do
  for candidate in "$runtime"/.mutter-Xwaylandauth.*; do
    [ -r "$candidate" ] || continue
    case $'\n'"$auth_before"$'\n' in
      *$'\n'"$candidate"$'\n'*) continue ;;
    esac
    auth=$candidate
    break
  done
  [ -n "$auth" ] && break
  sleep 0.1
done
[ -n "$auth" ] || { echo "Xwayland :$number has no readable auth file" >&2; exit 1; }

export DISPLAY=":$number"
export XAUTHORITY="$auth"
export GPUI_X11_SCALE_FACTOR=1
unset WAYLAND_DISPLAY
"${command[@]}"
