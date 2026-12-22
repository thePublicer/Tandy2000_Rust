#!/bin/sh
# Makes "dist/Tandy 2000.app", for the kind of Mac it runs on.
# No ROM or disk goes in: the program asks for the boot ROM the first time.
set -eu
cd "$(dirname "$0")/.."

# Built apart from the usual one, without the names of this computer's folders.
export CARGO_TARGET_DIR=target/app
RUSTFLAGS="--remap-path-prefix=$PWD=. --remap-path-prefix=$HOME=~" \
    cargo build --release -p tandy2000-emu
version=$(cargo pkgid -p tandy2000-emu | sed 's/.*[#@]//')

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
app="$work/Tandy 2000.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$work/icon.iconset"

for size in 16 32 128 256 512; do
    python3 packaging/icon.py "$work/icon.iconset/icon_${size}x${size}.png" $size
    python3 packaging/icon.py "$work/icon.iconset/icon_${size}x${size}@2x.png" $((size * 2))
done
iconutil -c icns "$work/icon.iconset" -o "$app/Contents/Resources/icon.icns"

strip -S -x -o "$app/Contents/MacOS/tandy2000" target/app/release/tandy2000
cp LICENSE "$app/Contents/Resources/"

cat > "$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key><string>Tandy 2000</string>
    <key>CFBundleDisplayName</key><string>Tandy 2000</string>
    <key>CFBundleIdentifier</key><string>io.github.thepublicer.tandy2000</string>
    <key>CFBundleExecutable</key><string>tandy2000</string>
    <key>CFBundleIconFile</key><string>icon</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSApplicationCategoryType</key><string>public.app-category.games</string>
    <key>LSMinimumSystemVersion</key><string>11.0</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint -s "$app/Contents/Info.plist"

# Signed for this computer only: other Macs will warn about the download.
codesign --force --sign - "$app"
codesign --verify --strict "$app"

mkdir -p dist
rm -rf "dist/Tandy 2000.app"
mv "$app" dist/
echo "dist/Tandy 2000.app, version $version"
