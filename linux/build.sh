#!/bin/bash
# Tests and builds the mod and the starter for Linux x86-64, and the Infinity SDK's library beside them (libinfinity.so, with
# graviola-tls: infinity-sdk's README), in rust/target/x86_64-unknown-linux-gnu/release. Needs podman.
set -euo pipefail
cd "$(dirname "$0")/.."
podman build -q -t localhost/diablo3mp-build -f linux/Containerfile linux >/dev/null
podman run --rm -v "$PWD:/src" -v diablo3mp-registry:/opt/cargo/registry -w /src/rust localhost/diablo3mp-build bash -euc '
    build="--release --target x86_64-unknown-linux-gnu -p diablo3mp-mod -p diablo3mp-starter"
    cargo test $build
    cargo build $build
    # (inside its own folder, alone: infinity-sdk/README.md)
    cd /src/infinity-sdk
    cargo build --release --locked --target x86_64-unknown-linux-gnu --target-dir /src/rust/target -p infinity \
        --no-default-features --features graviola-tls'
