#!/usr/bin/env bash
# One-time sudo step: packages needed to build the MapIO Linux GUI.
set -euo pipefail
sudo apt-get update
sudo apt-get install -y pkg-config clang libssl-dev libdbus-1-dev libgtk-3-dev \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev libbpf-dev
echo "MapIO build dependencies installed."
