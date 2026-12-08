#!/bin/sh
# Set the version everywhere it is written down. Does not commit.
# Usage: packaging/bump-version.sh X.Y.Z
set -eu
cd "$(dirname "$0")/.."

new=${1-}
if ! printf '%s\n' "$new" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+'; then
    echo "usage: $0 X.Y.Z" >&2
    exit 1
fi

spec=packaging/rpm/bubbledesk.spec
pkgbuild=packaging/arch/PKGBUILD
metainfo=resources/org.bubbledesk.BubbleDesk.metainfo.xml

old=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n1)
if [ "$new" = "$old" ]; then
    echo "version is already $new" >&2
    exit 1
fi

today=$(date +%Y-%m-%d)
changelog_date=$(LC_ALL=C date '+%a %b %d %Y')

# Only the first match: the package's own version.
sed -i "0,/^version = \".*\"/s//version = \"$new\"/" Cargo.toml

sed -i \
    -e "s/^\(Version: *\).*/\1$new/" \
    -e "s/^\(Release: *\)[0-9]*/\11/" \
    -e "/^%changelog/a\\
* $changelog_date BubbleDesk contributors - $new-1\\
- Update to $new\\
" "$spec"

sed -i -e "s/^pkgver=.*/pkgver=$new/" -e "s/^pkgrel=.*/pkgrel=1/" "$pkgbuild"

sed -i "s|^\( *\)<releases>|&\n\1  <release version=\"$new\" date=\"$today\"/>|" "$metainfo"

# sed succeeds even when nothing matched, so check each file.
for check in \
    "Cargo.toml:version = \"$new\"" \
    "$spec:- $new-1" \
    "$spec:Version: *$new" \
    "$pkgbuild:pkgver=$new" \
    "$metainfo:<release version=\"$new\""
do
    if ! grep -q -e "${check#*:}" "${check%%:*}"; then
        echo "error: failed to update ${check%%:*}" >&2
        exit 1
    fi
done

cargo update --workspace

echo "Bumped $old -> $new. Review with 'git diff', then commit."
