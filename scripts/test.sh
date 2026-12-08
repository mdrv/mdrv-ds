#!/usr/bin/env bash
# Clippy, then every test, as CI runs them: the parent workspace on
# Linux, the Windows subtree and its GUI on Windows.
set -euo pipefail
cd "$(dirname "$0")/.."
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) roots="crates/windows crates/windows/gui" ;;
    *) roots="." ;;
esac
for root in $roots; do
    (
        cd "$root"
        cargo clippy --workspace --all-targets
        cargo test --workspace
    )
done
