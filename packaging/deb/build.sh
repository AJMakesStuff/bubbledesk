#!/bin/sh
# Build a .deb from an existing release binary. Run `make build` first.
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
arch=$(dpkg --print-architecture)
root=target/deb/bubbledesk
rm -rf "$root"
mkdir -p "$root/DEBIAN" dist
make install DESTDIR="$root" PREFIX=/usr
install -Dm644 LICENSE "$root/usr/share/doc/bubbledesk/copyright"
rm -rf "$root/usr/share/licenses"
cat > "$root/DEBIAN/control" <<CONTROL
Package: bubbledesk
Version: $version
Section: devel
Priority: optional
Architecture: $arch
Maintainer: BubbleDesk contributors <noreply@invalid>
Depends: libc6, libgtk-4-1 (>= 4.14), libadwaita-1-0 (>= 1.5), libdbus-1-3, nodejs, npm
Recommends: adb, xdg-utils
Description: Package Progressive Web Apps as Android apps with Bubblewrap
 A graphical interface for the @bubblewrap/cli tool. Bubblewrap, JDK 17 and the
 Android SDK are not bundled.
CONTROL
dpkg-deb --build --root-owner-group "$root" "dist/bubbledesk_${version}_${arch}.deb"
