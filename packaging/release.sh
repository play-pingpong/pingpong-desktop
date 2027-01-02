#!/bin/sh
# Makes dist/PingPong.dmg for other people's Macs, and dist/update for the apps that they have already: signed, checked by
# Apple, and ready to download. It publishes nothing.
set -eu
cd "$(dirname "$0")/.."
# The name under which your sign-in for Apple is in the keychain, see DEVELOPMENT.md
profile=pingpong
# Only on GitHub, where it is in a keychain of its own
notary() {
  command=$1
  shift
  xcrun notarytool "$command" "$@" --keychain-profile "$profile" ${NOTARY_KEYCHAIN:+--keychain "$NOTARY_KEYCHAIN"}
}
if [ -n "$(git status --porcelain)" ]; then
  echo "Commit your changes first, so that everybody can see what this version was built from." >&2
  exit 1
fi
SIGN_AS=$(security find-identity -v -p codesigning | sed -n 's/.*"\(Developer ID Application: .*\)"/\1/p' | head -1)
if [ -z "$SIGN_AS" ]; then
  echo "There is no Developer ID Application certificate in your keychain." >&2
  exit 1
fi
if ! notary history > /dev/null 2>&1; then
  echo "Apple can't check the app yet, and other Macs would refuse it." >&2
  echo "Sign in once, as DEVELOPMENT.md says, and run this again." >&2
  exit 1
fi
export SIGN_AS
packaging/bundle.sh
NOTARY_PROFILE=$profile packaging/pack.sh
xcrun stapler validate dist/PingPong.app

disk=$(mktemp -d)
cp -R dist/PingPong.app "$disk/"
ln -s /Applications "$disk/Applications"
# How the window looks, see packaging/disk/draw.sh
mkdir "$disk/.background"
cp packaging/disk/background.tiff "$disk/.background/"
cp packaging/disk/DS_Store "$disk/.DS_Store"
packaging/icns.sh packaging/disk/icon.svg "$disk/.VolumeIcon.icns"
rm -f dist/PingPong.dmg
work=$(mktemp -d)
hdiutil create -quiet -volname PingPong -srcfolder "$disk" -format UDRW "$work/disk.dmg"
# Finder only looks for the icon of a disk that is marked with C, and the mark can only be set on the disk itself
hdiutil attach -quiet -nobrowse -mountpoint "$work/disk" "$work/disk.dmg"
SetFile -a C "$work/disk"
hdiutil detach -quiet "$work/disk"
hdiutil convert -quiet "$work/disk.dmg" -format ULFO -o dist/PingPong.dmg
rm -rf "$disk" "$work"
codesign --sign "$SIGN_AS" --timestamp dist/PingPong.dmg

answer=$(notary submit dist/PingPong.dmg --wait 2>&1) || true
echo "$answer"
if ! echo "$answer" | grep -q "status: Accepted"; then
  echo "Apple didn't accept it. These are its reasons:" >&2
  id=$(echo "$answer" | sed -n 's/^ *id: *//p' | head -1)
  if [ -n "$id" ]; then notary log "$id" >&2; fi
  exit 1
fi
xcrun stapler staple dist/PingPong.dmg
xcrun stapler validate dist/PingPong.dmg
spctl --assess --type open --context context:primary-signature --verbose dist/PingPong.dmg
shasum -a 256 dist/PingPong.dmg dist/update/*
