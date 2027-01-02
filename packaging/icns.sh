#!/bin/sh
# Makes an icon for macOS from a drawing: icns.sh <drawing.svg> <icon.icns>
set -eu
icons=$(mktemp -d)/icon.iconset
mkdir "$icons"
for size in 16 32 128 256 512; do
  sips -s format png -z $size $size "$1" --out "$icons/icon_${size}x$size.png" > /dev/null
  sips -s format png -z $((size * 2)) $((size * 2)) "$1" --out "$icons/icon_${size}x$size@2x.png" > /dev/null
done
iconutil -c icns "$icons" -o "$2"
