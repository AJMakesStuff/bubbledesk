#!/bin/sh
# Build an RPM from this checkout. Output: dist/*.rpm
set -eu
cd "$(dirname "$0")/../.."
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
top=$(pwd)/target/rpmbuild
mkdir -p "$top/SOURCES" dist
tar --exclude=./target --exclude=./dist --exclude=./.git \
    --transform "s,^\.,bubbledesk-$version," \
    -czf "$top/SOURCES/bubbledesk-$version.tar.gz" .
rpmbuild --define "_topdir $top" -bb packaging/rpm/bubbledesk.spec "$@"
cp "$top"/RPMS/*/*.rpm dist/
