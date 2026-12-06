"""Linux X11 gestures against the shared host (phase 4.5.3).

    python3 tests/test_shared_desktop_gestures.py <lotus-desktop> <worker> <output-dir>

Requires a real X11 display (`DISPLAY`, libX11, libXtst and `xprop`). The host is
started with `WAYLAND_DISPLAY` removed so its window is an X11 window.

Chords go through XTest when the server delivers it; some XWayland sessions
accept `XTestFakeKeyEvent` but route nothing, so the helper then sends a
window-directed `KeyPress`/`KeyRelease` with the same modifier state. The run
prints which mechanism was used.

Checks an explicit Ctrl+Shift+Q quit while bridges hold stdin open, a WM_DELETE
close that minimizes without stopping the host, activation of the minimized host
by a second launch, and Ctrl+B toggling the sidebar while another client commits
a workspace mutation.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

import x11_input
from mcp_client import Client
from shared_desktop_lifecycle import assert_worker_survives, session_worker_pid


def until(description, predicate, timeout=20.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {description}")


def process_alive(pid):
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except FileNotFoundError:
        return False
    return stat.rsplit(")", 1)[1].split()[0] != "Z"


def state(storage):
    try:
        return json.loads((storage / "host-state.json").read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return None


def owned_window(display, host_pid):
    """The `LOTUS` window this host owns, ignoring any other desktop's window."""
    def look():
        for window in display.titled("LOTUS"):
            output = subprocess.run(["xprop", "-id", hex(window), "_NET_WM_PID"],
                                    capture_output=True, text=True, timeout=10).stdout
            if f"= {host_pid}" in output:
                return window
        return None
    return until(f"LOTUS window owned by {host_pid}", look, 20)


def wm_state(window):
    """`WM_STATE` as the window manager reports it, or None."""
    output = subprocess.run(["xprop", "-id", hex(window), "WM_STATE"],
                            capture_output=True, text=True, timeout=10).stdout
    for name in ("Iconic", "Normal", "Withdrawn"):
        if name in output:
            return name
    return None


def preferences(path):
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return None


def settled_revision(client):
    """Creating sessions lets the window show one; wait for that commit to land."""
    read = lambda: client.tool("lotus_workspace", {"operation": {"op": "get"}})["revision"]
    previous = read()
    stable = 0
    deadline = time.monotonic() + 10
    while stable < 2:
        if time.monotonic() > deadline:
            raise AssertionError("workspace revision did not settle")
        time.sleep(0.3)
        current = read()
        stable = stable + 1 if current == previous else 0
        previous = current
    return previous


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    desktop, worker, output = (path.resolve() for path in (args.desktop, args.worker, args.output))
    if not os.environ.get("DISPLAY"):
        raise SystemExit("an X11 DISPLAY is required for the gesture acceptance")
    for tool in ("xprop",):
        if not shutil.which(tool):
            raise SystemExit(f"{tool} is required for the gesture acceptance")
    output.mkdir(parents=True, exist_ok=False)
    storage = output / "storage"
    fixture = output / "fixture.3dsx"
    fixture.write_bytes(b"3DSX")
    config = output / "host.json"
    config.write_text(json.dumps({
        "worker": str(worker), "storage_root": str(storage),
        "assets": {"homebrew": str(fixture)},
        "allow_control": True, "prefer_vulkan": False,
    }), encoding="utf-8")
    desktop_file = output / "desktop.json"
    env = dict(os.environ)
    env.pop("WAYLAND_DISPLAY", None)  # keep the host on the X11 backend
    env["LOTUS_DESKTOP_PREFERENCES"] = str(desktop_file)

    display = x11_input.Display()
    clients = []
    host_process = None
    spare = None
    try:
        host_stderr = open(output / "host.stderr", "wb")
        try:
            host_process = subprocess.Popen([desktop, config], env=env,
                                            stdin=subprocess.DEVNULL,
                                            stdout=subprocess.DEVNULL, stderr=host_stderr)
        finally:
            host_stderr.close()
        until("X11 host ready", lambda: (state(storage) or {}).get("state") == "ready", 20)
        window = owned_window(display, host_process.pid)
        host_pid = host_process.pid
        assert state(storage)["pid"] == host_pid

        for index in range(2):
            clients.append(Client(desktop, config, output / f"client-{index}.jsonl",
                                  arguments=["--mcp"],
                                  stderr_path=output / f"client-{index}.stderr"))
        sessions = [clients[0].tool("lotus_create_session", {"kind": "secondary"})["session"]
                    for _ in range(2)]
        revision = settled_revision(clients[1])
        before = {"revision": revision}

        # Ctrl+B toggles the saved Sessions pane on the window's UI thread while the
        # second client commits a workspace change through the same host. XTest is
        # preferred; some XWayland sessions accept XTestFakeKeyEvent but deliver
        # nothing, so fall back to a window-directed KeyPress event.
        mechanism = "xtest" if display.xtest_delivers() else "XSendEvent"

        def send_chord(*keysyms):
            if mechanism == "xtest":
                display.chord(*keysyms)
            else:
                display.send_event_chord(window, *keysyms)

        if mechanism == "xtest":
            display.focus(window)

        def gesture():
            send_chord(x11_input.CONTROL_L, ord("b"))

        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(gesture)
            committed = clients[1].tool("lotus_workspace", {
                "operation": {"op": "tile", "first": sessions[0], "second": sessions[1],
                              "axis": "horizontal", "ratio": 0.5},
                "expected_revision": before["revision"],
            })
            pending.result()
        assert committed["committed"] is True, committed
        assert committed["workspace"]["revision"] == before["revision"] + 1, (before, committed)
        assert committed["workspace"]["layout"]["mode"] == "split", committed
        until("Ctrl+B saved desktop.json",
              lambda: (preferences(desktop_file) or {}).get("sessions_open") is False, 10)
        for client in clients:
            assert client.tool("lotus_status", {})["frontend_pid"] == host_pid
        assert process_alive(host_pid)
        print(f"Ctrl+B via {mechanism} competed with a workspace mutation; "
              "host PID unchanged", flush=True)

        clients[0].tool("lotus_load", {"session": sessions[0], "asset": "homebrew"})
        clients[0].tool("lotus_run_until", {"session": sessions[0], "frames": 1})
        worker_pid = session_worker_pid(clients[1], sessions[0])

        # Closing the window minimizes it; the shared host keeps serving.
        display.close(window)
        until("window minimized on close", lambda: wm_state(window) == "Iconic", 10)
        assert process_alive(host_pid), "close must not stop the shared host"
        assert state(storage)["state"] == "ready"
        assert clients[1].tool("lotus_status", {})["frontend_pid"] == host_pid
        assert_worker_survives(clients[1], sessions[0], worker_pid)
        print("WM_DELETE minimized the window; worker and host kept running", flush=True)

        # A second ordinary launch asks the minimized host to activate. The host consumes
        # the request; whether the window manager raises it is the WM's decision.
        duplicate = subprocess.run([desktop, config], env=env, capture_output=True,
                                   text=True, timeout=20)
        assert duplicate.returncode == 0, duplicate.stderr
        assert "activate" in duplicate.stderr, duplicate.stderr
        until("activation request consumed",
              lambda: not (storage / "activate-request").exists(), 5)
        assert state(storage)["pid"] == host_pid
        assert clients[1].tool("lotus_status", {})["frontend_pid"] == host_pid
        assert session_worker_pid(clients[1], sessions[0]) == worker_pid
        print(f"activation consumed; WM_STATE is {wm_state(window)}", flush=True)

        # Explicit Quit with both bridges holding stdin open: the host stops accepting,
        # the worker exits and the bridges reach EOF cleanly. The window is iconic, so
        # deliver the chord to the window rather than through focus.
        display.send_event_chord(window, x11_input.CONTROL_L, x11_input.SHIFT_L, ord("q"))
        until("host exited after Ctrl+Shift+Q", lambda: not process_alive(host_pid), 15)
        host_process.wait(timeout=10)
        until("worker exited after Quit", lambda: not process_alive(worker_pid), 15)
        until("state document cleared", lambda: state(storage) is None, 5)
        for client in clients:
            client.process.wait(timeout=15)
            assert client.process.returncode == 0, client.process.returncode
            client.transcript.close()
        clients.clear()
        print("Ctrl+Shift+Q stopped the host, worker and both bridges", flush=True)

        # The released root is immediately claimable by a fresh host.
        host_stderr = open(output / "reacquired.stderr", "wb")
        try:
            spare = subprocess.Popen([desktop, config], env=env, stdin=subprocess.DEVNULL,
                                     stdout=subprocess.DEVNULL, stderr=host_stderr)
        finally:
            host_stderr.close()
        until("root reacquired", lambda: (state(storage) or {}).get("state") == "ready"
              and state(storage)["pid"] == spare.pid, 20)
        print("root reacquired after Quit", flush=True)
        print("Linux shared-desktop gestures passed", flush=True)
    finally:
        for client in clients:
            if client.process.poll() is None:
                client.process.kill()
            client.transcript.close()
        for process in (host_process, spare):
            if process is not None and process.poll() is None:
                process.kill()
                process.wait(timeout=10)


if __name__ == "__main__":
    sys.exit(main())
