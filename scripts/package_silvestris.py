"""Verify and stage the Silvestris resources embedded in the Lotus desktop.

The desktop now resolves Silvestris from an exact git revision. Fonts and
licenses are staged from that resolved checkout, not from an editable vendor
copy; the revision is recorded in the release manifest.
"""

import hashlib
import json
from pathlib import Path
import shutil
import tomllib

ROOT = Path(__file__).resolve().parents[1]


def stage(desktop, metadata, licenses):
    pins = tomllib.loads((ROOT / "config/pins.toml").read_text(encoding="utf-8"))["silvestris"]
    expected_source = (
        f"git+{pins['repository']}?rev={pins['rev']}#{pins['rev']}"
    )
    desktop_package = next(package for package in metadata["packages"]
                           if package["name"] == "lotus-desktop")
    resolved = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    node = resolved[desktop_package["id"]]
    if "silvestris-ui" not in node["features"]:
        raise ValueError("Portable LOTUS requires a Silvestris desktop build")
    dependency = next(dep for dep in node["deps"] if dep["name"] == "silvestris")
    framework = next(package for package in metadata["packages"]
                     if package["id"] == dependency["pkg"])
    if framework["source"] != expected_source:
        raise ValueError(f"Silvestris build did not use {expected_source}")
    manifest_path = Path(framework["manifest_path"]).resolve()
    if manifest_path.name != "Cargo.toml" or manifest_path.parent.name != "silvestris":
        raise ValueError(f"Unexpected Silvestris manifest path: {manifest_path}")
    source = manifest_path.parents[2]

    fonts = source / "crates/silvestris-fonts/fonts"
    manifest = json.loads((fonts / "manifest.json").read_text(encoding="utf-8"))
    executable = desktop.read_bytes()
    destination = licenses / "silvestris"
    # Stage only the families this build enables. `default-features = false`
    # selects the Aqua and Geist families explicitly; the manifest still
    # describes every family the upstream crate can carry.
    enabled = set(resolved[framework["id"]]["features"])
    staged = []
    for family in manifest["families"]:
        if family["dir"] not in enabled:
            continue
        for face in family["faces"]:
            data = (fonts / face["file"]).read_bytes()
            if hashlib.sha256(data).hexdigest() != face["sha256"] or data not in executable:
                raise ValueError(f"Desktop does not contain the pinned font: {face['file']}")
        notice = destination / family["license"]
        notice.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(fonts / family["license"], notice)
        staged.append(family["dir"])
    if not staged:
        raise ValueError("No enabled font family matched the pinned manifest")
    shutil.copy2(fonts / "manifest.json", destination / "fonts.json")

    # The new Aqua raster masters and Geist command symbols live in the pinned
    # dependency. Stage their provenance and licence documentation; do not copy
    # the artwork itself into Lotus's own assets directory.
    artwork_docs = [
        source / "docs/aqua-icons.md",
        source / "docs/geist-icons.md",
        source / "crates/silvestris-runtime/icons/lucide/LICENSE",
    ]
    masters = sorted((source / "crates/silvestris-runtime/icons/aqua").glob("*.png"))
    if not masters:
        raise ValueError("Pinned Silvestris checkout has no Aqua raster masters")
    for document in artwork_docs:
        target = destination / document.name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(document, target)

    # The default build draws generic settings categories with Silvestris
    # artwork. Only the Lotus-owned assets still embedded in it are the window
    # mark and the two debugger/session silhouettes with no honest framework
    # role. The remaining prefs/*.svg files belong to the rollback renderer.
    assets = ROOT / "crates/desktop/assets"
    art = [
        assets / "lotus.png",
        assets / "prefs/sessions.svg",
        assets / "prefs/debugging.svg",
    ]
    hashes = {}
    for path in art:
        data = path.read_bytes()
        if data not in executable:
            raise ValueError(f"Desktop does not contain the pinned artwork: {path.name}")
        hashes[path.relative_to(assets).as_posix()] = hashlib.sha256(data).hexdigest()
    return {"revision": pins["rev"], "source": expected_source,
            "embedded_art_sha256": hashes,
            "staged_font_families": staged,
            "aqua_master_count": len(masters),
            "artwork_provenance": [path.name for path in artwork_docs]}
