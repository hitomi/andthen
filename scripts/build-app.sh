#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

assets=platform/macos/Resources
bundle="${ANDTHEN_OUTPUT_DIR:-$PWD/dist}/AndThen Next.app"
contents="$bundle/Contents"
export MACOSX_DEPLOYMENT_TARGET
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw "$assets/Info.plist")"
cargo build --locked --release

mkdir -p "$contents/MacOS" "$contents/Resources"
install -m 755 "${CARGO_TARGET_DIR:-target}/release/andthen-next" "$contents/MacOS/AndThen Next"
install -m 644 "$assets/Info.plist" "$contents/Info.plist"
install -m 644 LICENSE LICENSE-LUCIDE LICENSE-PADDLEOCR "$contents/Resources/"
for file in locales/*.yml; do
    mkdir -p "$contents/Resources/$(basename "$file" .yml).lproj"
done

xcrun actool "$assets/AppIcon.icon" "$assets/Assets.xcassets" \
    --platform macosx --target-device mac --minimum-deployment-target "$MACOSX_DEPLOYMENT_TARGET" \
    --app-icon AppIcon --compile "$contents/Resources" \
    --output-partial-info-plist "$contents/Icons.plist"
(
    cd "$contents"
    /usr/libexec/PlistBuddy -c 'Merge Icons.plist' Info.plist
    rm Icons.plist
)

identity="${ANDTHEN_SIGN_IDENTITY:-}"
if [[ -z "$identity" && -f .andthen-signing-identity ]]; then
    identity="$(<.andthen-signing-identity)"
fi
codesign --force --sign "${identity:--}" --timestamp=none "$bundle"
codesign --verify --strict "$bundle"
echo "$bundle"
