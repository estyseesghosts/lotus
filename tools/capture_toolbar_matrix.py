"""Capture the Lotus main window across themes and toolbar widths.

Usage: python tools/capture_toolbar_matrix.py <output-dir> [exe]

Each theme is launched separately with --theme so the stored preference cannot
leak between captures. Resizes are logical pixels; desktop_shots converts them
with GetDpiForWindow. Window-only captures exclude OS dialog chrome.
"""
import json
import pathlib
import subprocess
import sys
import time

sys.path.insert(0, str(pathlib.Path(__file__).parent))
import desktop_shots as shots

THEMES = ("aqua-light", "aqua-dark", "geist-light", "geist-dark")
WIDTHS = (1280, 1000, 720)


def wait_for_window(pid, timeout=12.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        handle = shots.window_of(pid)
        if handle:
            return handle
        time.sleep(0.1)
    raise RuntimeError(f"no LOTUS window for pid {pid}")


def main():
    output = pathlib.Path(sys.argv[1])
    executable = pathlib.Path(sys.argv[2] if len(sys.argv) > 2 else "target/debug/lotus-desktop.exe")
    output.mkdir(parents=True, exist_ok=True)
    report = {}
    for theme in THEMES:
        preferences = output / f"{theme}-desktop.json"
        environment = dict(shots.os.environ)
        environment["LOTUS_DESKTOP_PREFERENCES"] = str(preferences)
        process = subprocess.Popen(
            [str(executable), "--theme", theme],
            cwd=pathlib.Path(__file__).resolve().parents[1],
            env=environment,
        )
        try:
            handle = wait_for_window(process.pid)
            sizes = []
            for width in WIDTHS:
                scale = shots.resize(handle, width, 880 if width > 720 else 560)
                time.sleep(0.6)
                name = output / theme / f"main-{width}.png"
                name.parent.mkdir(parents=True, exist_ok=True)
                shots.capture(handle, str(name))
                sizes.append({"width": width, "scale": scale, "file": str(name)})
                print(f"{theme} {width}: {name}")
            report[theme] = {"pid": process.pid, "sizes": sizes}
        finally:
            process.terminate()
            try:
                process.wait(timeout=8)
            except subprocess.TimeoutExpired:
                process.kill()
    (output / "report.json").write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
