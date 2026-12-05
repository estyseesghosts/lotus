"""Capture live toolbar interactions on an X11 display.

Usage: python tools/capture_toolbar_interactions_linux.py <output-dir> [exe]
       [fixture]

The capture records, per theme, an open Actions pop-down at 1280x880 and the
labelled overflow at 720x560, then drives one Aqua window through the live
states the phase 1 report needs: a running mock session, Run -> Pause, the Stop
confirmation with Cancel, Debugger Commands, and the Actions pop-down with a
session selected. Input is a real XTest pointer press at client-relative
coordinates measured from the pinned theme layout; each menu or state change is
verified by a pixel diff before the file is kept.

Keyboard chords are not synthesised. Xwayland does not deliver XTest or
SendEvent key events to the GPUI window on a nested headless mutter, and X11
focus does not move the Wayland seat's keyboard focus, so a successful capture
would not prove live key delivery. Ctrl+B, Ctrl+I and Ctrl+, are covered by
`global_shortcuts_toggle_saved_panes_and_open_one_settings_window`.

Requires an X11 display with ImageMagick `import` and `xprop`. Use
`tools/nested_x11_run.sh` to create a private headless display. The mock
session needs `lotus-mock-native`; the host.json is rewritten beside the
output to point at that worker and an isolated storage root.
"""
import ctypes
import ctypes.util
import json
import os
import pathlib
import subprocess
import sys
import time

import PIL.Image
import PIL.ImageChops

X11 = ctypes.CDLL(ctypes.util.find_library("X11"))
XTST = ctypes.CDLL(ctypes.util.find_library("Xtst"))
X11.XOpenDisplay.restype = ctypes.c_void_p
X11.XOpenDisplay.argtypes = [ctypes.c_char_p]
X11.XDefaultRootWindow.restype = ctypes.c_ulong
X11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
X11.XTranslateCoordinates.restype = ctypes.c_int
X11.XTranslateCoordinates.argtypes = [
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.c_ulong,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.POINTER(ctypes.c_int),
    ctypes.POINTER(ctypes.c_int),
    ctypes.POINTER(ctypes.c_ulong),
]
X11.XWarpPointer.argtypes = [
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.c_ulong,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_uint,
    ctypes.c_uint,
    ctypes.c_int,
    ctypes.c_int,
]
X11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
X11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
X11.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
X11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
XTST.XTestFakeButtonEvent.argtypes = [
    ctypes.c_void_p,
    ctypes.c_uint,
    ctypes.c_int,
    ctypes.c_ulong,
]

THEMES = ("aqua-light", "aqua-dark", "geist-light", "geist-dark")
WIDE = (1280, 880)
NARROW = (720, 560)
TOOLBAR_Y = 60
# Client-relative control centres at unit scale, measured from the pinned
# layout. The app group is right-anchored, so these move with the window width;
# every entry is used only at the size it was measured at.
AQUA = {
    "run": (113, TOOLBAR_Y),
    "stop": (171, TOOLBAR_Y),
    "sidebar": (741, TOOLBAR_Y),
    "inspector": (833, TOOLBAR_Y),
    "debugger": (1066, TOOLBAR_Y),
    "actions": (1150, TOOLBAR_Y),
    "card_power": (274, 165),
    "load": (729, 487),
    "demo": (766, 514),
    "cancel": (1222, 88),
    "overflow": (686, 65),
}
GEIST = {"actions": (1131, 74), "overflow": (681, 74)}


def display() -> ctypes.c_void_p:
    handle = X11.XOpenDisplay(None)
    if not handle:
        raise RuntimeError("cannot open $DISPLAY")
    return handle


def client_windows() -> list[str]:
    output = subprocess.check_output(
        ["xprop", "-root", "-notype", "_NET_CLIENT_LIST"], text=True, timeout=20
    )
    tail = output.split("window id #", 1)[-1]
    return [item.strip() for item in tail.replace(",", " ").split() if item.strip()]


def window_pid(window: str) -> int:
    output = subprocess.check_output(
        ["xprop", "-id", window, "-notype", "_NET_WM_PID"], text=True, timeout=20
    )
    return int(output.rsplit("=", 1)[-1].strip())


def wait_window(before: set[str], pid: int | None = None, timeout: float = 20.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for window in client_windows():
            if window in before:
                continue
            if pid is None or window_pid(window) == pid:
                return window
        time.sleep(0.2)
    raise RuntimeError("no LOTUS window appeared")


def resize(window: str, size: tuple[int, int]) -> None:
    handle = display()
    X11.XResizeWindow(handle, int(window, 16), size[0], size[1])
    X11.XSync(handle, 0)
    time.sleep(1.0)


def capture(window: str, path: pathlib.Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(
        ["import", "-window", window, str(path)], check=True, timeout=30
    )


def click(window: str, point: tuple[int, int]) -> None:
    handle = display()
    root = X11.XDefaultRootWindow(handle)
    X11.XRaiseWindow(handle, int(window, 16))
    X11.XSetInputFocus(handle, int(window, 16), 2, 0)
    X11.XSync(handle, 0)
    time.sleep(0.2)
    origin_x = ctypes.c_int()
    origin_y = ctypes.c_int()
    child = ctypes.c_ulong()
    if not X11.XTranslateCoordinates(
        handle,
        int(window, 16),
        root,
        0,
        0,
        ctypes.byref(origin_x),
        ctypes.byref(origin_y),
        ctypes.byref(child),
    ):
        raise RuntimeError(f"cannot translate {window}")
    X11.XWarpPointer(
        handle, 0, root, 0, 0, 0, 0, origin_x.value + point[0], origin_y.value + point[1]
    )
    X11.XSync(handle, 0)
    time.sleep(0.2)
    XTST.XTestFakeButtonEvent(handle, 1, 1, 0)
    X11.XSync(handle, 0)
    time.sleep(0.1)
    XTST.XTestFakeButtonEvent(handle, 1, 0, 0)
    X11.XSync(handle, 0)
    time.sleep(0.8)


def changed(before: pathlib.Path, after: pathlib.Path, box: tuple[int, int, int, int]) -> int:
    old = PIL.Image.open(before).convert("RGB").crop(box)
    new = PIL.Image.open(after).convert("RGB").crop(box)
    if old.size != new.size:
        return old.size[0] * old.size[1]
    difference = PIL.ImageChops.difference(old, new)
    return sum(1 for pixel in difference.getdata() if pixel != (0, 0, 0))


def require_change(
    before: pathlib.Path,
    after: pathlib.Path,
    box: tuple[int, int, int, int],
    minimum: int,
    label: str,
) -> None:
    count = changed(before, after, box)
    if count < minimum:
        raise RuntimeError(f"{label}: only {count} changed pixels; input did not land")


def launch(
    executable: pathlib.Path, theme: str, preferences: pathlib.Path, config: pathlib.Path | None
) -> tuple[subprocess.Popen, str]:
    environment = dict(os.environ)
    environment.pop("WAYLAND_DISPLAY", None)
    environment["GPUI_X11_SCALE_FACTOR"] = "1"
    environment["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
    command = [str(executable)]
    if config is not None:
        command.append(str(config))
    command.extend(["--theme", theme])
    before = set(client_windows())
    process = subprocess.Popen(
        command,
        cwd=executable.parents[2],
        env=environment,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    return process, wait_window(before, process.pid)


def stop(process: subprocess.Popen) -> None:
    process.terminate()
    try:
        process.wait(timeout=8)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
    time.sleep(0.5)


def prepare_host(root: pathlib.Path, worker: pathlib.Path, fixture: pathlib.Path) -> pathlib.Path:
    storage = root / "storage"
    storage.mkdir(parents=True, exist_ok=True)
    config = root / "host.json"
    config.write_text(
        json.dumps(
            {
                "worker": str(worker),
                "storage_root": str(storage),
                "assets": {"demo": str(fixture)},
                "allow_control": True,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )
    return config


def seed_card(root: pathlib.Path, executable: pathlib.Path, config: pathlib.Path) -> None:
    """Create the persistent card the UI starts, without opening a window."""
    sys.path.insert(0, str(pathlib.Path(__file__).resolve().parents[1] / "tests"))
    from mcp_client import Client

    client = Client(
        executable,
        config,
        root / "seed-card.jsonl",
        arguments=("--mcp-stdio",),
        stderr_path=root / "seed-card.stderr",
    )
    try:
        client.tool(
            "lotus_create_session",
            {"kind": "primary", "card": "capture", "asset": "demo"},
        )
    finally:
        client.process.terminate()
        try:
            client.process.wait(timeout=8)
        except subprocess.TimeoutExpired:
            client.process.kill()
            client.process.wait()


def capture_theme_menus(
    output: pathlib.Path, executable: pathlib.Path, theme: str
) -> dict[str, str]:
    controls = GEIST if theme.startswith("geist") else AQUA
    preferences = output / f"{theme}-desktop.json"
    process, window = launch(executable, theme, preferences, None)
    try:
        resize(window, WIDE)
        base = output / "interactions" / theme / "wide.png"
        capture(window, base)
        click(window, controls["actions"])
        actions = output / "interactions" / theme / "actions-menu.png"
        capture(window, actions)
        require_change(
            base,
            actions,
            (WIDE[0] - 340, 80, WIDE[0] - 1, 360),
            500,
            f"{theme} Actions menu at 1280",
        )
        click(window, (WIDE[0] // 2, 400))

        resize(window, NARROW)
        base = output / "interactions" / theme / "narrow.png"
        capture(window, base)
        click(window, controls["overflow"])
        overflow = output / "interactions" / theme / "overflow-menu.png"
        capture(window, overflow)
        require_change(
            base,
            overflow,
            (NARROW[0] - 160, 45, NARROW[0] - 1, 170),
            300,
            f"{theme} overflow menu at 720",
        )
    finally:
        stop(process)
    return {"actions": str(actions), "overflow": str(overflow)}


def capture_session_states(
    output: pathlib.Path, executable: pathlib.Path, config: pathlib.Path
) -> dict[str, str]:
    preferences = output / "aqua-light-session-desktop.json"
    process, window = launch(executable, "aqua-light", preferences, config)
    session = output / "interactions" / "session"
    try:
        resize(window, WIDE)
        click(window, AQUA["card_power"])
        time.sleep(1.5)
        click(window, AQUA["load"])
        click(window, AQUA["demo"])
        time.sleep(3.0)
        playing = session / "playing.png"
        capture(window, playing)

        click(window, AQUA["run"])
        paused = session / "paused.png"
        capture(window, paused)
        require_change(playing, paused, (30, 30, 260, 90), 300, "Run -> Pause")

        click(window, AQUA["run"])
        running = session / "running.png"
        capture(window, running)
        require_change(paused, running, (30, 30, 260, 90), 300, "Pause -> Run")

        click(window, AQUA["stop"])
        confirmation = session / "stop-confirmation.png"
        capture(window, confirmation)
        require_change(
            running,
            confirmation,
            (640, 0, WIDE[0] - 1, 140),
            2000,
            "Stop confirmation sheet",
        )
        click(window, AQUA["cancel"])
        cancelled = session / "stop-cancelled.png"
        capture(window, cancelled)
        require_change(
            confirmation,
            cancelled,
            (640, 0, WIDE[0] - 1, 140),
            2000,
            "Stop cancellation",
        )

        click(window, AQUA["inspector"])
        time.sleep(1.0)
        click(window, AQUA["debugger"])
        time.sleep(1.5)
        debugger = session / "debugger-commands.png"
        capture(window, debugger)
        require_change(
            cancelled,
            debugger,
            (WIDE[0] - 440, 90, WIDE[0] - 1, 700),
            2000,
            "Debugger Commands panel",
        )

        click(window, AQUA["actions"])
        actions = session / "actions-menu-session.png"
        capture(window, actions)
        require_change(
            debugger,
            actions,
            (WIDE[0] - 340, 80, WIDE[0] - 1, 360),
            500,
            "Actions menu with a session",
        )
    finally:
        stop(process)
    return {
        "playing": str(playing),
        "paused": str(paused),
        "running": str(running),
        "stop_confirmation": str(confirmation),
        "stop_cancelled": str(cancelled),
        "debugger_commands": str(debugger),
        "actions_menu": str(actions),
    }


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    output = pathlib.Path(sys.argv[1]).resolve()
    root = pathlib.Path(__file__).resolve().parents[1]
    executable = pathlib.Path(
        sys.argv[2] if len(sys.argv) > 2 else root / "target/debug/lotus-desktop"
    ).resolve()
    fixture = pathlib.Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else None
    output.mkdir(parents=True, exist_ok=True)

    report: dict[str, object] = {}
    for theme in THEMES:
        report[theme] = capture_theme_menus(output, executable, theme)

    worker = executable.parent / "lotus-mock-native"
    if fixture is not None and fixture.is_file() and worker.is_file():
        prepare_host(output, worker, fixture)
        seed_card(output, executable, output / "host.json")
        report["session"] = capture_session_states(output, executable, output / "host.json")
    else:
        report["session"] = "skipped: pass a fixture; worker must sit beside the executable"

    (output / "interactions" / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
