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
    # Nothing under the Apache-2.0 alone in the mod, as the game is GPL-2.0 (src/graviola.rs): no OpenSSL, ring or aws-lc,
    # and no SHA-3 from graviola, looked for by the table all of it needs: in the mod, and in graviola itself to see that
    # this would find it. (No apostrophes in here: this is all in single quotes.)
    tree=$(cargo tree --locked --target x86_64-unknown-linux-gnu -p diablo3mp-mod -e normal,build --prefix none -f "{p}")
    for gone in openssl openssl-sys ring aws-lc-rs aws-lc-sys native-tls; do
        if grep -q "^$gone " <<<"$tree"; then echo "$gone is in the mod" >&2; exit 1; fi
    done
    built=target/x86_64-unknown-linux-gnu/release
    sha3() { perl -0777 -ne "exit(index(\$_, pack(q(Q<4), 0x800000000000808a, 0x8000000080008000, 0x808b, 0x80000001)) < 0)" "$1"; }
    if sha3 $built/libdiablo3mp_mod.so; then echo "SHA-3 from graviola is in the mod" >&2; exit 1; fi
    sha3 "$(ls -t $built/deps/libgraviola-*.rlib | head -1)" || { echo "the SHA-3 check would not see it" >&2; exit 1; }
    # (inside its own folder, alone: infinity-sdk/README.md)
    cd /src/infinity-sdk
    cargo build --release --locked --target x86_64-unknown-linux-gnu --target-dir /src/rust/target -p infinity \
        --no-default-features --features graviola-tls'
