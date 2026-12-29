#!/bin/sh
# Makes the update from dist/PingPong.app, in dist/update: the package, and the list in which the app looks for it. The app
# in dist is then the one from the package, so that the download and the update are the same. Needs SIGN_AS, like
# bundle.sh. With NOTARY_PROFILE, Apple checks the app too.
set -eu
cd "$(dirname "$0")/.."
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_GENERATE_ASPNET_CERTIFICATE=false DOTNET_NOLOGO=1
app=dist/PingPong.app
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
velopack=$(sed -n 's/^velopack = { version = "=\([^"]*\)".*/\1/p' Cargo.toml)
tool=${CARGO_TARGET_DIR:-target}/vpk-$velopack
net() { mise exec dotnet@10.0.405 -- "$@"; }
[ -x "$tool/vpk" ] || net dotnet tool install vpk --version "$velopack" --tool-path "$tool"
rm -rf dist/update
net "$tool/vpk" pack --packId app.playpingpong.desktop --packVersion "$version" --packTitle PingPong \
  --packDir "$app" --mainExe PingPong --outputDir dist/update --delta None --noInst \
  --signAppIdentity "$SIGN_AS" --signEntitlements packaging/PingPong.entitlements \
  ${NOTARY_PROFILE:+--notaryProfile "$NOTARY_PROFILE"} ${NOTARY_KEYCHAIN:+--keychain "$NOTARY_KEYCHAIN"}
rm -rf "$app"
ditto -xk dist/update/*-Portable.zip dist
# Only for people without an installer, and for apps from before Velopack
rm dist/update/*-Portable.zip dist/update/RELEASES-osx dist/update/assets.osx.json
codesign --verify --strict --deep "$app"
echo "Packed $version in dist/update"
