#!/bin/bash
set -euo pipefail
assets=platform/macos/Resources
mkdir -p "$1"
# actool requires a partial plist for app icons. Both bundles use the same
# icon keys from Info.plist, which dx reads directly before signing.
partial=$(mktemp)
trap 'rm -f "$partial"' EXIT
xcrun actool "$assets/AppIcon.icon" "$assets/Assets.xcassets" \
    --platform macosx --target-device mac --output-format human-readable-text \
    --minimum-deployment-target "$(plutil -extract LSMinimumSystemVersion raw "$assets/Info.plist")" \
    --app-icon "$(plutil -extract CFBundleIconName raw "$assets/Info.plist")" \
    --output-partial-info-plist "$partial" --compile "$1"
