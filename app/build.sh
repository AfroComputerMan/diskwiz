#!/bin/sh
set -eu
cd "$(dirname "$0")"
DISKWIZ_BUILT=${DISKWIZ_BUILT:-}
demo=${DISKWIZ_BIN:+-DDEMO}
out=build${demo:+/demo}
app=$out/DiskWiz.app
engine=${DISKWIZ_BIN:-../target/release/diskwiz}
[ -n "$demo$DISKWIZ_BUILT" ] || cargo build --release --locked --manifest-path ../Cargo.toml

rm -rf "$app" "$out/AppIcon.iconset" "$out/disk" "$out/DiskWiz.dmg"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$out/AppIcon.iconset" "$out/disk"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' ../Cargo.toml)
plutil -replace CFBundleShortVersionString -string "$version" -o "$app/Contents/Info.plist" Info.plist
plutil -replace CFBundleVersion -string "$version" "$app/Contents/Info.plist"
[ -z "${DISKWIZ_RELEASES:-}" ] || plutil -insert DiskWizReleases -string "$DISKWIZ_RELEASES" "$app/Contents/Info.plist"
cp "$engine" "$app/Contents/MacOS/diskwiz-engine"
swiftc -O $demo -swift-version 5 -target arm64-apple-macos26.0 Sources/*.swift -o "$app/Contents/MacOS/DiskWiz"
strip -x "$app/Contents/MacOS/DiskWiz"

for size in 16 32 128 256 512; do
    for scale in 1 2; do
        px=$((size * scale))
        [ $px -le 32 ] && svg=icon/app-icon-small.svg || svg=icon/app-icon.svg
        [ $scale = 1 ] && name=${size}x$size || name=${size}x$size@2x
        sips -s format png --resampleHeightWidth $px $px "$svg" --out "$out/AppIcon.iconset/icon_$name.png" >/dev/null
    done
done
iconutil -c icns "$out/AppIcon.iconset" -o "$app/Contents/Resources/AppIcon.icns"

sign="${demo:+codesign --force -s -}"
sign=${sign:-./sign.sh --entitlements entitlements.plist}
$sign "$app/Contents/MacOS/diskwiz-engine"
$sign "$app"
codesign --verify --deep --strict "$app"
if [ -z "$demo" ]; then
    said=$("$app/Contents/MacOS/DiskWiz" --version)
    [ "$said" = "$version" ]
    said=$("$app/Contents/MacOS/diskwiz-engine" help)
    [ -n "$said" ]
fi

ditto -c -k --keepParent "$app" "$out/DiskWiz.zip"
cp -R "$app" "$out/disk/"
ln -s /Applications "$out/disk/Applications"
printf 'Drag DiskWiz to Applications.\n\nIf macOS says you may not change that folder, drag it to the Applications folder\nin your home folder instead (in Finder: Go, Home). It works the same from there.\n\nThe first time, macOS says it cannot check DiskWiz for malware, because it is not\nregistered with Apple. Open System Settings, Privacy & Security, scroll down and\nclick Open Anyway.\n' > "$out/disk/Read me.txt"
image() { hdiutil create -volname DiskWiz -srcfolder "$out/disk" -format ULMO -ov "$out/DiskWiz.dmg" >/dev/null; }
image || { sleep 10; image; }
hdiutil verify -quiet "$out/DiskWiz.dmg"
rm -rf "$out/disk" "$out/AppIcon.iconset"
du -sh "$app" "$out/DiskWiz.dmg"
