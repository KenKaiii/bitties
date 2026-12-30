#!/bin/bash
set -euo pipefail
umask 077

require_identity() {
    [[ ${MAC_TEAM_ID:-} =~ ^[A-Z0-9]{10}$ && ${ELECTROBUN_DEVELOPER_ID:-} =~ ^[A-F0-9]{40}$ ]] || {
        echo 'Expected Apple team and Developer ID Application certificate fingerprint' >&2
        exit 1
    }
}

verify_signature() {
    local path=$1 details requirement
    requirement="anchor apple generic and certificate leaf = H\"$ELECTROBUN_DEVELOPER_ID\" and certificate leaf[subject.OU] = \"$MAC_TEAM_ID\" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"
    codesign --verify --strict -R="${requirement}" "$path"
    details=$(codesign -dv --verbose=4 "$path" 2>&1)
    grep -q '^Timestamp=' <<< "$details"
    if [[ $path != *.dmg ]]; then
        grep -Eq 'flags=.*\(.*runtime.*\)' <<< "$details"
    fi
}

verify_entitlements() {
    codesign -d --entitlements - --xml "$1" | python3 -c '
import plistlib, sys
values = plistlib.loads(sys.stdin.buffer.read())
required = {"com.apple.security.device.audio-input"}
if sys.argv[1] != "helper":
    required.add("com.apple.security.automation.apple-events")
if any(values.get(k) is not True for k in required) or any(k not in required and v is not False for k,v in values.items()):
    sys.exit("Unexpected hardened runtime entitlements")' "$2"
}

if [[ ${1:-} == sign-helper ]]; then
    require_identity
    [[ ${BITTIES_RELEASE_MODE:-} == mac-sign && $2 == */out/dictation-helper ]]
    codesign --force --timestamp --options runtime --entitlements scripts/helper-entitlements.plist \
        --sign "$ELECTROBUN_DEVELOPER_ID" "$2"
    verify_signature "$2"
    verify_entitlements "$2" helper
    # The notary service cannot see through Rust's include_bytes!.
    ditto -c -k --keepParent "$2" "$BITTIES_MAC_TEMP/helper.zip"
    xcrun notarytool submit "$BITTIES_MAC_TEMP/helper.zip" --key "$ELECTROBUN_APPLEAPIKEYPATH" \
        --key-id "$ELECTROBUN_APPLEAPIKEY" --issuer "$ELECTROBUN_APPLEAPIISSUER" --wait --output-format json |
        python3 -c 'import json,sys; sys.exit(json.load(sys.stdin)["status"] != "Accepted")'
    exit 0
fi

case ${1:-} in
    verify)
        require_identity
        verify_signature "$2"
        exit 0
        ;;
    sign)
        require_identity
        : "${MAC_P12_BASE64:?}" "${MAC_P12_PASSWORD:?}" "${MAC_API_KEY_BASE64:?}"
        : "${ELECTROBUN_APPLEAPIKEY:?}" "${ELECTROBUN_APPLEAPIISSUER:?}"
        [[ ${RUNNER_ENVIRONMENT:-} == github-hosted && ${GITHUB_REF:-} == refs/heads/main ]]
        ;;
    rehearse) ;;
    *) exit 2 ;;
esac
[[ $(uname -sm) == 'Darwin arm64' && ! -e build && ! -e artifacts ]]
export BITTIES_RELEASE_MODE="mac-$1"
work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/bitties.XXXXXXXX")
keychain="$work/sign.keychain-db"
mounted=false
created=false
cleanup() {
    local result=$?
    trap - EXIT
    if $mounted; then hdiutil detach "$work/mount" || result=1; fi
    if $created; then
        security list-keychains -d user -s "${previous[@]}" || result=1
        security delete-keychain "$keychain" || result=1
    fi
    # Never recurse into a mount if detach failed.
    if ! mount | grep -F " on $work/mount " >/dev/null; then rm -rf -- "$work"; fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 1' INT TERM HUP
if [[ $1 == sign ]]; then
    export BITTIES_MAC_TEMP=$work ELECTROBUN_APPLEAPIKEYPATH="$work/AuthKey.p8"
    unset ELECTROBUN_SKIP_NOTARIZATION
    printf %s "$MAC_API_KEY_BASE64" | base64 -D > "$ELECTROBUN_APPLEAPIKEYPATH"
    printf %s "$MAC_P12_BASE64" | base64 -D > "$work/id.p12"
    unset MAC_P12_BASE64 MAC_API_KEY_BASE64
    previous=()
    while IFS= read -r item; do previous+=("$item"); done < <(security list-keychains -d user | sed -E 's/^[[:space:]]*"(.*)"$/\1/')
    [[ ${#previous[@]} -gt 0 ]]
    password=$(openssl rand -hex 32)
    security create-keychain -p "$password" "$keychain"
    created=true
    security set-keychain-settings -lut 7200 "$keychain"
    security unlock-keychain -p "$password" "$keychain"
    security import "$work/id.p12" -x -k "$keychain" -P "$MAC_P12_PASSWORD" -T /usr/bin/codesign >/dev/null
    unset MAC_P12_PASSWORD
    security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
    unset password
    security list-keychains -d user -s "$keychain" "${previous[@]}"
    security find-identity -v -p codesigning "$keychain" | grep -F "$ELECTROBUN_DEVELOPER_ID" >/dev/null
fi
# Keep the private work directory and credentials restricted, not the packaged app.
(umask 022; hutch run build)
python3 scripts/release.py inventory macos-arm64
dmg=artifacts/macos-arm64-bitties.dmg
hdiutil verify "$dmg"
mkdir "$work/mount" "$work/payload"
hdiutil attach -readonly -nobrowse -noautoopen -mountpoint "$work/mount" "$dmg"
mounted=true
wrapper="$work/mount/bitties.app"
app="$work/payload/bitties.app"
helper="$work/payload/dictation-helper"
python3 scripts/release.py mac-payload "$wrapper" "$work/payload"
for binary in "$wrapper/Contents/MacOS/launcher" "$app/Contents/MacOS/"* "$app/Contents/Resources/uninstall" "$helper"; do
    lipo -verify_arch arm64 "$binary"
    if [[ $1 == sign ]]; then verify_signature "$binary"; fi
done
if [[ $1 == sign ]]; then
    for bundle in "$app" "$wrapper"; do
        codesign --verify --deep --strict "$bundle"
        verify_signature "$bundle"
        verify_entitlements "$bundle" app
        xcrun stapler validate "$bundle"
        spctl --assess --type execute "$bundle"
    done
    verify_entitlements "$app/Contents/MacOS/main" app
    verify_entitlements "$helper" helper
    codesign --verify --check-notarization "$helper"
    verify_signature "$dmg"
    xcrun stapler validate "$dmg"
    spctl --assess --type open --context context:primary-signature "$dmg"
    printf 'sha256=%s\n' "$(shasum -a 256 "$dmg" | cut -d' ' -f1)" >> "$GITHUB_OUTPUT"
fi
shasum -a 256 "$dmg"
