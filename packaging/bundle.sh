#!/bin/sh
# Builds dist/PingPong.app for Macs with an Apple chip, on any Mac. With SIGN_AS, the name of a certificate, it is signed for other people's Macs.
set -eu
cd "$(dirname "$0")/.."
target=aarch64-apple-darwin
cargo build --release --locked --target "$target"
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
app=dist/PingPong.app
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "${CARGO_TARGET_DIR:-target}/$target/release/PingPong" "$app/Contents/MacOS/"
sed "s/VERSION/$version/" packaging/Info.plist > "$app/Contents/Info.plist"
packaging/icns.sh packaging/icon.svg "$app/Contents/Resources/PingPong.icns"
if [ -n "${SIGN_AS:-}" ]; then
  # Apple only accepts apps with the hardened runtime and the time of its own server
  /usr/bin/python3 packaging/licenses.py > "$app/Contents/Resources/Licenses.txt"
  codesign --force --options runtime --timestamp --sign "$SIGN_AS" "$app"
else
  codesign --force --sign - "$app"
fi
echo "Built $app $version"
