#!/bin/sh
# Builds dist/PingPong.app for Macs with an Apple chip, on any Mac. With SIGN_AS, the name of a certificate, it is signed for other people's Macs.
set -eu
cd "$(dirname "$0")/.."
target=aarch64-apple-darwin
cargo build --release --locked --target "$target"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/PingPong.app
icons=$(mktemp -d)/PingPong.iconset
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$icons"
cp "${CARGO_TARGET_DIR:-target}/$target/release/PingPong" "$app/Contents/MacOS/"
sed "s/VERSION/$version/" packaging/Info.plist > "$app/Contents/Info.plist"
for size in 16 32 128 256 512; do
  sips -s format png -z $size $size packaging/icon.svg --out "$icons/icon_${size}x$size.png" > /dev/null
  sips -s format png -z $((size * 2)) $((size * 2)) packaging/icon.svg --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$app/Contents/Resources/PingPong.icns"
if [ -n "${SIGN_AS:-}" ]; then
  # Apple only accepts apps with the hardened runtime and the time of its own server
  /usr/bin/python3 packaging/licenses.py "$target" > "$app/Contents/Resources/Licenses.txt"
  codesign --force --options runtime --timestamp --sign "$SIGN_AS" "$app"
else
  codesign --force --sign - "$app"
fi
echo "Built $app $version"
