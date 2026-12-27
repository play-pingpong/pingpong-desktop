#!/bin/sh
# Builds dist/PingPong.app for this Mac. It isn't signed for other people's Macs yet.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --locked
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/PingPong.app
icons=$(mktemp -d)/PingPong.iconset
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons"
cp "${CARGO_TARGET_DIR:-target}/release/PingPong" "$app/Contents/MacOS/"
sed "s/VERSION/$version/" packaging/Info.plist > "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
  sips -s format png -z $size $size packaging/icon.svg --out "$icons/icon_${size}x$size.png" > /dev/null
  sips -s format png -z $((size * 2)) $((size * 2)) packaging/icon.svg --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/PingPong.icns"
codesign --force --sign - "$app"
echo "Built $app $version"
