"""Capture the Lotus main window across themes and toolbar widths on Linux.

Usage: python tools/capture_toolbar_matrix_linux.py <output-dir> [exe]

This is the X11 counterpart of ``capture_toolbar_matrix.py``. It launches each
theme separately with --theme and an isolated preference file, resizes the
window to logical pixels, and captures only that window. The Windows script
converts logical sizes with GetDpiForWindow and captures with PrintWindow; this
one forces ``GPUI_X11_SCALE_FACTOR=1`` so X11 pixels equal GPUI logical pixels,
then uses ImageMagick ``import``.

Requires an X11 display with ImageMagick ``import`` and ``xprop``. The helper
does not synthesise input; run ``capture_shortcut_parity.py`` on Windows for
real key delivery.
"""
import json
import os
import pathlib
import subprocess
import sys
import time

import ctypes
import ctypes.util

X11 = ctypes.CDLL(ctypes.util.find_library("X11"))
X11.XOpenDisplay.restype = ctypes.c_void_p
X11.XOpenDisplay.argtypes = [ctypes.c_char_p]
X11.XResizeWindow.argtypes = [
    ctypes.c_void_p,
    ctypes.c_ulong,
    ctypes.c_uint,
    ctypes.c_uint,
]
X11.XFlush.argtypes = [ctypes.c_void_p]
X11.XSync.argtypes = [ctypes.c_void_p, ctypes.c_int]

THEMES = ("aqua-light", "aqua-dark", "geist-light", "geist-dark")
SIZES = ((1280, 880), (1000, 880), (720, 560))


def client_windows():
    """Return the window ids in the X11 client list."""
    output = subprocess.check_output(
        ["xprop", "-root", "-notype", "_NET_CLIENT_LIST"], text=True
    )
    tail = output.split("window id #", 1)[-1]
    return [item.strip() for item in tail.replace(",", " ").split() if item.strip()]


def resize(window, width, height):
    """Resize a top-level X11 window to the requested pixel size."""
    display = X11.XOpenDisplay(None)
    if not display:
        raise RuntimeError("cannot open X display")
    X11.XResizeWindow(display, int(window, 16), width, height)
    X11.XFlush(display)
    X11.XSync(display, 0)


def wait_for_window(before, timeout=20.0):
    """Wait for a client window that was not present before launch."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        fresh = [window for window in client_windows() if window not in before]
        if fresh:
            return fresh[-1]
        time.sleep(0.2)
    raise RuntimeError("no LOTUS window appeared")


def main():
    output = pathlib.Path(sys.argv[1])
    executable = pathlib.Path(
        sys.argv[2] if len(sys.argv) > 2 else "target/debug/lotus-desktop"
    )
    root = pathlib.Path(__file__).resolve().parents[1]
    output.mkdir(parents=True, exist_ok=True)
    environment = dict(os.environ)
    environment.pop("WAYLAND_DISPLAY", None)
    environment["DISPLAY"] = os.environ.get("DISPLAY", ":0")
    environment["GPUI_X11_SCALE_FACTOR"] = "1"
    report = {}
    for theme in THEMES:
        preferences = output / f"{theme}-desktop.json"
        environment["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
        before = set(client_windows())
        process = subprocess.Popen(
            [str(executable), "--theme", theme],
            cwd=root,
            env=environment,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            window = wait_for_window(before)
            time.sleep(1.0)
            sizes = []
            for width, height in SIZES:
                resize(window, width, height)
                time.sleep(0.8)
                name = output / theme / f"main-{width}.png"
                name.parent.mkdir(parents=True, exist_ok=True)
                subprocess.run(
                    ["import", "-window", window, str(name)], check=True
                )
                sizes.append(
                    {"width": width, "height": height, "file": str(name)}
                )
                print(f"{theme} {width}x{height}: {name}", flush=True)
            report[theme] = {
                "pid": process.pid,
                "window": window,
                "sizes": sizes,
            }
        finally:
            process.terminate()
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
            time.sleep(0.5)
    (output / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
