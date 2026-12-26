#!/bin/sh
# Installs Puirkle Media Controller for the current user (no root needed).
set -e
here="$(cd "$(dirname "$0")" && pwd)"
bin="$HOME/.local/bin"; apps="$HOME/.local/share/applications"; icons="$HOME/.local/share/icons/hicolor/256x256/apps"
mkdir -p "$bin" "$apps" "$icons"
install -m 755 "$here/puirkle-media-controller" "$bin/puirkle-media-controller"
install -m 644 "$here/puirkle-media-controller.png" "$icons/puirkle-media-controller.png"
sed "s|^Exec=.*|Exec=$bin/puirkle-media-controller|" "$here/puirkle-media-controller.desktop" > "$apps/puirkle-media-controller.desktop"
echo "Installed. Find \"Puirkle Media Controller\" in your app menu, or run: $bin/puirkle-media-controller"
