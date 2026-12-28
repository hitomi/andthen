#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
# Only dx's launch after a full build gets this flag.
export ANDTHEN_PRUNE_DX=1
if [[ "$(uname -s)" == Darwin ]]; then
    identity="${ANDTHEN_SIGN_IDENTITY:-}"
    if [[ -z "$identity" && -f .andthen-signing-identity ]]; then
        identity="$(<.andthen-signing-identity)"
    fi
    if [[ -n "$identity" ]]; then
        # Remove dx 0.7.10 patch leftovers before sealing the development bundle.
        app="${CARGO_TARGET_DIR:-target}/dx/andthen-next/debug/macos/AndthenNext.app"
        rm -f "$app/index.html" "$app/Contents/MacOS/stub.o" \
            "$app/Contents/MacOS"/libandthen-next-patch-[0-9]*.dylib
        mkdir -p .build/hot
        export ANDTHEN_DEV_LOG="$PWD/.build/hot/app.log"
        export ANDTHEN_DEV_APP="$app"
        # Explicit entitlements keep dx from looking for a provisioning profile.
        set -- --codesign true --apple-team-id "$identity" \
            --apple-entitlements "$PWD/platform/macos/Development.entitlements" "$@"
    fi
fi

exec dx serve --desktop --hot-patch --features hot-reload --always-on-top false "$@"
