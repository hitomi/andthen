#!/bin/bash
export MACOSX_DEPLOYMENT_TARGET
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw platform/macos/Resources/Info.plist)"

# SwiftPM owns the platform archive. Cargo owns the executable and the worker.
build_rust_desktop() {
    local stage="$PWD/.build/desktop/$configuration"
    local target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
    local args=(--locked --target-dir "$target_dir") file
    local swift_dir sdk archive digest binding
    if [[ "$configuration" = release ]]; then args+=(--release); fi
    mkdir -p "$stage"
    build_args+=(--scratch-path "$PWD/.build/content-adapter")
    swift build "${build_args[@]}" --product AndThenMac
    archive="$(swift build "${build_args[@]}" --show-bin-path)/libAndThenMac.a"
    # Check the native archive before linking Rust, which legitimately uses SQLite.
    python3 scripts/check-rust-exports.py --adapter "$archive" || return 1
    # Cargo does not fingerprint a linker input outside the workspace.
    # Change its name with its bytes to relink on Swift-only edits.
    digest="$(shasum -a 256 "$archive" | cut -d' ' -f1)"
    binding="$stage/libAndThenMac-$digest.a"
    ln -sf "$archive" "$binding"
    find "$stage" -type l -name 'libAndThenMac-*.a' ! -name "libAndThenMac-$digest.a" -delete
    swift_dir="$(dirname "$(xcrun -f swiftc)")/../lib/swift/macosx"
    sdk="$(xcrun --sdk macosx --show-sdk-path)"
    cargo rustc "${args[@]}" -p andthen-desktop --bin andthen-mac --features mac-adapter -- \
        -L "native=$swift_dir" -L "native=$sdk/usr/lib/swift" \
        -C link-arg=-Xlinker -C link-arg=-force_load -C link-arg=-Xlinker -C "link-arg=$binding" \
        -C link-arg=-Wl,-rpath,/usr/lib/swift -C link-arg=-framework -C link-arg=AVKit
    cargo build "${args[@]}" -p andthen-worker
    for file in andthen-mac andthen-worker; do
        if [[ "$(lipo -archs "$target_dir/$configuration/$file")" != arm64 ]]; then
            echo "Expected an arm64-only $file." >&2
            exit 1
        fi
        cp "$target_dir/$configuration/$file" "$stage/$file"
    done
}

install_rust_desktop() {
    local stage="$PWD/.build/desktop/$configuration"
    mkdir -p "$bundle/Contents/Helpers"
    # The desktop executable links its device adapter statically.
    rm -f "$bundle/Contents/Frameworks/libandthen_desktop.dylib"
    install -m 755 "$stage/andthen-worker" "$bundle/Contents/Helpers/"
    install -m 644 LICENSE crates/desktop/LICENSE-LUCIDE "$bundle/Contents/Resources/"
    cargo metadata --locked --format-version 1 --filter-platform aarch64-apple-darwin |
        python3 scripts/rust-notices.py > "$bundle/Contents/Resources/ThirdPartyNotices.txt"
    codesign --force --sign "${identity:--}" --timestamp=none "$bundle/Contents/Helpers/andthen-worker"
}
