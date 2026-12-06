"""Installed (unpacked) launch and configuration resolution (phase 4.2).

    python3 tests/test_installed_launch.py <lotus-desktop> <worker> <output-dir>

Builds a package-shaped tree (`usr/bin/lotus-desktop`, `runtimes/<backend>/ctr-worker`),
then checks direct first-run configuration, no rewrite on later starts, backend
isolation, re-resolution after moving the installation, and the specific errors
for a missing bundled worker and a malformed explicit document. Needs a display
for the ordinary-launch cases.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import time


def until(description, predicate, timeout=20.0):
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


def make_package(root, desktop, worker, backends=("citnlo", "azahar")):
    (root / "usr/bin").mkdir(parents=True)
    shutil.copy2(desktop, root / "usr/bin/lotus-desktop")
    for backend in backends:
        runtimes = root / "runtimes" / backend
        runtimes.mkdir(parents=True)
        shutil.copy2(worker, runtimes / "ctr-worker")
        (runtimes / "ctr-worker").chmod(0o755)
    (root / "usr/bin/lotus-desktop").chmod(0o755)
    return root / "usr/bin/lotus-desktop"


def configure(executable, data, backend, env):
    result = subprocess.run([str(executable), "--configure-only", "--data-dir", str(data),
                             "--backend", backend],
                            capture_output=True, text=True, timeout=30, env=env)
    if result.returncode != 0:
        raise AssertionError(f"configure-only {backend}: {result.stderr}")
    return Path(result.stdout.strip())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("worker", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    desktop, worker, output = (path.resolve() for path in (args.desktop, args.worker, args.output))
    output.mkdir(parents=True, exist_ok=False)
    data = output / "data"
    home = output / "home"
    home.mkdir()
    env = dict(os.environ, HOME=str(home), LOTUS_DESKTOP_PREFERENCES=str(output / "desktop.json"))
    env.pop("LOTUS_DATA_DIR", None)

    package = make_package(output / "pkg", desktop, worker)
    config = configure(package, data, "CITnLO", env)
    assert config == data / "citnlo/host.json", config
    document = json.loads(config.read_text(encoding="utf-8"))
    assert document["worker"] == str(package.parents[2] / "runtimes/citnlo/ctr-worker"), document
    assert document["storage_root"] == str(data / "citnlo/sessions"), document
    assert document["allow_control"] is True
    original = config.read_bytes()

    # A second start reads the durable document and does not rewrite it.
    assert configure(package, data, "CITnLO", env) == config
    assert config.read_bytes() == original

    # The other backend gets its own directory and worker.
    azahar = configure(package, data, "AZAHAR", env)
    assert azahar == data / "azahar/host.json"
    assert json.loads(azahar.read_text(encoding="utf-8"))["worker"].endswith(
        "runtimes/azahar/ctr-worker")
    assert azahar.read_bytes() != original

    processes = []
    try:
        # Direct installed startup: no JSON on the command line.
        host = subprocess.Popen([str(package), "--data-dir", str(data), "--backend", "CITnLO"],
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, env=env)
        processes.append(host)
        storage = data / "citnlo/sessions"
        until("installed host ready", lambda: (state(storage) or {}).get("state") == "ready")
        assert state(storage)["pid"] == host.pid
        first_pid = host.pid
        assert config.read_bytes() == original, "a normal start rewrote host.json"
        host.kill()
        host.wait(timeout=10)

        # Move the installation. The recorded bundled worker is gone, so the known
        # `runtimes/<backend>/ctr-worker` layout is re-resolved for this launch without
        # rewriting the user's document.
        moved = output / "moved"
        package.parents[2].rename(moved)
        moved_exe = moved / "usr/bin/lotus-desktop"
        host = subprocess.Popen([str(moved_exe), str(config)],
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, env=env)
        processes.append(host)
        until("moved host ready", lambda: (state(storage) or {}).get("pid") not in (None, first_pid)
              and state(storage)["state"] == "ready")
        assert state(storage)["policy"]["worker"] == str(
            moved / "runtimes/citnlo/ctr-worker"), state(storage)["policy"]
        assert config.read_bytes() == original, "moving the installation rewrote host.json"
        host.kill()
        host.wait(timeout=10)
        processes.clear()

        # An explicit document is authoritative: a custom worker outside the package is
        # kept, explicit deny survives, and every durable policy field is preserved.
        custom_worker = output / "custom-worker"
        shutil.copy2(worker, custom_worker)
        custom_worker.chmod(0o755)
        asset = output / "fixture.3dsx"
        asset.write_bytes(b"3DSX")
        asset_dir = output / "approved-assets"
        asset_dir.mkdir()
        (asset_dir / "dir.3dsx").write_bytes(b"3DSX")
        scenario = output / "scenario.json"
        scenario.write_text("{}", encoding="utf-8")
        sources = output / "sources"
        sources.mkdir()
        build_root = output / "project"
        build_root.mkdir()
        custom = output / "custom.json"
        custom_document = dict(
            document, worker=str(custom_worker), allow_control=False,
            profile={"graphics_api": 0},
            assets={"homebrew": str(asset)},
            asset_directories={"approved": str(asset_dir)},
            scenarios={"demo": str(scenario)},
            source_roots={"src": {"path": str(sources)}},
            build_profiles={"demo": {
                "root": str(build_root),
                "tool": {"kind": "make", "program": shutil.which("make") or "/bin/sh",
                         "targets": ["all"]},
                "output": "demo.3dsx",
            }},
            max_sessions=3,
            workers={"alt": str(custom_worker)},
            prefer_vulkan=False,
            shader_seed=True,
            artifacts={"max_count": 7, "max_bytes": 1048576, "lease_seconds": 5},
            policy={"workload": "batch", "snapshot_slots": 1},
        )
        custom.write_text(json.dumps(custom_document), encoding="utf-8")
        before_custom = custom.read_bytes()
        assert configure(moved_exe, data, "CITnLO", env) == config
        printed = subprocess.run([str(moved_exe), "--configure-only", str(custom)],
                                 capture_output=True, text=True, timeout=30, env=env)
        assert printed.returncode == 0 and printed.stdout.strip() == str(custom), printed
        assert custom.read_bytes() == before_custom
        custom_storage = Path(custom_document["storage_root"])
        host = subprocess.Popen([str(moved_exe), str(custom)],
                                stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, env=env)
        processes.append(host)
        until("custom host ready", lambda: (state(custom_storage) or {}).get("pid") == host.pid
              and state(custom_storage)["state"] == "ready")
        policy = state(custom_storage)["policy"]
        assert policy["worker"] == str(custom_worker), policy
        assert policy["allow_control"] is False, policy
        assert policy["backend"] == "custom", policy
        assert policy["assets"] == {"homebrew": str(asset)}, policy
        assert policy["asset_directories"] == {"approved": str(asset_dir)}, policy
        assert policy["scenarios"] == {"demo": str(scenario)}, policy
        assert custom.read_bytes() == before_custom, "explicit configuration was rewritten"
        host.kill()
        host.wait(timeout=10)
        processes.clear()

        # A package without runtimes and without a document names the missing path and
        # the remedy instead of falling back.
        empty = make_package(output / "empty-pkg", desktop, worker, backends=())
        busted = subprocess.run([str(empty), "--configure-only", "--data-dir",
                                 str(output / "nested"), "--backend", "CITnLO"],
                                capture_output=True, text=True, timeout=30, env=env)
        assert busted.returncode != 0
        assert "runtimes" in busted.stderr and "install" in busted.stderr, busted.stderr

        # An explicit malformed document is reported intact, never replaced.
        malformed = output / "malformed.json"
        malformed.write_text('{"worker": ', encoding="utf-8")
        before = malformed.read_bytes()
        broken = subprocess.run([str(moved_exe), "--configure-only", str(malformed)],
                                capture_output=True, text=True, timeout=30, env=env)
        assert broken.returncode != 0, broken.stdout
        assert str(malformed) in broken.stderr, broken.stderr
        assert malformed.read_bytes() == before
        unknown = output / "unknown.json"
        unknown.write_text(json.dumps(dict(document, future_field=True)), encoding="utf-8")
        before = unknown.read_bytes()
        refused = subprocess.run([str(moved_exe), "--configure-only", str(unknown)],
                                 capture_output=True, text=True, timeout=30, env=env)
        assert refused.returncode != 0, refused.stdout
        assert "future_field" in refused.stderr, refused.stderr
        assert unknown.read_bytes() == before
        print("Installed launch and configuration resolution: passed", flush=True)
    finally:
        for process in processes:
            if process.poll() is None:
                process.kill()
                process.wait(timeout=10)


if __name__ == "__main__":
    sys.exit(main())
