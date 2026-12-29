#!/bin/sh
# Installs what building the app needs on Ubuntu and Debian
set -eu
sudo=$([ "$(id -u)" = 0 ] || echo sudo)
$sudo apt-get update
$sudo apt-get install -y --no-install-recommends build-essential clang cmake pkg-config libasound2-dev libdbus-1-dev \
  libfontconfig-dev libssl-dev libwayland-dev libx11-xcb-dev libxkbcommon-x11-dev
