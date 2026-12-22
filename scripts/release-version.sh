#!/bin/bash
set -euo pipefail
info="${2:-platform/macos/Resources/Info.plist}"
version="$(plutil -extract CFBundleShortVersionString raw "$info")"
tag="${1:-v$version}"
if [[ ! "$tag" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)(-(alpha|beta|rc)\.[0-9]+)?$ ]] || [[ "${BASH_REMATCH[1]}" != "$version" ]]; then
    echo "Expected v$version or a matching prerelease such as v$version-rc.1" >&2
    exit 1
fi
echo "$tag"
