#!/bin/bash
# Generate a new release identity once, never on the CI runner.
set -euo pipefail
umask 077
out="${1:?Usage: create-release-certificate.sh /path/outside/repo/AndThen.p12}"
[[ "$out" == /*.p12 && ! -e "$out" && ! -L "$out" ]] || {
    echo 'Choose an unused absolute .p12 path.' >&2
    exit 1
}
parent="$(cd "$(dirname "$out")" && pwd -P)"
repo="$(cd "$(dirname "$0")/.." && pwd -P)"
[[ "$parent/" != "$repo/"* ]] || { echo 'Keep the signing key outside the repository.' >&2; exit 1; }
if [[ -z "${ANDTHEN_P12_PASSWORD:-}" ]]; then
    read -rs -p 'New signing certificate password: ' ANDTHEN_P12_PASSWORD
    echo
fi
[[ ${#ANDTHEN_P12_PASSWORD} -ge 20 ]] || { echo 'Use at least 20 characters.' >&2; exit 1; }
export ANDTHEN_P12_PASSWORD
work="$(mktemp -d "${TMPDIR:-/tmp}/andthen-cert.XXXXXXXX")"
trap 'rm -rf "$work"' EXIT
cat > "$work/code.cnf" <<'EOF'
[req]
prompt = no
distinguished_name = subject
x509_extensions = signing
[subject]
CN = AndThen Release
[signing]
basicConstraints = critical,CA:FALSE
keyUsage = critical,digitalSignature
extendedKeyUsage = critical,codeSigning
subjectKeyIdentifier = hash
EOF
/usr/bin/openssl req -new -x509 -newkey rsa:3072 -sha256 -days 3650 \
    -config "$work/code.cnf" -keyout "$work/key.pem" -out "$work/cert.pem" \
    -passout env:ANDTHEN_P12_PASSWORD
/usr/bin/openssl pkcs12 -export -name 'AndThen Release' -inkey "$work/key.pem" -in "$work/cert.pem" \
    -passin env:ANDTHEN_P12_PASSWORD -passout env:ANDTHEN_P12_PASSWORD -out "$work/release.p12"
( set -C; cat "$work/release.p12" > "$out" )
/usr/bin/openssl x509 -in "$work/cert.pem" -noout -fingerprint -sha256 -enddate
