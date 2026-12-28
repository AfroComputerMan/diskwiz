#!/bin/sh
set -eu
keys=${DISKWIZ_KEYS:-$HOME/.local/share/diskwiz}
chain=$keys/sign.keychain-db
if [ ! -f "$chain" ]; then
    umask 077
    mkdir -p "$keys"
    if [ ! -f "$keys/sign.p12" ]; then
        tmp=$(mktemp -d)
        /usr/bin/openssl rand -hex 24 > "$keys/sign.pass"
        printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=%s\n[ext]\nbasicConstraints=critical,CA:false\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=critical,codeSigning\n' "${DISKWIZ_SIGNER:-DiskWiz local build}" > "$tmp/cert.cnf"
        /usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 7300 -config "$tmp/cert.cnf" -keyout "$tmp/key.pem" -out "$tmp/cert.pem" 2>/dev/null
        /usr/bin/openssl pkcs12 -export -inkey "$tmp/key.pem" -in "$tmp/cert.pem" -passout "file:$keys/sign.pass" -out "$keys/sign.p12"
        rm -rf "$tmp"
    fi
    pass=$(cat "$keys/sign.pass")
    security create-keychain -p "$pass" "$chain"
    security import "$keys/sign.p12" -k "$chain" -P "$pass" -T /usr/bin/codesign >/dev/null
    security set-key-partition-list -S apple-tool:,apple: -s -k "$pass" "$chain" >/dev/null
fi
security unlock-keychain -p "$(cat "$keys/sign.pass")" "$chain"
who=$(security find-identity -p codesigning "$chain" | awk '$1 == "1)" { print $2; exit }')
sign() { codesign --force --options runtime --keychain "$chain" --sign "$who" "$@"; }
if ! sign "$@" 2>/dev/null; then
    listed=$(security list-keychains -d user)
    trap 'printf %s "$listed" | xargs security list-keychains -d user -s' EXIT
    trap 'exit 130' INT TERM HUP
    printf '%s "%s"' "$listed" "$chain" | xargs security list-keychains -d user -s
    sign "$@"
fi
