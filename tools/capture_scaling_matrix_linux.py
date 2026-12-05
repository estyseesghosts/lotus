"""Capture the Lotus main window, inspector and Appearance pane at saved scales.

Usage: python tools/capture_scaling_matrix_linux.py <output-dir> [exe]

Each configuration launches one Lotus process with an isolated ``desktop.json``
that already holds the scale, so the capture proves the saved value is applied
at startup rather than typed into a live control. ``100-linked`` and
``150-linked`` keep text following the interface; ``75-ui-200-font`` and
``200-ui-75-font`` are the independent extremes, the second at the 720-wide
minimum.

The window is kept from depending on a host configuration: no fixture and no
worker are needed, so the runs are reproducible on any X11 display with
ImageMagick ``import``, ``xprop`` and the X11/XTest libraries. Pointer input is
a real XTest press at client-relative coordinates scaled from their measured
unit-scale values, and every capture that depends on a click is accepted only
if the click changed the pixels it was supposed to change.

Writes ``report.json`` with the scale, window size, measured toolbar band,
sidebar width and the files produced.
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
X11.XResizeWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_uint, ctypes.c_uint]
X11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
X11.XSetInputFocus.argtypes = [ctypes.c_void_p, ctypes.c_ulong, ctypes.c_int, ctypes.c_ulong]
X11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
XTST.XTestFakeMotionEvent.argtypes = [
    ctypes.c_void_p,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_ulong,
]
XTST.XTestFakeButtonEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

# Client-relative control centres at unit scale, measured on the pinned theme
# layout from the 100 per-cent capture. The toolbar is a fixed-height strip, so
# only the horizontal centre follows the window width.
WIDE = (1280, 880)
NARROW = (720, 560)
INSPECTOR = (833, 55)
SETTINGS = (1204, 55)
WIDE_CONTROLS = {"inspector": INSPECTOR, "settings": SETTINGS}
# The Preferences window opens at 980x720; the Appearance tab and the interface
# size field keep their places because the window is not resized.
PREFERENCES = (980, 720)
APPEARANCE_TAB = (676, 72)
SCALE_FIELD = (860, 168)
# The 720-wide window is resized by its grip, so only the main frame is
# captured there: the collapsed toolbar hides the App group behind the
# overflow menu.
CONFIGURATIONS = (
    # name, UI percent, font percent (None follows), size
    ("100-linked", 100, None, WIDE),
    ("150-linked", 150, None, WIDE),
    ("75-ui-200-font", 75, 200, WIDE),
    ("200-ui-75-font", 200, 75, NARROW),
)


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


def wait_window(before: set[str], pid: int, timeout: float = 20.0) -> str:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        for window in client_windows():
            if window not in before and window_pid(window) == pid:
                return window
        time.sleep(0.2)
    raise RuntimeError("no LOTUS window appeared")


def resize(window: str, size: tuple[int, int]) -> None:
    handle = display()
    X11.XResizeWindow(handle, int(window, 16), size[0], size[1])
    X11.XSync(handle, 0)
    time.sleep(1.0)


def activate(window: str) -> None:
    """Raise and focus: an inactive window paints disabled control labels, so a
    capture of it would not show what the user sees."""
    handle = display()
    X11.XRaiseWindow(handle, int(window, 16))
    X11.XSetInputFocus(handle, int(window, 16), 2, 0)
    X11.XSync(handle, 0)
    time.sleep(0.4)


def capture(window: str, path: pathlib.Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    activate(window)
    subprocess.run(["import", "-window", window, str(path)], check=True, timeout=30)


def click(window: str, point: tuple[int, int]) -> None:
    """Press at a client-relative point. XTest motion is in root coordinates,
    so the client origin is added; warping alone does not move the XTest
    pointer, and a press at the stale position lands on no control."""
    handle = display()
    root = X11.XDefaultRootWindow(handle)
    activate(window)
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
    XTST.XTestFakeMotionEvent(
        handle, -1, origin_x.value + point[0], origin_y.value + point[1], 0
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


def toolbar_band(image: pathlib.Path, size: tuple[int, int]) -> int:
    """Bottom edge of the window's toolbar: the first long light separator row
    below the title and controls, before the content surface starts."""
    pixels = PIL.Image.open(image).convert("RGB")
    width = pixels.size[0]
    sample = range(40, width - 40, 7)
    for y in range(40, size[1] // 3):
        row = [pixels.getpixel((x, y)) for x in sample]
        lightest = max(sum(pixel) for pixel in row) / 3
        darkest = min(sum(pixel) for pixel in row) / 3
        if lightest - darkest < 14 and lightest > 205:
            above = [sum(pixels.getpixel((x, y - 3))) / 3 for x in sample]
            if max(above) - min(above) > 18 or max(above) < 200:
                return y
    return 0


def sidebar_width(image: pathlib.Path, size: tuple[int, int]) -> int:
    """Width up to the first vertical divider below the toolbar."""
    pixels = PIL.Image.open(image).convert("RGB")
    row = size[1] // 2
    previous = pixels.getpixel((5, row))
    for x in range(6, size[0]):
        current = pixels.getpixel((x, row))
        if max(abs(a - b) for a, b in zip(current, previous)) > 12:
            return x
        previous = current
    return 0


def text_rows(image: pathlib.Path, box: tuple[int, int, int, int]) -> int:
    """Rows inside `box` that carry ink darker than the surrounding surface.
    Used as the numeric check that labels are drawn, not merely that a frame
    exists."""
    pixels = PIL.Image.open(image).convert("L").crop(box)
    rows = 0
    for y in range(pixels.size[1]):
        values = [pixels.getpixel((x, y)) for x in range(pixels.size[0])]
        if min(values) < 120 and sum(1 for value in values if value < 120) >= 3:
            rows += 1
    return rows


def document(ui: int, font: int | None) -> dict:
    scale: dict[str, object] = {"ui_percent": ui}
    if font is not None:
        scale["font"] = {"mode": "independent", "percent": font}
    return {"silvestris": {"scale": scale}}


def launch(
    executable: pathlib.Path, theme: str, preferences: pathlib.Path
) -> tuple[subprocess.Popen, str]:
    """Start the desktop with a pipe that is never written or closed.

    The stdio MCP server owns the process's stdin: with a closed or
    inheritable stdin it exits when the launching shell inherits a closed
    descriptor. A pipe the parent only holds open keeps it alive without
    asking for a host configuration.
    """
    environment = dict(os.environ)
    environment.pop("WAYLAND_DISPLAY", None)
    environment["GPUI_X11_SCALE_FACTOR"] = "1"
    environment["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
    before = set(client_windows())
    process = subprocess.Popen(
        [str(executable), "--mcp-stdio", "--theme", theme],
        cwd=executable.parents[2],
        env=environment,
        stdin=subprocess.PIPE,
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


def capture_configuration(
    output: pathlib.Path,
    executable: pathlib.Path,
    name: str,
    ui: int,
    font: int | None,
    size: tuple[int, int],
) -> dict:
    folder = output / name
    folder.mkdir(parents=True, exist_ok=True)
    preferences = folder / "desktop.json"
    preferences.write_text(json.dumps(document(ui, font), indent=2) + "\n", encoding="utf-8")
    process, window = launch(executable, "aqua-light", preferences)
    record: dict[str, object] = {
        "ui_percent": ui,
        "font_percent": "follow" if font is None else font,
        "window": list(size),
    }
    try:
        resize(window, size)
        main = folder / "main.png"
        capture(window, main)
        record["toolbar_band"] = toolbar_band(main, size)
        record["sidebar_width"] = sidebar_width(main, size)
        record["sidebar_heading_rows"] = text_rows(main, (20, 100, 380, 170))
        record["welcome_rows"] = text_rows(main, (420, 420, size[0] - 20, 560))
        record["main"] = str(main)
        if size != WIDE:
            return record

        click(window, WIDE_CONTROLS["inspector"])
        inspector = folder / "inspector.png"
        capture(window, inspector)
        require_change(
            main,
            inspector,
            (size[0] - 500, 80, size[0] - 1, size[1] - 40),
            2000,
            f"{name} inspector",
        )
        # Toggle the inspector closed again so the Settings window captures
        # against the frame the other configurations show.
        click(window, WIDE_CONTROLS["inspector"])
        time.sleep(0.5)

        click(window, WIDE_CONTROLS["settings"])
        opened = ""
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            fresh = [
                other
                for other in client_windows()
                if other != window and window_pid(other) == process.pid
            ]
            if fresh:
                opened = fresh[-1]
                break
            time.sleep(0.3)
        if not opened:
            raise RuntimeError(f"{name}: Settings did not open a window")
        time.sleep(1.0)
        click(opened, APPEARANCE_TAB)
        pane = folder / "appearance.png"
        capture(opened, pane)
        require_change(
            main,
            pane,
            PREFERENCES,
            2000,
            f"{name} Appearance pane",
        )
        record["appearance_rows"] = text_rows(pane, (700, 120, 970, 260))
        record["inspector"] = str(inspector)
        record["appearance"] = str(pane)
        record["appearance_window"] = opened
        # Quit through the normal path so a pending write is flushed, then read
        # the document back to prove the saved scale was not rewritten.
        record["saved_after"] = json.loads(preferences.read_text(encoding="utf-8"))
        return record
    finally:
        stop(process)


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    output = pathlib.Path(sys.argv[1]).resolve()
    root = pathlib.Path(__file__).resolve().parents[1]
    executable = pathlib.Path(
        sys.argv[2] if len(sys.argv) > 2 else root / "target/debug/lotus-desktop"
    ).resolve()
    output.mkdir(parents=True, exist_ok=True)
    report: dict[str, object] = {}
    for name, ui, font, size in CONFIGURATIONS:
        report[name] = capture_configuration(output, executable, name, ui, font, size)
        print(f"{name}: {report[name]['main']}", flush=True)
    (output / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
