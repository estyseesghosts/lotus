"""Linux shared desktop acceptance (phase 4.5).

    python3 tests/test_shared_desktop_linux.py <lotus-desktop> <worker> <output-dir>

Runs on the caller's X11/Wayland session. Proves one host per canonical storage root,
concurrent stdio bridges, per-connection investigation selection, activation by a second
ordinary launch, stale-socket recovery after an abrupt kill, and reacquisition. Window
and keyboard behavior is covered separately by `test_shared_desktop_gestures.py`, which
needs X11.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

from mcp_client import Client
from shared_desktop_lifecycle import (
    assert_single_host,
    assert_worker_survives,
    session_worker_pid,
    shared_session,
)


def process_alive(pid):
    """A zombie still has /proc/<pid>; it cannot serve a host."""
    try:
        stat = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
    except FileNotFoundError:
        return False
    return stat.rsplit(")", 1)[1].split()[0] != "Z"


def holds_lock(pid, path):
    """Whether the process has the storage ownership lock open."""
    try:
        return any(os.readlink(entry) == str(path) for entry in Path(f"/proc/{pid}/fd").iterdir())
    except (FileNotFoundError, PermissionError):
        return False


def until(description, predicate, timeout=20.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {description}")


def state(storage):
    path = storage / "host-state.json"
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--clients", type=int, default=4)
    args = parser.parse_args()
    desktop, worker, output = (path.resolve() for path in (args.desktop, args.worker, args.output))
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
    os.environ["LOTUS_DESKTOP_PREFERENCES"] = str(output / "desktop.json")

    live = []

    def connect(index):
        return Client(desktop, config, output / f"client-{index}.jsonl",
                      arguments=["--mcp"], stderr_path=output / f"client-{index}.stderr")

    host_process = None
    try:
        # Desktop-first: an ordinary launch becomes the host before any bridge exists.
        host_stderr = open(output / "host.stderr", "wb")
        try:
            host_process = subprocess.Popen([desktop, config], stdin=subprocess.DEVNULL,
                                            stdout=subprocess.DEVNULL, stderr=host_stderr)
        finally:
            host_stderr.close()
        until("desktop-first host ready", lambda: (state(storage) or {}).get("state") == "ready", 20)
        with ThreadPoolExecutor(max_workers=args.clients) as pool:
            futures = [pool.submit(connect, index) for index in range(args.clients)]
            for future in futures:
                live.append(future.result())
        host_pid = assert_single_host(live)
        assert host_process.pid == host_pid, "the ordinary launch must be the host"
        print(f"{args.clients} concurrent clients share one desktop, PID {host_pid}", flush=True)

        session = shared_session(live[0], live[1])

        def investigation(client, operation, **fields):
            return client.tool("lotus_investigation", {"operation": {"op": operation, **fields}})

        live_row = next(row for row in live[1].tool("lotus_list_sessions", {})
                        if row["id"] == session)
        details = {"title": "Shared host handoff", "sessions": [
            {"session": session, "created_unix_ms": live_row["created_unix_ms"],
             "epoch": live_row["telemetry"]["epoch"]},
        ]}
        first = investigation(live[0], "create", details=details)
        second = investigation(live[0], "create", details=dict(details, title="Parallel notes"))
        assert investigation(live[1], "attach", id=first["id"])["session_states"] == ["live"]
        assert investigation(live[2], "attach", id=second["id"])["session_states"] == ["live"]
        assert investigation(live[1], "detach")["detached"] == first["id"]
        assert investigation(live[2], "get")["id"] == second["id"]

        # Lease a capture and keep its bytes: losing launches must not clear the catalog.
        live[0].tool("lotus_load", {"session": session, "asset": "homebrew"})
        live[0].tool("lotus_run_until", {"session": session, "frames": 1})
        capture = live[0].tool("lotus_capture", {"session": session})
        uri = capture["content"][0]["uri"]
        name = uri.rsplit("/", 1)[-1]
        (artifact,) = (storage / "artifacts").glob(f"{name}.*")
        original = artifact.read_bytes()
        assert original, "capture has bytes"

        # A second ordinary launch asks the live host to activate and exits successfully.
        duplicate = subprocess.run([desktop, config], capture_output=True, text=True, timeout=20)
        assert duplicate.returncode == 0, duplicate.stderr
        assert "activate" in duplicate.stderr, duplicate.stderr
        assert state(storage)["state"] == "ready"
        assert live[0].tool("lotus_status", {})["frontend_pid"] == host_pid
        # Activation rode the transport (E3): no nonce file is ever
        # written, and the live host is untouched (same pid, still ready).
        assert not (storage / "activate-request").exists(), (
            "activation must not use the removed nonce file")
        assert state(storage)["state"] == "ready"
        assert live[0].tool("lotus_status", {})["frontend_pid"] == host_pid
        # The losing launch left the live host's leased capture untouched.
        (artifact,) = (storage / "artifacts").glob(f"{name}.*")
        assert artifact.read_bytes() == original

        # Disconnect one client without an orderly protocol shutdown; the host and worker
        # keep serving the rest.
        worker_pid = session_worker_pid(live[1], session)
        disconnected = live.pop()
        disconnected.process.kill()
        disconnected.process.wait(timeout=10)
        disconnected.transcript.close()
        assert_worker_survives(live[1], session, worker_pid)

        # An abrupt host death leaves the lock and socket for the kernel to release. The
        # next launch must clear the stale endpoint and become the host again.
        os.kill(host_pid, signal.SIGKILL)
        host_process.wait(timeout=10)
        until("host process gone", lambda: not process_alive(host_pid), 10)
        sockets = [path for path in Path(
            os.environ.get("XDG_RUNTIME_DIR", "/tmp")).glob("lotus-mcp-*.sock")
            if path.name.endswith(f"-{os.geteuid()}.sock")]
        assert sockets, "the host socket should outlive an abrupt kill"
        live.append(connect(99))
        until("ready after reacquisition", lambda: (state(storage) or {}).get("state") == "ready", 20)
        assert state(storage)["pid"] != host_pid
        assert live[-1].tool("lotus_status", {})["frontend_pid"] == state(storage)["pid"]
        # Bridge-first then Desktop: the ordinary launch activates the bridge-started host.
        duplicate = subprocess.run([desktop, config], capture_output=True, text=True, timeout=20)
        assert duplicate.returncode == 0 and "activate" in duplicate.stderr, duplicate.stderr
        assert state(storage)["pid"] == live[-1].tool("lotus_status", {})["frontend_pid"]
        assert not (storage / "activate-request").exists(), (
            "activation must not use the removed nonce file")
        assert state(storage)["state"] == "ready"

        # An explicitly isolated stdio host owns the root without serving a shared
        # desktop; a new launch must say so promptly instead of timing out.
        reacquired = state(storage)["pid"]
        os.kill(reacquired, signal.SIGKILL)
        until("reacquired host gone", lambda: not process_alive(reacquired), 10)
        stdio = subprocess.Popen([desktop, "--mcp-stdio", config],
                                 stdin=subprocess.PIPE, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL)
        try:
            until("isolated host owns the root",
                  lambda: holds_lock(stdio.pid, storage / "host.lock"), 20)
            started = time.monotonic()
            refused = subprocess.run([desktop, config], capture_output=True, text=True, timeout=20)
            elapsed = time.monotonic() - started
            assert refused.returncode != 0, refused.stderr
            assert "not serving a shared desktop" in refused.stderr, refused.stderr
            assert elapsed < 15, f"root-busy took {elapsed:.1f}s"
        finally:
            stdio.kill()
            stdio.wait(timeout=10)

        # Drain (E4): a bridge whose stdin closes right after two requests
        # still prints both replies before exiting.
        bridge = subprocess.Popen([desktop, "--mcp", config], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        requests = ('{"jsonrpc":"2.0","id":99,"method":"initialize","params":'
                    '{"protocolVersion":"2025-03-26","capabilities":{},'
                    '"clientInfo":{"name":"drain","version":"1"}}}\n'
                    '{"jsonrpc":"2.0","id":100,"method":"tools/list","params":{}}\n')
        try:
            out, err = bridge.communicate(requests, timeout=30)
        finally:
            if bridge.poll() is None:
                bridge.kill()
        assert bridge.returncode == 0, err
        assert '"id":99' in out or '"id": 99' in out, out
        assert '"id":100' in out or '"id": 100' in out, out

        for client in live:
            client.close()
        print("Linux shared desktop acceptance passed", flush=True)
    finally:
        for client in live:
            if client.process.poll() is None:
                client.process.kill()
        if host_process is not None and host_process.poll() is None:
            host_process.kill()
            host_process.wait(timeout=10)


if __name__ == "__main__":
    sys.exit(main())
