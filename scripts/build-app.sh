#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
configuration="${1:-release}"
identity="${ANDTHEN_SIGN_IDENTITY:-}"
if [[ -z "$identity" && -f .andthen-signing-identity ]]; then
    identity="$(<.andthen-signing-identity)"
    if [[ ! "$identity" =~ ^[[:xdigit:]]{40}$ ]]; then
        echo "Invalid local signing certificate fingerprint." >&2
        exit 1
    fi
fi
build_args=(-c "$configuration")
if [[ "${ANDTHEN_UNIVERSAL:-0}" == 1 ]]; then
    build_args+=(--arch arm64 --arch x86_64)
fi
swift build "${build_args[@]}" --product AndThen
binary="$(swift build "${build_args[@]}" --show-bin-path)/AndThen"
if [[ "${ANDTHEN_UNIVERSAL:-0}" == 1 ]]; then
    for arch in arm64 x86_64; do lipo "$binary" -verify_arch "$arch"; done
fi
bundle="${ANDTHEN_OUTPUT_DIR:-$PWD/dist}/AndThen.app"
# Check the linked binary as well as Info.plist. An older SDK marker can
# select the compatibility appearance even on a new Mac.
minimum="$(plutil -extract LSMinimumSystemVersion raw Resources/Info.plist)"
if ! xcrun vtool -show-build "$binary" | awk -v expected="$minimum" '
    $1 == "minos" { minos = $2 }
    $1 == "sdk" { sdk = $2 }
    END { exit !(minos == expected && minos + 0 >= 26 && sdk + 0 >= 26) }
'; then
    echo "Expected deployment target $minimum and macOS 26 or later for Liquid Glass." >&2
    exit 1
fi
if ! otool -L "$binary" | grep -F '/AVKit.framework/' >/dev/null; then
    echo "The app must link AVKit for inline recording playback." >&2
    exit 1
fi
mkdir -p "$bundle/Contents/MacOS" "$bundle/Contents/Resources"
install -m 755 "$binary" "$bundle/Contents/MacOS/AndThen"
install -m 644 Resources/Info.plist "$bundle/Contents/Info.plist"
# SwiftUI, AppKit and the system permission prompts all consult the main bundle.
for locale in zh-Hans en; do
    destination="$bundle/Contents/Resources/$locale.lproj"
    mkdir -p "$destination"
    for table in Localizable.strings Library.strings InfoPlist.strings; do
        resource="Resources/$locale.lproj/$table"
        plutil -lint "$resource"
        install -m 644 "$resource" "$destination/$table"
    done
done
# Compile the layered app icon and the template menu image into the main bundle.
xcrun actool Resources/AppIcon.icon Resources/Assets.xcassets \
    --platform macosx --target-device mac --minimum-deployment-target "$minimum" \
    --app-icon AppIcon --compile "$bundle/Contents/Resources" \
    --output-partial-info-plist "$bundle/Contents/Icons.plist" \
    --output-format human-readable-text --warnings --notices
(
    cd "$bundle/Contents"
    /usr/libexec/PlistBuddy -c 'Merge Icons.plist' Info.plist
    rm Icons.plist
)
plutil -lint "$bundle/Contents/Info.plist"
codesign --force --sign "${identity:--}" --identifier app.hitomi.AndThen --timestamp=none "$bundle"
codesign --verify --strict "$bundle"
printf '%s\n' "$bundle"
