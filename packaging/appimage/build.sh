#!/bin/sh
# Build an AppImage from an existing release binary. Run `make build` first.
#
# Needs linuxdeploy and linuxdeploy-plugin-gtk on PATH; this script does not
# download them. Node.js, Bubblewrap and the Android tools come from the host.
set -eu
cd "$(dirname "$0")/../.."
command -v linuxdeploy >/dev/null || { echo "linuxdeploy was not found" >&2; exit 1; }
id=org.bubbledesk.BubbleDesk
root=target/appimage/AppDir
rm -rf "$root"
mkdir -p dist
make install DESTDIR="$root" PREFIX=/usr
DEPLOY_GTK_VERSION=4 OUTPUT="dist/BubbleDesk-$(uname -m).AppImage" linuxdeploy \
    --appdir "$root" \
    --plugin gtk \
    --desktop-file "$root/usr/share/applications/$id.desktop" \
    --icon-file "$root/usr/share/icons/hicolor/scalable/apps/$id.svg" \
    --output appimage
