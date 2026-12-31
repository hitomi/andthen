#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."

assets=platform/macos/Resources
bundle="${ANDTHEN_OUTPUT_DIR:-$PWD/dist}/AndThen.app"
contents="$bundle/Contents"
export MACOSX_DEPLOYMENT_TARGET
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw "$assets/Info.plist")"
cargo build --locked --release

mkdir -p "$contents/MacOS"
install -m 755 "${CARGO_TARGET_DIR:-target}/release/andthen" "$contents/MacOS/AndThen"
install -m 644 "$assets/Info.plist" "$contents/Info.plist"
plutil -replace CFBundleExecutable -string AndThen "$contents/Info.plist"
scripts/macos-resources.sh "$contents/Resources"
install -m 644 LICENSE LICENSE-LUCIDE LICENSE-PADDLEOCR "$contents/Resources/"
for file in locales/*.yml; do
    mkdir -p "$contents/Resources/$(basename "$file" .yml).lproj"
done

identity="${ANDTHEN_SIGN_IDENTITY:-}"
if [[ -z "$identity" && -f .andthen-signing-identity ]]; then
    identity="$(<.andthen-signing-identity)"
fi
codesign --force --sign "${identity:--}" --timestamp=none "$bundle"
codesign --verify --strict "$bundle"
echo "$bundle"
