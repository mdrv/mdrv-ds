#!/usr/bin/env bash
# Format only this repo's own packages, in every workspace it keeps: the
# parent, the Windows subtree and its GUI. Never --all: a workspace's
# patches and git deps are not ours to rewrite. --check fails on a diff.
set -euo pipefail
cd "$(dirname "$0")/.."
mode=()
if [ "${1:-}" = "--check" ]; then
    mode=(-- --check)
elif [ -n "${1:-}" ]; then
    echo "usage: ${0##*/} [--check]" >&2
    exit 2
fi
for root in . crates/windows crates/windows/gui; do
    py=python
    "$py" -c "pass" >/dev/null 2>&1 || py=python3
    packages=$(cargo metadata --no-deps --manifest-path "$root/Cargo.toml" --format-version 1 |
        "$py" -c 'import json, sys; print(" ".join(p["name"] for p in json.load(sys.stdin)["packages"]))')
    # shellcheck disable=SC2086  # the names are one word each
    cargo fmt --manifest-path "$root/Cargo.toml" -p $packages "${mode[@]}"
done
