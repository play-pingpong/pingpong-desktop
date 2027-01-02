#!/bin/sh
# Makes background.tiff from background.svg, and DS_Store, in which Finder keeps the size of the window and the places of
# the icons. Only needed after a change to them: release.sh copies both files. Needs Google Chrome and the font Archivo
# (give its italic .woff2 as the first argument). Finder opens a window for a moment.
set -eu
font=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
cd "$(dirname "$0")"
work=$(mktemp -d)
mount=
trap '[ -z "$mount" ] || hdiutil detach -quiet "$mount"; rm -rf "$work"' EXIT

{
  echo "<!doctype html><style>@font-face { font-family: Archivo; font-style: italic; font-weight: 100 900;"
  echo "font-stretch: 62% 125%; src: url('file://$font') } body { margin: 0 } svg { display: block }</style>"
  cat background.svg
} > "$work/page.html"
for scale in 1 2; do
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless --user-data-dir="$work/chrome" \
    --allow-file-access-from-files --hide-scrollbars --window-size=660,440 --force-device-scale-factor=$scale \
    --virtual-time-budget=2000 --screenshot="$work/$scale.png" "file://$work/page.html" 2> /dev/null
done
tiffutil -cathidpicheck "$work/1.png" "$work/2.png" -out background.tiff

mkdir -p "$work/disk/.background" "$work/disk/PingPong.app"
cp background.tiff "$work/disk/.background/"
ln -s /Applications "$work/disk/Applications"
# Another name than the real one, which may be open right now: Finder would take the wrong window
hdiutil create -quiet -volname PingPang -srcfolder "$work/disk" -fs HFS+ -format UDRW "$work/layout.dmg"
mount=$(hdiutil attach -noautoopen "$work/layout.dmg" | sed -n 's#.*\(/Volumes/.*\)#\1#p')
osascript - "$mount" << 'END'
on run {mount}
  set place to POSIX file mount as alias
  set tableFile to POSIX file (mount & "/.background/background.tiff") as alias
  tell application "Finder"
    open place
    delay 1
    set w to container window of place
    set current view of w to icon view
    set toolbar visible of w to false
    set statusbar visible of w to false
    -- The picture is 660 by 440, and the title bar comes on top
    set bounds of w to {200, 120, 860, 592}
    tell icon view options of w
      set arrangement to not arranged
      set icon size to 96
      set text size to 13
      set background picture to tableFile
    end tell
    set position of item "PingPong.app" of place to {190, 228}
    set position of item "Applications" of place to {470, 228}
    update place without registering applications
    delay 2
    close w
  end tell
end run
END
for _ in $(seq 20); do [ -s "$mount/.DS_Store" ] && break; sleep 0.5; done
sync
# Finder finds the picture by the name of the disk, which is in there as plain text and as UTF-16
perl -0777 -pe 's/PingPang/PingPong/g; s/P\0i\0n\0g\0P\0a\0n\0g/P\0i\0n\0g\0P\0o\0n\0g/g' "$mount/.DS_Store" > DS_Store
