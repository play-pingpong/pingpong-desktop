#!/bin/sh
# Makes the download and the update for the system it runs on, Windows (in Git Bash) or Linux: dist/PingPong-Setup.exe or
# dist/PingPong.AppImage, and dist/update with the package and the list in which the app looks for it.
set -eu
cd "$(dirname "$0")/.."
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_GENERATE_ASPNET_CERTIFICATE=false DOTNET_NOLOGO=1
target=$(rustc -vV | sed -n 's/^host: //p')
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
velopack=$(sed -n 's/^velopack = { version = "=\([^"]*\)".*/\1/p' Cargo.toml)
tool=${CARGO_TARGET_DIR:-target}/vpk-$velopack
net() { mise exec dotnet@10.0.405 -- "$@"; }
case $target in
  *windows*)
    exe=PingPong.exe icon=packaging/PingPong.ico python=python
    made=app.playpingpong.desktop-win-Setup.exe download=PingPong-Setup.exe
    # Otherwise the app needs a package from Microsoft that not everybody has
    export RUSTFLAGS="-C target-feature=+crt-static"
    set -- --packAuthors PingPong --shortcuts StartMenuRoot
    ;;
  *linux*)
    exe=PingPong icon=packaging/PingPong.png python=python3
    made=app.playpingpong.desktop.AppImage download=PingPong.AppImage
    set -- --categories Development
    ;;
  *)
    echo "The app for the Mac is made by packaging/release.sh." >&2
    exit 1
    ;;
esac
cargo build --release --locked --target "$target" ${FEATURES:+--features "$FEATURES"}
rm -rf dist
mkdir -p dist/app
cp "${CARGO_TARGET_DIR:-target}/$target/release/$exe" dist/app/
"$python" packaging/licenses.py "$target" > dist/app/Licenses.txt
[ -x "$tool/vpk" ] || [ -x "$tool/vpk.exe" ] || net dotnet tool install vpk --version "$velopack" --tool-path "$tool"
net "$tool/vpk" pack --packId app.playpingpong.desktop --packVersion "$version" --packTitle PingPong \
  --packDir dist/app --mainExe "$exe" --icon "$icon" --outputDir dist/update --delta None "$@"
ls -l dist/update
mv "dist/update/$made" "dist/$download"
# Only for people without an installer, and for apps from before Velopack
rm -rf dist/app dist/update/*-Portable.zip dist/update/RELEASES* dist/update/assets.*.json
echo "Made dist/$download $version"
