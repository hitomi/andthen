#!/bin/bash
export MACOSX_DEPLOYMENT_TARGET
MACOSX_DEPLOYMENT_TARGET="$(plutil -extract LSMinimumSystemVersion raw platform/macos/Resources/Info.plist)"

# SwiftPM owns the platform archive. Cargo owns the executable and the worker.
build_rust_desktop() {
    local stage="$PWD/.build/desktop/$configuration"
    local target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
    local args=(--locked --target-dir "$target_dir") targets=() arch file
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
    local slices=(host)
    if [[ "${ANDTHEN_UNIVERSAL:-0}" == 1 ]]; then
        slices=(aarch64-apple-darwin x86_64-apple-darwin)
    fi
    for arch in "${slices[@]}"; do
        local options=("${args[@]}")
        if [[ "$arch" = host ]]; then
            targets+=("$target_dir/$configuration")
        else
            options+=(--target "$arch")
            targets+=("$target_dir/$arch/$configuration")
        fi
        cargo rustc "${options[@]}" -p andthen-desktop --bin andthen-mac --features mac-adapter -- \
            -L "native=$swift_dir" -L "native=$sdk/usr/lib/swift" \
            -C link-arg=-Xlinker -C link-arg=-force_load -C link-arg=-Xlinker -C "link-arg=$binding" \
            -C link-arg=-Wl,-rpath,/usr/lib/swift -C link-arg=-framework -C link-arg=AVKit
        cargo build "${options[@]}" -p andthen-worker
    done
    for file in andthen-mac andthen-worker; do
        if [[ "${#targets[@]}" -eq 2 ]]; then
            lipo -create "${targets[0]}/$file" "${targets[1]}/$file" -output "$stage/$file"
        else
            cp "${targets[0]}/$file" "$stage/$file"
        fi
    done
}

install_rust_desktop() {
    local stage="$PWD/.build/desktop/$configuration"
    mkdir -p "$bundle/Contents/Helpers"
    # The desktop executable links its device adapter statically.
    rm -f "$bundle/Contents/Frameworks/libandthen_desktop.dylib"
    install -m 755 "$stage/andthen-worker" "$bundle/Contents/Helpers/"
    install -m 644 LICENSE crates/desktop/LICENSE-LUCIDE "$bundle/Contents/Resources/"
    cargo metadata --locked --format-version 1 --filter-platform "$(rustc -vV | awk '/^host:/ {print $2}')" |
        python3 scripts/rust-notices.py > "$bundle/Contents/Resources/ThirdPartyNotices.txt"
    codesign --force --sign "${identity:--}" --timestamp=none "$bundle/Contents/Helpers/andthen-worker"
}
