"""Collect the platform-specific dependency inventory without local source paths."""

import json
from pathlib import Path
import re
import sys


def notices(package):
    root = Path(package["manifest_path"]).parent
    files = sorted(
        item for item in root.iterdir()
        if item.is_file() and re.fullmatch(
            r"(?:LICEN[CS]E|COPYING|NOTICE|UNLICENSE)(?:[._-].*)?", item.name, re.I
        )
    )
    if package["name"] == "rquickjs-sys":
        files.append(root / "quickjs" / "LICENSE")
    if package["name"] == "qrcodegen":
        source = (root / "src" / "lib.rs").read_text(encoding="utf-8")
        notice = re.match(r"/\*.*?\*/", source, re.S)
        if not notice:
            raise ValueError("Missing qrcodegen license header")
        yield notice.group()
    for file in files:
        yield file.read_text(encoding="utf-8", errors="replace").strip()


packages = json.load(sys.stdin)["packages"]
for package in sorted(packages, key=lambda p: (p["name"], p["version"])):
    if package["source"]:
        print(f'===== {package["name"]} {package["version"]} - {package["license"] or "see upstream"} =====')
        for text in notices(package):
            print(text)
        print()
