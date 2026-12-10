"""Two-process storage ownership check (phase 4.1).

Usage: python tests/test_host_ownership.py <lotus-mcp> <worker> <output-dir>

The first headless host leases a capture. A second host started against an alias of the
same canonical root must be refused before it can clear the artifact directory, and the
first must keep serving. After the first is killed, a third start must succeed.
"""
import json
from pathlib import Path
import subprocess
import sys
import time

from mcp_client import Client


def main():
    server, worker, output = (Path(value).resolve() for value in sys.argv[1:])
    output.mkdir(parents=True, exist_ok=False)
    store = output / "storage"
    demo = output / "demo.3dsx"
    demo.write_bytes(b"3DSX")
    config = output / "host.json"
    config.write_text(json.dumps({
        "worker": str(worker),
        "storage_root": str(store),
        "assets": {"rom": str(demo)},
        "allow_control": True,
        "prefer_vulkan": False,
    }), encoding="utf-8")
    alias = output / "alias"
    alias.symlink_to(store, target_is_directory=True)
    alias_config = output / "alias.json"
    alias_config.write_text(json.dumps({
        "worker": str(worker),
        "storage_root": str(alias),
        "assets": {"rom": str(demo)},
        "allow_control": True,
        "prefer_vulkan": False,
    }), encoding="utf-8")

    # A failed startup (missing worker) must not poison the root.
    broken = output / "broken.json"
    broken.write_text(json.dumps({
        "worker": str(output / "missing-worker"),
        "storage_root": str(store),
        "allow_control": True,
    }), encoding="utf-8")
    failed = subprocess.run([str(server), str(broken)], input=b"", capture_output=True,
                            timeout=30)
    assert failed.returncode != 0 and not failed.stdout, (failed.returncode, failed.stdout)

    # Concurrent starts: exactly one process owns the root; the rest report busy.
    concurrent = [subprocess.Popen([str(server), str(config)], stdin=subprocess.PIPE,
                                   stdout=subprocess.PIPE, stderr=subprocess.PIPE)
                  for _ in range(4)]
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if sum(process.poll() is None for process in concurrent) == 1:
                break
            time.sleep(0.05)
        alive = [process for process in concurrent if process.poll() is None]
        assert len(alive) == 1, [(process.pid, process.poll()) for process in concurrent]
        losers = [process for process in concurrent if process not in alive]
        for process in losers:
            process.wait(timeout=10)
            assert process.returncode != 0, "a losing concurrent start must fail"
        alive[0].kill()
        alive[0].wait(timeout=10)
    finally:
        for process in concurrent:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)

    first = Client(server, config, output / "first.jsonl",
                   stderr_path=output / "first.stderr")
    live = []
    try:
        session = first.tool("lotus_create_session", {"kind": "secondary", "asset": "rom"})["session"]
        first.tool("lotus_run_until", {"session": session, "frames": 2})
        capture = first.tool("lotus_capture", {"session": session})
        uri = capture["content"][0]["uri"]
        name = uri.rsplit("/", 1)[-1]
        path, = (store / "artifacts").glob(f"{name}.*")
        original = path.read_bytes()
        assert original, "capture has bytes"
        pid = first.tool("lotus_status", {})["frontend_pid"]

        for config_path, label in ((alias_config, "alias"), (config, "same path")):
            start = time.monotonic()
            refused = subprocess.run([str(server), str(config_path)], input=b"",
                                     capture_output=True, timeout=30)
            elapsed = time.monotonic() - start
            assert refused.returncode != 0, (label, refused.stdout, refused.stderr)
            message = refused.stderr.decode("utf-8", "replace")
            assert "storage root" in message and "in use by another LOTUS host" in message, (
                label, message)
            assert elapsed < 10, (label, "refusal must not wait for the worker timeout")

        # The losing starts never touched the live catalog or its bytes.
        assert path.read_bytes() == original, "capture bytes changed"
        assert first.tool("lotus_status", {})["frontend_pid"] == pid
        assert first.tool("lotus_session_status", {"session": session})["status"]
        assert first.send("resources/read", {"uri": uri}) is not None

        # Kill the first host. Its lock and worker children go with it.
        first.process.kill()
        first.process.wait(timeout=10)
        # A transiently inherited descriptor can outlive the process briefly on Unix;
        # retry until the kernel settles and the root is ours again.
        last = None
        for _ in range(40):
            try:
                last = Client(server, config, output / "third.jsonl",
                              stderr_path=output / "third.stderr")
                break
            except (AssertionError, TimeoutError):
                time.sleep(0.1)
        assert last is not None, "root not reacquired after the first host was killed"
        live.append(last)
        session = last.tool("lotus_create_session", {"kind": "secondary", "asset": "rom"})["session"]
        assert last.tool("lotus_session_status", {"session": session})["status"]
        last.close()
        live.remove(last)

        # Clean quit releases the root in-process (the mcp shutdown calls
        # release_root after close, E2): a further host acquires the same
        # root and serves. The desktop ordering behind this (clear state,
        # then release) is covered by the Rust controller shutdown test
        # `a_waiting_successor_publishes_after_the_root_is_released` in
        # crates/desktop/src/shutdown.rs: this harness cannot make a windowed
        # host quit cleanly (no X11 input here), so it does not repeat it.
        again = Client(server, config, output / "fourth.jsonl",
                       stderr_path=output / "fourth.stderr")
        try:
            assert again.tool("lotus_status", {})["frontend_pid"], "fourth host serves"
            assert not (store / "host-state.json").exists(), (
                "headless hosts publish no desktop state file")
        finally:
            again.close()
        print(f"Storage ownership: refused second host, {uri} intact at pid {pid}, "
              "reacquired after kill and after clean quit: passed", flush=True)
    finally:
        for client in live:
            try:
                client.process.kill()
            except OSError:
                pass


if __name__ == "__main__":
    main()
