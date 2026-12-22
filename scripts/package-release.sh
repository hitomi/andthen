#!/bin/bash
# Sign a completed build using a disposable keychain. Do not compile with secrets present.
set -euo pipefail
umask 077
app="${1:?Expected path to AndThen.app}"
dest="${2:?Expected new output directory}"
tag="${3:-}"
: "${ANDTHEN_P12_BASE64:?Missing release certificate}"
: "${ANDTHEN_P12_PASSWORD:?Missing certificate password}"
[[ "$(basename "$app")" == AndThen.app && -d "$app" && ! -e "$dest" ]] || {
    echo 'Expected AndThen.app and a new output directory.' >&2; exit 1
}
info="$app/Contents/Info.plist"
scripts="$(cd "$(dirname "$0")" && pwd)"
tag="$("$scripts/release-version.sh" "$tag" "$info")"
[[ "$(plutil -extract CFBundleIdentifier raw "$info")" == app.hitomi.AndThen ]]
nested=(Helpers/andthen-worker)
for part in MacOS/AndThen "${nested[@]}"; do
    if [[ "$(lipo -archs "$app/Contents/$part")" != arm64 ]]; then
        echo "Expected an arm64-only $part." >&2
        exit 1
    fi
done
work="$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/andthen-sign.XXXXXXXX")"
keychain="$work/signing.keychain-db"
cleanup() {
    if [[ -f "$keychain" ]]; then security delete-keychain "$keychain" >/dev/null; fi
    rm -rf "$work"
}
trap cleanup EXIT
printf '%s' "$ANDTHEN_P12_BASE64" | /usr/bin/base64 -D > "$work/signing.p12"
unset ANDTHEN_P12_BASE64
/usr/bin/openssl pkcs12 -in "$work/signing.p12" -passin env:ANDTHEN_P12_PASSWORD -clcerts -nokeys \
    | /usr/bin/openssl x509 -outform DER -out "$work/leaf.der"
/usr/bin/openssl x509 -inform DER -in "$work/leaf.der" -checkend 0 -noout
expected="$(<"$scripts/../.github/release-certificate.sha256")"
if [[ "$(shasum -a 256 "$work/leaf.der" | awk '{print $1}')" != "$expected" ]]; then
    echo 'Signing certificate does not match the pinned release fingerprint.' >&2
    exit 1
fi
# codesign selects identities by their 40-character certificate fingerprint.
identity="$(shasum -a 1 "$work/leaf.der" | awk '{print toupper($1)}')"
password="$(/usr/bin/openssl rand -hex 32)"
security create-keychain -p "$password" "$keychain"
security unlock-keychain -p "$password" "$keychain"
security import "$work/signing.p12" -k "$keychain" -P "$ANDTHEN_P12_PASSWORD" -T /usr/bin/codesign
unset ANDTHEN_P12_PASSWORD
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
unset password
for part in "${nested[@]}"; do
    codesign --force --keychain "$keychain" --sign "$identity" --timestamp=none "$app/Contents/$part"
done
codesign --force --keychain "$keychain" --sign "$identity" --timestamp=none --identifier app.hitomi.AndThen "$app"
security delete-keychain "$keychain"
codesign --verify --deep --strict --all-architectures "$app"

archive="AndThen-$tag-macOS-arm64.zip"
ditto -c -k --sequesterRsrc --keepParent "$app" "$work/$archive"
ditto -x -k "$work/$archive" "$work/check"
unpacked="$work/check/AndThen.app"
codesign --verify --deep --strict --all-architectures "$unpacked"
for binary in "$unpacked" "$unpacked/Contents/${nested[0]}"; do
    prefix="$work/$(basename "$binary")-"
    codesign -d --arch arm64 --extract-certificates="$prefix" "$binary"
    cmp "$work/leaf.der" "${prefix}0"
done
mkdir "$dest"
mv "$work/$archive" "$dest/"
(cd "$dest" && shasum -a 256 "$archive" > "$archive.sha256" && shasum -a 256 -c "$archive.sha256")
/usr/bin/openssl x509 -inform DER -in "$work/leaf.der" -noout -fingerprint -sha256
