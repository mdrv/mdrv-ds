#!/usr/bin/env bash
# Every place the repo keeps a version must say the same thing: the
# parent workspace, the Windows subtree, its GUI, and each lock.
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
[ -n "$version" ] || {
    echo "no version in Cargo.toml" >&2
    exit 1
}
for manifest in crates/windows/Cargo.toml crates/windows/gui/Cargo.toml; do
    other=$(sed -n 's/^version = "\(.*\)"$/\1/p' "$manifest" | head -1)
    [ "$other" = "$version" ] || {
        echo "$manifest says $other, Cargo.toml says $version" >&2
        exit 1
    }
done
check_lock() {
    local lock=$1 package=$2
    local found
    found=$(grep -A1 "^name = \"$package\"$" "$lock") || {
        echo "$lock has no $package" >&2
        exit 1
    }
    grep -q "version = \"$version\"" <<<"$found" || {
        echo "$lock has $package not at $version" >&2
        exit 1
    }
}
for package in mdrv-ds-core mdrv-ds-linux mdrv-ds-shell mdrv-ds-clock; do
    check_lock Cargo.lock "$package"
done
check_lock crates/windows/Cargo.lock mdrv-ds-windows
check_lock crates/windows/gui/Cargo.lock mdrv-ds-gui
echo "version: v$version"
