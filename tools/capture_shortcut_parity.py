"""Confirm keyboard/menu parity in a real LOTUS desktop window (Windows).

Usage: python tools/capture_shortcut_parity.py <out-dir> [exe] [worker]

Uses the same real-key mechanism as tests/test_settings_window.py:
`--mcp-stdio` keeps the window in the launcher process, an ALT tap permits
SetForegroundWindow, and keybd_event sends real keys. GPUI reads modifiers from
GetKeyState, so the chord reaches the app exactly as a person's keypress would.
Each effect is checked against the authoritative preference file (or the real
Settings window title), not a screenshot guess, and each state is captured.

Shortcuts verified (shared_commands.rs): secondary-i toggles Inspector,
secondary-b toggles Sidebar, secondary-, opens Settings. On Windows `secondary`
is Ctrl.
"""
import ctypes
import ctypes.wintypes as wt
import json
import os
import pathlib
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
sys.path.insert(0, str(ROOT / "tools"))
import desktop_shots as shots
import mcp_client

user32 = ctypes.windll.user32
SETTINGS = "lotus settings"


def key(vk, up=False):
    user32.keybd_event(vk, 0, 2 if up else 0, 0)


def foreground(hwnd):
    key(0x12)  # VK_MENU
    user32.SetForegroundWindow(hwnd)
    key(0x12, True)
    time.sleep(0.3)
    if user32.GetForegroundWindow() != hwnd:
        raise RuntimeError(
            "LOTUS window is not foreground; refusing to inject a keystroke")


def chord(hwnd, base, modifier=0x11, allow_new_window=False):
    """Send a real chord. VK_CONTROL is the modifier by default."""
    if not user32.IsWindowVisible(hwnd):
        raise RuntimeError("LOTUS window is not visible")
    foreground(hwnd)
    key(modifier)
    key(base)
    key(base, True)
    key(modifier, True)
    time.sleep(0.6)
    # Ctrl+, opens Settings, which takes foreground by design. Every other
    # chord must leave the targeted window in front; otherwise the keystroke
    # reached the wrong window and the result cannot be trusted.
    if not allow_new_window and user32.GetForegroundWindow() != hwnd:
        raise RuntimeError(
            "foreground changed during the chord; result is unreliable")


def windows(pid):
    found = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def each(hwnd, _):
        owner = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(owner))
        if owner.value == pid and user32.IsWindowVisible(hwnd):
            title = ctypes.create_unicode_buffer(256)
            user32.GetWindowTextW(hwnd, title, 256)
            found.append((hwnd, title.value.casefold()))
        return True

    user32.EnumWindows(each, 0)
    return found


def until(what, check, seconds=8):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if check():
            return
        time.sleep(0.1)
    raise AssertionError(what)


def capture(hwnd, path):
    shots.capture(hwnd, str(path))


def prefs(path):
    return json.loads(pathlib.Path(path).read_text())


def main():
    out = pathlib.Path(sys.argv[1])
    exe_arg = sys.argv[2] if len(sys.argv) > 2 else (
        "target/debug/lotus-desktop.exe")
    worker_arg = sys.argv[3] if len(sys.argv) > 3 else (
        "target/debug/lotus-mock-native.exe")
    exe = str(pathlib.Path(exe_arg).resolve())
    worker = str(pathlib.Path(worker_arg).resolve())
    out.mkdir(parents=True, exist_ok=True)
    config = out / "host.json"
    config.write_text(json.dumps({
        "worker": worker,
        "storage_root": str(out / "storage"),
        "allow_control": True,
    }))
    preferences = out / "shortcut-desktop.json"
    preferences.write_text(json.dumps({
        "silvestris": {
            "schema_version": 1,
            "theme_family": "Aqua",
            "appearance": "Light",
        },
        "sessions_open": True,
        "sessions_width": 300.0,
        "inspector_open": False,
        "inspector_width": 420.0,
    }))
    os.environ["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
    client = mcp_client.Client(
        exe, config, out / "shortcut-transcript.jsonl",
        arguments=("--mcp-stdio",))
    report = {}
    try:
        pid = client.process.pid
        until("main window",
              lambda: any(t != SETTINGS for _, t in windows(pid)), 12)
        main_hwnd = next(h for h, t in windows(pid) if t != SETTINGS)
        # Ctrl+I opens the Inspector and persists the preference.
        before = prefs(preferences)
        chord(main_hwnd, 0x49)  # I
        until("Ctrl+I inspector",
              lambda: prefs(preferences).get("inspector_open") is True)
        capture(main_hwnd, out / "ctrl-i-inspector.png")
        report["ctrl-i"] = {
            "before": before.get("inspector_open"),
            "after": prefs(preferences).get("inspector_open"),
        }
        # Ctrl+B closes the Sessions sidebar via the toggle command.
        chord(main_hwnd, 0x42)  # B
        until("Ctrl+B sidebar",
              lambda: prefs(preferences).get("sessions_open") is False)
        capture(main_hwnd, out / "ctrl-b-sidebar.png")
        report["ctrl-b"] = {
            "before": True,
            "after": prefs(preferences).get("sessions_open"),
        }
        # Ctrl+, opens the real Settings window; foreground changes by design.
        before_windows = [t for _, t in windows(pid)]
        chord(main_hwnd, 0xBC, allow_new_window=True)  # OEM_COMMA
        until("Ctrl+, Settings window",
              lambda: any(t == SETTINGS for _, t in windows(pid)))
        after_windows = [t for _, t in windows(pid)]
        capture(main_hwnd, out / "ctrl-comma-settings.png")
        report["ctrl-comma"] = {
            "before": before_windows,
            "after": after_windows,
        }
        assert SETTINGS in after_windows, report["ctrl-comma"]
        print(json.dumps(report, indent=2), flush=True)
    finally:
        if client.process.poll() is None:
            client.process.kill()
    (out / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
