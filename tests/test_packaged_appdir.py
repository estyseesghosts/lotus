"""Packaged (unpacked AppDir) lifecycle on Linux (phase 4.5).

    python3 tests/test_packaged_appdir.py <lotus-desktop> <lotus-mcp> <worker> <output-dir>

Assembles the same layout the AppImage ships (AppRun, usr/bin, runtimes) and
runs every mode through the real launcher: Desktop starts the shared host,
WindowedMCP bridges to it, SharedDesktop activates it or starts a replacement,
and MCP stays an isolated headless server on its own data directory. The
directory is then moved and started again.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[1]


def until(description, predicate, timeout=25.0):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for {description}")


def state(storage):
    try:
        return json.loads((storage / "host-state.json").read_text(encoding="utf-8"))
    except (FileNotFoundError, json.JSONDecodeError):
        return None


def make_appdir(root, desktop, mcp, worker):
    (root / "usr/bin").mkdir(parents=True)
    shutil.copy2(ROOT / "packaging/linux/AppRun", root / "AppRun")
    for name, source in (("lotus-desktop", desktop), ("lotus-mcp", mcp)):
        shutil.copy2(source, root / "usr/bin" / name)
        (root / "usr/bin" / name).chmod(0o755)
    for backend in ("citnlo", "azahar"):
        runtimes = root / "runtimes" / backend
        runtimes.mkdir(parents=True)
        shutil.copy2(worker, runtimes / "ctr-worker")
        (runtimes / "ctr-worker").chmod(0o755)
    (root / "AppRun").chmod(0o755)
    return root / "AppRun"


def start(apprun, data, mode, env):
    return subprocess.Popen([str(apprun), "--mode", mode, "--data-dir", str(data),
                             "--backend", "CITnLO"],
                            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL, env=env)


def initialize(process, tool=None):
    request = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "packaged-appdir", "version": "0"}}}
    process.stdin.write(json.dumps(request) + "\n")
    process.stdin.flush()
    reply = json.loads(process.stdout.readline())
    assert reply.get("id") == 1 and "result" in reply, reply
    process.stdin.write(json.dumps({
        "jsonrpc": "2.0", "method": "notifications/initialized"}) + "\n")
    if tool:
        process.stdin.write(json.dumps({
            "jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": {}}}) + "\n")
        process.stdin.flush()
        while True:
            message = json.loads(process.stdout.readline())
            if message.get("id") == 2:
                return json.loads(message["result"]["content"][0]["text"])
    process.stdin.flush()
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("mcp", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    desktop, mcp, worker, output = (
        path.resolve() for path in (args.desktop, args.mcp, args.worker, args.output))
    output.mkdir(parents=True, exist_ok=False)
    data = output / "data"
    home = output / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), LOTUS_DESKTOP_PREFERENCES=str(output / "desktop.json"))
    env.pop("LOTUS_DATA_DIR", None)
    appdir = output / "App Dir"
    apprun = make_appdir(appdir, desktop, mcp, worker)
    before = {str(path.relative_to(appdir)) for path in appdir.rglob("*")}

    storage = data / "citnlo/sessions"
    host = None
    try:
        host = start(apprun, data, "Desktop", env)
        until("packaged host ready", lambda: (state(storage) or {}).get("state") == "ready")
        host_pid = state(storage)["pid"]
        assert host_pid == host.pid

        bridge = subprocess.Popen([str(apprun), "--mode", "WindowedMCP", "--data-dir",
                                   str(data), "--backend", "CITnLO"],
                                  stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                  stderr=subprocess.PIPE, text=True, encoding="utf-8",
                                  env=env)
        try:
            status = initialize(bridge, "lotus_status")
            assert status["frontend"] == "windowed" and status["frontend_pid"] == host_pid, status
        finally:
            bridge.stdin.close()
            assert bridge.wait(timeout=10) == 0

        duplicate = subprocess.run([str(apprun), "--mode", "SharedDesktop", "--data-dir",
                                    str(data), "--backend", "CITnLO"],
                                   capture_output=True, text=True, timeout=20, env=env)
        assert duplicate.returncode == 0, duplicate.stderr
        assert "activate" in duplicate.stderr, duplicate.stderr
        assert (state(storage) or {}).get("pid") == host_pid

        # Closing the host and starting SharedDesktop again replaces it.
        os.kill(host_pid, 9)
        host.wait(timeout=10)
        replacement = start(apprun, data, "SharedDesktop", env)
        try:
            until("replacement host ready", lambda: (state(storage) or {}).get("pid") not in (None, host_pid)
                  and state(storage)["state"] == "ready")
            assert state(storage)["pid"] == replacement.pid
        finally:
            replacement.kill()
            replacement.wait(timeout=10)

        # MCP stays isolated on its own data directory and answers a handshake.
        isolated = subprocess.Popen([str(apprun), "--mode", "MCP", "--data-dir",
                                     str(output / "headless"), "--backend", "CITnLO"],
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    stderr=subprocess.PIPE, text=True, encoding="utf-8",
                                    env=env)
        try:
            status = initialize(isolated, "lotus_status")
            assert status["frontend"] == "headless", status
        finally:
            isolated.stdin.close()
            assert isolated.wait(timeout=30) == 0
        assert (output / "headless/citnlo/host.json").is_file()

        # Nothing was written into the package itself.
        after = {str(path.relative_to(appdir)) for path in appdir.rglob("*")}
        assert after == before, sorted(after - before)

        # A moved installation starts from the recorded document and resolves its own
        # bundled worker. The path deliberately contains a space.
        moved = output / "moved apps"
        appdir.rename(moved)
        moved_run = moved / "AppRun"
        host = start(moved_run, data, "Desktop", env)
        until("moved package ready", lambda: (state(storage) or {}).get("pid") == host.pid
              and state(storage)["state"] == "ready")
        assert state(storage)["policy"]["worker"] == str(moved / "runtimes/citnlo/ctr-worker")
        print("Packaged AppDir lifecycle: passed", flush=True)
    finally:
        if host is not None and host.poll() is None:
            host.kill()
            host.wait(timeout=10)


if __name__ == "__main__":
    sys.exit(main())
