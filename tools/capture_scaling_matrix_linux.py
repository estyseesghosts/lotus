"""Capture Lotus at saved interface and text scales.

Usage: python tools/capture_scaling_matrix_linux.py <output-dir> [exe] [fixture]

Each configuration launches one Lotus process with an isolated ``desktop.json``
holding the scale and a pinned inspector, so the capture proves the saved values
are applied at startup rather than typed into a live control. A mock session is
created through the process's stdio MCP server, giving the inspector real
telemetry without relying on keyboard input. ``100-linked`` and ``150-linked``
keep text following the interface. ``75-ui-200-font`` and ``200-ui-75-font``
are the independent extremes; the second runs at the 720-wide minimum.

Settings is a second window and opens only from the toolbar. Its control is
found by scanning the toolbar's label row for the right-most text cluster, so
the click follows the scale instead of a remembered coordinate. The Appearance
pane is the General category's page; it holds the retained
"Interface and Text Size" section. Every click is accepted only when it changed
the pixels it was meant to change.

Requires an X11 display with ImageMagick ``import``, ``xprop`` and the
X11/XTest libraries. Use ``tools/nested_x11_run.sh`` for a private display. The
session needs ``lotus-mock-native`` beside the executable; pass any readable
file as the fixture (the mock worker does not parse it).

Writes ``report.json`` with each scale, window size, measured toolbar band,
sidebar width, text rows and the files produced.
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

ROOT = pathlib.Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))
from mcp_client import Client  # noqa: E402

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
X11.XResizeWindow.argtypes = [
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.c_uint,
    ctypes.c_uint,
]
X11.XRaiseWindow.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
X11.XSetInputFocus.argtypes = [
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.c_int,
    ctypes.c_ulong,
]
X11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]
XTST.XTestFakeMotionEvent.argtypes = [
    ctypes.c_void_p,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_int,
    ctypes.c_ulong,
]
XTST.XTestFakeButtonEvent.argtypes = [
    ctypes.c_void_p,
    ctypes.c_uint,
    ctypes.c_int,
    ctypes.c_ulong,
]

WIDE = (1280, 880)
NARROW = (720, 560)
# Category icon centres in the 668x322 Settings overview at unit scale. The
# overview is not resized, and its grid is laid out in scaled logical pixels.
GENERAL_ICON = (63, 165)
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
    return [
        item.strip()
        for item in tail.replace(",", " ").split()
        if item.strip()
    ]


def window_pid(window: str) -> int:
    output = subprocess.check_output(
        ["xprop", "-id", window, "-notype", "_NET_WM_PID"],
        text=True,
        timeout=20,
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
    handle = display()
    X11.XRaiseWindow(handle, int(window, 16))
    X11.XSetInputFocus(handle, int(window, 16), 2, 0)
    X11.XSync(handle, 0)
    time.sleep(0.4)


def capture(
    window: str, path: pathlib.Path, activate_first: bool = True
) -> None:
    """Capture one client window.

    Activating first makes an inactive window paint enabled controls, but it
    also dismisses an open pop-up. Menu captures pass ``activate_first=False``.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    if activate_first:
        activate(window)
    subprocess.run(
        ["import", "-window", window, str(path)], check=True, timeout=30
    )


def click(window: str, point: tuple[int, int]) -> None:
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


def changed(
    before: pathlib.Path,
    after: pathlib.Path,
    box: tuple[int, int, int, int],
) -> int:
    old = PIL.Image.open(before).convert("RGB").crop(box)
    new = PIL.Image.open(after).convert("RGB").crop(box)
    if old.size != new.size:
        return old.size[0] * old.size[1]
    difference = PIL.ImageChops.difference(old, new)
    data = difference.tobytes()
    return sum(1 for i in range(0, len(data), 3) if data[i:i + 3] != b"\0\0\0")


def require_change(
    before: pathlib.Path,
    after: pathlib.Path,
    box: tuple[int, int, int, int],
    minimum: int,
    label: str,
) -> None:
    count = changed(before, after, box)
    if count < minimum:
        raise RuntimeError(
            f"{label}: only {count} changed pixels; input did not land"
        )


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


def toolbar_labels(image: pathlib.Path, band: int) -> list[tuple[int, int]]:
    """Label clusters on the toolbar's text row, left to right.

    Labels sit just above the separator and are darker than the surface. A
    cluster narrower than three pixels is noise; glyphs inside one label are
    merged by the space gap below.
    """
    pixels = PIL.Image.open(image).convert("L")
    width = pixels.size[0]
    rows = range(max(8, band - 18), max(9, band - 2))
    ink = [
        any(pixels.getpixel((x, y)) < 130 for y in rows)
        for x in range(width)
    ]
    clusters: list[tuple[int, int]] = []
    start = None
    for x, filled in enumerate(ink):
        if filled and start is None:
            start = x
        if not filled and start is not None:
            clusters.append((start, x))
            start = None
    if start is not None:
        clusters.append((start, width))
    # A label's glyphs form one cluster; gaps wider than a space split words,
    # so merge runs whose gap is under 10 px before reporting.
    merged: list[tuple[int, int]] = []
    for left, right in clusters:
        if merged and left - merged[-1][1] < 10:
            merged[-1] = (merged[-1][0], right)
        elif right - left >= 3:
            merged.append((left, right))
    return merged


def toolbar_control(
    image: pathlib.Path,
    band: int,
    index_from_right: int,
    fallback: tuple[int, int],
) -> tuple[int, int]:
    """Centre of the ``index_from_right``-th label on the toolbar.

    The right-most labels are the right-anchored App group. The pictogram sits
    ``band/95`` of the unit toolbar height above the label row; the pop-down
    glyph is a few pixels right of the label's optical centre.
    """
    labels = toolbar_labels(image, band)
    if len(labels) <= index_from_right:
        return fallback
    left, right = labels[-1 - index_from_right]
    ratio = band / 95.0
    carry = 7.0 if index_from_right == 1 else 0.0
    return (round((left + right) / 2 + carry * ratio), round(band - 35 * ratio))


def sidebar_width(image: pathlib.Path, size: tuple[int, int]) -> int:
    """Width up to the sidebar's vertical divider below the toolbar.

    The left window shadow is an edge at about 24 px, so scanning starts past
    it; the next strong colour change is the sidebar/workspace border.
    """
    pixels = PIL.Image.open(image).convert("RGB")
    row = size[1] - 80
    previous = pixels.getpixel((40, row))
    for x in range(41, size[0]):
        current = pixels.getpixel((x, row))
        if max(abs(a - b) for a, b in zip(current, previous)) > 12:
            return x
        previous = current
    return 0


def text_rows(image: pathlib.Path, box: tuple[int, int, int, int]) -> int:
    """Rows inside ``box`` that carry ink darker than the surrounding surface.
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
    return {
        "inspector_open": True,
        "silvestris": {"inspector_pinned": True, "scale": scale},
    }


def prepare_host(
    root: pathlib.Path, worker: pathlib.Path, fixture: pathlib.Path
) -> pathlib.Path:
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


def launch(
    executable: pathlib.Path,
    theme: str,
    config: pathlib.Path | None,
    preferences: pathlib.Path,
    transcript: pathlib.Path,
) -> tuple[object, str, dict]:
    """Start the desktop. With a host config, talk MCP over its stdio so a mock
    session exists before the capture. Without one, keep stdin open so the
    process lives and return no session."""
    environment = dict(os.environ)
    environment.pop("WAYLAND_DISPLAY", None)
    environment["GPUI_X11_SCALE_FACTOR"] = "1"
    environment["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
    os.environ.update(environment)
    before = set(client_windows())
    if config is None:
        process = subprocess.Popen(
            [str(executable), "--mcp-stdio", "--theme", theme],
            cwd=executable.parents[2],
            env=environment,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        return process, wait_window(before, process.pid), {}
    client = Client(
        executable,
        config,
        transcript,
        arguments=("--mcp-stdio", "--theme", theme),
        stderr_path=transcript.with_suffix(".stderr"),
    )
    window = wait_window(before, client.process.pid)
    session = client.tool(
        "lotus_create_session",
        {"kind": "primary", "card": "capture", "asset": "demo"},
    )
    return client, window, session


def stop(process: object) -> None:
    """Terminate a bare Popen or the process behind an MCP client."""
    process = getattr(process, "process", process)
    process.terminate()
    try:
        process.wait(timeout=8)
    except subprocess.TimeoutExpired:
        process.kill()
        process.wait()
    time.sleep(0.5)


def capture_settings(
    window: str,
    process: object,
    main: pathlib.Path,
    band: int,
    size: tuple[int, int],
    folder: pathlib.Path,
    ui: int,
) -> dict[str, object]:
    """Open Settings from the toolbar, capture its overview, then General."""
    pid = getattr(process, "process", process).pid
    ratio = band / 95.0
    labels = toolbar_labels(main, band)
    left, right = labels[-1]
    candidates = [
        (round((left + right) / 2), round(band - 40 * ratio)),
        (round((left + right) / 2), round(band - 35 * ratio)),
    ]
    # Spend a press on the status bar first: after a pop-up closes the seat
    # does not deliver the next press to the restored window.
    click(window, (size[0] // 2, size[1] - 30))
    opened = ""
    for point in candidates:
        click(window, point)
        deadline = time.monotonic() + 15.0
        while time.monotonic() < deadline:
            fresh = [
                other
                for other in client_windows()
                if other != window and window_pid(other) == pid
            ]
            if fresh:
                opened = fresh[-1]
                break
            time.sleep(0.3)
        if opened:
            break
    if not opened:
        raise RuntimeError("Settings did not open a window")
    time.sleep(1.0)
    overview = folder / "settings-overview.png"
    capture(opened, overview)
    width, height = PIL.Image.open(overview).size
    # The first press in a newly mapped secondary window is spent activating
    # it; click an empty corner first, then the General category icon.
    click(opened, (10, height - 10))
    scale = ui / 100.0
    candidates = [
        (round(GENERAL_ICON[0] * scale), round(GENERAL_ICON[1] * scale)),
        (GENERAL_ICON[0], GENERAL_ICON[1]),
    ]
    pane = folder / "appearance.png"
    content = (0, 60, width, height)
    for general in candidates:
        click(opened, general)
        time.sleep(1.0)
        capture(opened, pane)
        # The overview and the General page are the same window width; compare
        # the shared top region, because the page grows taller than the
        # overview.
        page_height = PIL.Image.open(pane).size[1]
        box = (0, 60, width, min(height, page_height))
        if changed(overview, pane, box) >= 2000:
            break
    else:
        raise RuntimeError("General/Appearance pane did not open")
    return {
        "overview": str(overview),
        "appearance": str(pane),
        "appearance_size": list(PIL.Image.open(pane).size),
        "appearance_rows": text_rows(pane, (0, 0, *PIL.Image.open(pane).size)),
        "settings_window": opened,
    }


def capture_configuration(
    output: pathlib.Path,
    executable: pathlib.Path,
    fixture: pathlib.Path | None,
    name: str,
    ui: int,
    font: int | None,
    size: tuple[int, int],
) -> dict:
    folder = output / name
    folder.mkdir(parents=True, exist_ok=True)
    preferences = folder / "desktop.json"
    preferences.write_text(
        json.dumps(document(ui, font), indent=2) + "\n", encoding="utf-8"
    )
    worker = executable.parent / "lotus-mock-native"
    config = (
        prepare_host(folder, worker, fixture)
        if fixture is not None and fixture.is_file() and worker.is_file()
        else None
    )
    process, window, session = launch(
        executable, "aqua-light", config, preferences, folder / "mcp.jsonl"
    )
    record: dict[str, object] = {
        "ui_percent": ui,
        "font_percent": "follow" if font is None else font,
        "window": list(size),
        "session": session,
    }
    try:
        resize(window, size)
        main = folder / "main.png"
        # The compositor does not deliver the first press after a window is
        # mapped through the Wayland seat; spend it on the status bar and take
        # the resting baseline afterwards.
        click(window, (size[0] // 2, size[1] - 30))
        capture(window, main)
        band = toolbar_band(main, size)
        record["toolbar_band"] = band
        record["sidebar_width"] = sidebar_width(main, size)
        record["sidebar_heading_rows"] = text_rows(
            main, (20, band + 10, 380, band + 80)
        )
        record["telemetry_rows"] = text_rows(
            main,
            (
                size[0] - 440 * ui // 100,
                band + 20,
                size[0] - 1,
                size[1] - 40,
            ),
        )
        record["main"] = str(main)
        if size != WIDE:
            return record

        # A repeat with a menu visible: the same frame plus the Actions
        # pop-down.
        click(
            window,
            toolbar_control(
                main, band, 1, (int(size[0] - 130 * ui / 100), 55)
            ),
        )
        menu = folder / "actions-menu.png"
        capture(window, menu, activate_first=False)
        require_change(
            main,
            menu,
            (size[0] // 2, band, size[0] - 1, size[1] - 40),
            800,
            f"{name} Actions menu",
        )
        record["menu"] = str(menu)
        # Dismiss the menu before opening the auxiliary window.
        click(window, (size[0] // 2, size[1] // 2))

        if ui in (100, 150):
            record.update(
                capture_settings(window, process, main, band, size, folder, ui)
            )
        else:
            # The independent extremes are covered by the headless scale tests
            # and the main-window capture; the Settings window's own fit is
            # reported separately in the phase report.
            record["appearance"] = "not captured at an independent extreme"
        return record
    finally:
        stop(process)


def main() -> None:
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    output = pathlib.Path(sys.argv[1]).resolve()
    executable = pathlib.Path(
        sys.argv[2]
        if len(sys.argv) > 2
        else ROOT / "target/debug/lotus-desktop"
    ).resolve()
    fixture = pathlib.Path(sys.argv[3]).resolve() if len(sys.argv) > 3 else None
    output.mkdir(parents=True, exist_ok=True)
    only = os.environ.get("SCALE_CAPTURE_ONLY")
    report: dict[str, object] = {}
    for name, ui, font, size in CONFIGURATIONS:
        if only and name not in only.split(","):
            continue
        report[name] = capture_configuration(
            output, executable, fixture, name, ui, font, size
        )
        print(f"{name}: {report[name]['main']}", flush=True)
    (output / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
