"""Reclaim superseded dx builds in this checkout's desktop-dev profile."""

import re
import shutil
import stat
import sys
from pathlib import Path


def hardlinks(files):
    # rustc shares objects, bitcode and metadata with its incremental cache.
    inodes = set()
    for path in files:
        info = path.lstat()
        if stat.S_ISREG(info.st_mode) and info.st_nlink > 1 and info.st_ino:
            inodes.add(info.st_ino)
    return inodes


def prune(session):
    # Despite the suffix, dx 0.7.10 writes one linker argument per line.
    link = session / "link_args.json"
    args = link.read_text().splitlines()
    libs = [arg for arg in args if arg.endswith(".rlib")]
    live = {Path(arg).parent.parent for arg in args if arg.endswith((".rlib", ".o", ".obj"))}
    app = [unit for unit in live if unit.parent.name == "andthen-next"]
    if len(app) != 2 or app[0].parent != app[1].parent:
        return
    build = app[0].parent.parent
    profile = build.parent
    target = Path(__file__).resolve().parents[1] / "target"
    if profile.parent.parent != target or profile.resolve() != profile:
        return
    if profile.name != "desktop-dev" or build.name != "build":
        return

    # A successful full link rewrites its manifest, even if the archive was reused.
    cutoff = link.stat().st_mtime_ns
    manifests = [
        f for f in profile.glob("rlibs-*.txt") if re.fullmatch(r"rlibs-[a-f0-9]{8}\.txt", f.name)
    ]
    current = [f for f in manifests if f.stat().st_mtime_ns >= cutoff]
    if len(current) != 1 or current[0].read_text().splitlines() != libs:
        return

    old = set()
    pairs = []
    for manifest in manifests:
        if manifest == current[0]:
            continue
        archive = profile / f"libdeps-{manifest.stem.split('-')[1]}.a"
        if not archive.is_file() or archive.stat().st_mtime_ns >= cutoff:
            continue
        units = {Path(line).parent.parent for line in manifest.read_text().splitlines()}
        if any(unit.parent == build / "andthen-next" for unit in units):
            old.update(units)
            pairs.append((archive, manifest))

    # Only touch previously linked libraries and this app's old binary fingerprints.
    old.update(f.parents[1] for f in build.glob("andthen-next/*/fingerprint/bin-andthen-next.json"))
    stale_units = []
    obsolete = set()
    for unit in old - live:
        if unit.parent.parent != build or not re.fullmatch(r"[a-f0-9]{16}", unit.name):
            continue
        out = unit / "out"
        if out.resolve() != out or not out.is_dir() or (unit / "run").exists():
            continue
        if out.stat().st_mtime_ns >= cutoff:
            continue
        obsolete.update(hardlinks(out.iterdir()))
        stale_units.append(unit)

    if obsolete:
        for unit in live:
            if unit.parent.parent == build:
                obsolete.difference_update(hardlinks((unit / "out").glob("*")))
        for cache in profile.glob("incremental/*"):
            if not cache.is_dir() or cache.resolve() != cache or cache.stat().st_mtime_ns >= cutoff:
                continue
            linked = hardlinks(cache.glob("*/*"))
            if linked and linked <= obsolete:
                shutil.rmtree(cache)

    for unit in stale_units:
        shutil.rmtree(unit)
    for archive, manifest in pairs:
        archive.unlink()
        manifest.unlink()
    if pairs:
        print(f"dx cache cleanup removed {len(pairs)} obsolete archive(s)")


if __name__ == "__main__":
    try:
        prune(Path(sys.argv[1]))
    except OSError as err:
        print(f"Skipping dx cache cleanup: {err}", file=sys.stderr)
