"""Archive committed LOTUS and recursive native submodule sources, without user data."""
import argparse
import json
from pathlib import Path
import shutil
import stat
import subprocess
import tarfile
import tomllib
import zipfile


def archive(destination, repository, revision, prefix):
    process = subprocess.Popen(["git", "-C", str(repository), "archive", "--format=tar", revision],
                               stdout=subprocess.PIPE)
    with tarfile.open(fileobj=process.stdout, mode="r|") as source:
        for member in source:
            if member.isfile():
                with source.extractfile(member) as content, destination.open(prefix + member.name, "w") as output:
                    shutil.copyfileobj(content, output)
            elif member.issym():
                entry = zipfile.ZipInfo(prefix + member.name)
                entry.create_system = 3
                entry.external_attr = (stat.S_IFLNK | 0o777) << 16
                destination.writestr(entry, member.linkname.encode("utf-8"))
    # tarfile stops at its end marker. Drain Git's trailing tar padding before
    # waiting: otherwise a full Windows pipe can leave git archive blocked.
    while process.stdout.read(65536):
        pass
    process.stdout.close()
    if process.wait() != 0:
        raise RuntimeError(f"Source archive failed: {repository}")
    tree = subprocess.check_output(["git", "-C", str(repository), "ls-tree", "-r", "-z", revision])
    for entry in tree.split(b"\0"):
        if entry.startswith(b"160000 "):
            metadata, name = entry.split(b"\t", 1)
            path = name.decode("utf-8")
            archive(destination, repository / path, metadata.split()[2].decode(), prefix + path + "/")


def silvestris_checkout(root, pins, override):
    """Locate the clean checkout Cargo resolved for the pinned revision.

    An explicit checkout is used only as a packaging input. Its HEAD is checked
    when it is a Git checkout; the build itself never uses it as a path
    dependency.
    """
    checkout = override
    if checkout is None:
        metadata = json.loads(subprocess.check_output(
            ["cargo", "metadata", "--format-version", "1", "--offline", "--locked"],
            cwd=root, text=True, encoding="utf-8", errors="replace"))
        source = (f"git+{pins['repository']}?rev={pins['rev']}#{pins['rev']}")
        framework = next(package for package in metadata["packages"]
                         if package["name"] == "silvestris" and package["source"] == source)
        checkout = Path(framework["manifest_path"]).resolve().parents[2]
    if (checkout / ".git").exists():
        head = subprocess.check_output(["git", "-C", str(checkout), "rev-parse", "HEAD"],
                                       text=True).strip()
        if head != pins["rev"]:
            raise ValueError(f"Silvestris checkout is {head}, not {pins['rev']}")
    return checkout


def add_silvestris(destination, checkout):
    """Copy the clean pinned source as release material, never as Cargo input."""
    prefix = "LOTUS-source/vendor/silvestris/"
    seen = set()
    for path in sorted(checkout.rglob("*")):
        if path.is_symlink() or not path.is_file():
            continue
        if any(part in {".git", "target", "__pycache__"}
               for part in path.relative_to(checkout).parts):
            continue
        name = prefix + path.relative_to(checkout).as_posix()
        if name in seen:
            continue
        seen.add(name)
        entry = zipfile.ZipInfo(name)
        entry.compress_type = zipfile.ZIP_DEFLATED
        destination.writestr(entry, path.read_bytes())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("--experimental-source", type=Path, help="CITnLO checkout with recursive submodules")
    parser.add_argument("--silvestris-source", type=Path,
                        help="clean checkout of the pinned Silvestris revision")
    args = parser.parse_args()
    if args.output.exists():
        raise FileExistsError(args.output)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    root = Path(__file__).resolve().parents[1]
    all_pins = tomllib.loads((root / "config/pins.toml").read_text(encoding="utf-8"))
    pins = all_pins["azahar"]
    with zipfile.ZipFile(args.output, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6) as destination:
        archive(destination, root, "HEAD", "LOTUS-source/")
        if args.experimental_source:
            archive(destination, args.experimental_source, pins["experimental_commit"],
                    "LOTUS-source/vendor/citnlo/")
        add_silvestris(destination, silvestris_checkout(root, all_pins["silvestris"],
                                                        args.silvestris_source))
    print(args.output)


if __name__ == "__main__":
    main()
