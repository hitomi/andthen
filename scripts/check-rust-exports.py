"""Check production Swift imports and Rust device exports."""
import argparse
import re
import subprocess
import sys


# Remaining native calls into Rust. A new binding needs an explicit boundary
# review. Keep the exact names here so a new database, UI or application bridge
# cannot enter the shipping archive by choosing an unrecognized prefix.
ADAPTER_IMPORTS = set("""
capture_install capture_frozen capture_pixels
movie_boundary movie_track movie_ended movie_feed_release movie_filter movie_inspect
movie_started movie_unbind movie_vacant
pin_decoder_bind
recorder_event recorder_failure
recorder_install recorder_observe recorder_still
recording_playable recording_release
""".split())


def public_calls():
    headers = '#include "platform/macos/adapter/Sources/CAndThenDesktop/include/AndThenDesktop.h"\n'
    content = subprocess.check_output(
        ["xcrun", "clang", "-E", "-P", "-x", "c", "-"], input=headers, text=True
    )
    return set(re.findall(r"\bandthen_(\w+)\s*\(", content))


def require_exact(source, actual, expected):
    if actual != expected:
        sys.exit(
            f"{source} differs from the reviewed interface. "
            f"Unexpected: {sorted(actual - expected)}. "
            f"Missing: {sorted(expected - actual)}."
        )


def check(binary, *, adapter):
    require_exact("Production declarations", public_calls(), ADAPTER_IMPORTS)
    expected = ADAPTER_IMPORTS
    archs = subprocess.check_output(["xcrun", "lipo", "-archs", binary], text=True).split()
    if not archs:
        sys.exit(f"No architectures found in {binary}")
    for arch in archs:
        symbols = subprocess.check_output(
            ["xcrun", "nm", "-arch", arch, "-uj" if adapter else "-gUj", binary],
            text=True,
        )
        if adapter and re.search(r"^_sqlite3(?:_|$)", symbols, re.MULTILINE):
            sys.exit(f"{arch} AndThenMac imports SQLite directly")
        actual = set(re.findall(r"^_andthen_(\w+)$", symbols, re.MULTILINE))
        role = "AndThenMac imports" if adapter else "Rust exports"
        require_exact(f"{arch} {role}", actual, expected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--adapter", action="store_true", help="inspect the Swift platform archive")
    mode.add_argument("--production-lib", action="store_true", help="inspect the mac-adapter Rust cdylib")
    parser.add_argument("binary")
    args = parser.parse_args()
    check(args.binary, adapter=args.adapter)
