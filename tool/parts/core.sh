#!/bin/bash
# Whether the core of the app builds on this system, and its tests for the ways
# in which systems differ. See .github/workflows/part.yml.
set -euo pipefail
features=(--no-default-features --features bundled-sqlite)
cargo build --release --locked -p lalia-api --lib "${features[@]}"
# The usual place for temporary files is hidden on a Mac, and Lalia shares nothing hidden.
if [ "$(uname -s)" = Darwin ]; then
    export TMPDIR=$PWD/target/temporary
    mkdir -p "$TMPDIR"
fi
cargo test --release --locked -p lalia-node --lib "${features[@]}" -- --nocapture --test-threads=1 \
    folders::walk files::in_place files::give
