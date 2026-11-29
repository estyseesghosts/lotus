"""Capture the toolbar and sidebar state matrix across all four themes.

Usage: python tools/capture_toolbar_states.py <out-dir> [exe] [mock-worker] [asset]

Reuses `desktop_shots.Desktop`: sessions are created through the same local MCP
surface the person uses, so Run/Pause, stop confirmation and sidebar states are
real window states rather than fabricated screenshots. The mock worker never
emulates a console; it only accepts run/pause/stop, which is enough to exercise
presentation states.

Scenarios per theme:
* playing -- a running session (toolbar shows Pause, sidebar green power)
* paused -- the same session paused (amber power, Run label returns)
* idle -- a created primary with no asset
* stopped-card -- a stopped primary keeps its card (offline power)
* hover-step -- pointer over the Step pictogram
* sidebar-idle-baseline -- pointer parked over empty workspace, for the diff
* sidebar-action-hover -- pointer over the idle row's Create Secondary action
* actions-menu -- the real Actions pop-down
* overflow-menu -- the labelled overflow at minimum width

Crashed and starting rows are covered by `status_artwork_covers_every_session_state_and_offline_cards`
and the pinned power-variant contact sheet; the mock worker cannot enter them,
so no live screenshot is claimed for those two.
"""
import ctypes
import ctypes.wintypes as wt
import json
import pathlib
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import desktop_shots as shots

# On Windows `--mcp` bridges stdio to a separate `--mcp-host` child, so the
# launcher PID owns no window. Desktop.__init__ waits on window_of(pid), which
# therefore never resolves. Resolve the real window by title instead; only one
# desktop is alive at a time because each theme kills the previous host first.
def any_lotus_window(_pid):
    found = []

    def visit(hwnd, _):
        title = ctypes.create_unicode_buffer(64)
        shots.user32.GetWindowTextW(hwnd, title, 64)
        if title.value == "LOTUS" and shots.user32.IsWindowVisible(hwnd):
            found.append(hwnd)
        return True

    shots.user32.EnumWindows(shots.EnumProc(visit), 0)
    return found[0] if found else None


shots.window_of = any_lotus_window


def kill_hosts():
    subprocess.run(["powershell", "-NoProfile", "-Command",
                    "Get-Process -Name lotus-desktop -ErrorAction SilentlyContinue | "
                    "Stop-Process -Force"], check=False, capture_output=True)

ROOT = pathlib.Path(__file__).resolve().parents[1]
THEMES = {
    "aqua-light": ("Aqua", "Light"),
    "aqua-dark": ("Aqua", "Dark"),
    "geist-light": ("Geist", "Light"),
    "geist-dark": ("Geist", "Dark"),
}
TOOLBAR_Y = 26


def main():
    out = pathlib.Path(sys.argv[1])
    exe = str(pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else "target/debug/lotus-desktop.exe").resolve())
    worker = str(pathlib.Path(sys.argv[3] if len(sys.argv) > 3 else "target/debug/lotus-mock-native.exe").resolve())
    asset = str(pathlib.Path(sys.argv[4] if len(sys.argv) > 4 else "runs/bp-goal-fixture/debugger.3dsx").resolve())
    out.mkdir(parents=True, exist_ok=True)
    host = out / "host.json"
    host.write_text(json.dumps({
        "worker": worker, "storage_root": str(out / "storage"), "allow_control": True,
        "assets": {"mock": asset}, "prefer_vulkan": False, "profile": {},
    }))

    def prefs(theme):
        family, appearance = THEMES[theme]
        path = out / f"{theme}-desktop.json"
        path.write_text(json.dumps({
            "silvestris": {"schema_version": 1, "theme_family": family,
                           "appearance": appearance, "inspector_pinned": False},
            "sessions_open": True, "sessions_width": 300.0,
            "inspector_open": False, "inspector_width": 420.0,
        }))
        return path

    report = {}
    for theme in THEMES:
        kill_hosts()
        state_dir = out / theme
        state_dir.mkdir(parents=True, exist_ok=True)
        desktop = shots.Desktop(exe, str(host), prefs(theme))
        try:
            idle = desktop.tool("lotus_create_session", {"kind": "primary", "card": "idle"})["session"]
            running = desktop.tool("lotus_create_session", {"kind": "primary", "card": "dev", "asset": "mock"})["session"]
            desktop.tool("lotus_control", {"session": running, "operation": "run"})
            desktop.tool("lotus_focus_session", {"session": running})
            stopped = desktop.tool("lotus_create_session", {"kind": "primary", "card": "offline"})["session"]
            desktop.tool("lotus_control", {"session": stopped, "operation": "stop"})
            scale = shots.resize(desktop.hwnd, 1280, 880)
            time.sleep(2.5)

            def shot(name):
                _, _, w, h = shots.client_rect(desktop.hwnd)
                shots.capture(desktop.hwnd, str(state_dir / f"{name}.png"))
                return {"file": str(state_dir / f"{name}.png"), "client": [w, h]}

            result = {"playing": shot("playing")}
            desktop.tool("lotus_control", {"session": running, "operation": "pause"})
            time.sleep(0.8)
            result["paused"] = shot("paused")
            desktop.tool("lotus_focus_session", {"session": idle})
            time.sleep(0.5)
            result["idle"] = shot("idle")
            # A stopped session handle is retired; focus the live idle session
            # while the offline card remains visible in the source list.
            desktop.tool("lotus_focus_session", {"session": idle})
            time.sleep(0.5)
            result["stopped-card"] = shot("stopped-card")
            # Hover a pictogram without clicking; leave the pointer in place.
            shots.post_mouse(desktop.hwnd, shots.WM_MOUSEMOVE,
                             round(107 * scale), round(TOOLBAR_Y * scale), 0)
            time.sleep(0.8)
            result["hover-step"] = shot("hover-step")
            # Shared SourceList row layout at 1280 logical px: rows at y 138,
            # 158 and 178; the idle row's Create Secondary plus sits at x 256.
            # Park the pointer off the list first so the baseline has no row or
            # action hover, then hover only that one action. Both captures use
            # the same static idle session, so their diff isolates hover.
            shots.post_mouse(desktop.hwnd, shots.WM_MOUSEMOVE,
                             round(600 * scale), round(400 * scale), 0)
            time.sleep(0.6)
            result["sidebar-idle-baseline"] = shot("sidebar-idle-baseline")
            shots.post_mouse(desktop.hwnd, shots.WM_MOUSEMOVE,
                             round(256 * scale), round(158 * scale), 0)
            time.sleep(0.8)
            result["sidebar-action-hover"] = shot("sidebar-action-hover")
            shots.post_mouse(desktop.hwnd, shots.WM_MOUSEMOVE, 300, 300, 0)
            time.sleep(0.4)
            # Capture overflow first, on a window that has not just dismissed
            # another menu. The chevron is the last toolbar item at ~x 708,
            # y 46 when the window is 720 logical px wide.
            shots.resize(desktop.hwnd, 720, 560)
            time.sleep(1.2)
            x, y = round(708 * scale), round(46 * scale)
            shots.post_mouse(desktop.hwnd, shots.WM_MOUSEMOVE, x, y, 0)
            time.sleep(0.3)
            shots.post_mouse(desktop.hwnd, shots.WM_LBUTTONDOWN, x, y, shots.MK_LBUTTON)
            time.sleep(0.2)
            shots.post_mouse(desktop.hwnd, shots.WM_LBUTTONUP, x, y, 0)
            time.sleep(1.0)
            result["overflow-menu"] = shot("overflow-menu")
            # Return to 1280 px, where Actions sits in the far-right App
            # group. Dismiss by clicking empty workspace so the second click
            # cannot select a menu item.
            shots.resize(desktop.hwnd, 1280, 880)
            time.sleep(1.0)
            shots.act(desktop.hwnd, scale, ("click", 1180, TOOLBAR_Y))
            result["actions-menu"] = shot("actions-menu")
            shots.act(desktop.hwnd, scale, ("click", 700, 400))
            report[theme] = result
            print(theme, list(result), flush=True)
        finally:
            desktop.close()
    (out / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
