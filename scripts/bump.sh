#!/usr/bin/env bash
# Say the version in every place the repo keeps one, refresh the three
# locks, verify, and commit. Refuses a dirty tree.
set -euo pipefail
cd "$(dirname "$0")/.."
[ $# -eq 1 ] || {
    echo "usage: bump X.Y.Z" >&2
    exit 2
}
version=$1
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
    echo "not X.Y.Z: $version" >&2
    exit 2
}
[ -z "$(git status --porcelain)" ] || {
    echo "tree is dirty - commit first" >&2
    exit 1
}
sed -i "0,/^version = \".*\"\$/s//version = \"$version\"/" \
    Cargo.toml crates/windows/Cargo.toml crates/windows/gui/Cargo.toml
cargo update -w --quiet
(cd crates/windows && cargo update -w --quiet)
(cd crates/windows/gui && cargo update -w --quiet)
bash scripts/version-check.sh
git add Cargo.toml crates/windows/Cargo.toml crates/windows/gui/Cargo.toml \
    Cargo.lock crates/windows/Cargo.lock crates/windows/gui/Cargo.lock
git commit -m "repo: Release v$version"
