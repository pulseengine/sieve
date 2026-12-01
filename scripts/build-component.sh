#!/usr/bin/env bash
# Build the WASI p2 component reproducibly (sieve#56). The checkout path and
# CARGO_HOME are remapped, so the bytes depend on the source, the lock file
# and the toolchain, not on where the build ran. CI, the kiln job and the
# release all build through this script.
#   build-component.sh [TARGET_DIR]   default target/wasi; prints the .wasm path
# Exit 0 = built, non-zero = cargo's failure.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd -P)
ch_raw=${CARGO_HOME:-$HOME/.cargo}
ch=$(cd "$ch_raw" && pwd -P)
td=${1:-$root/target/wasi}
# \x1f-separated, so a path with spaces stays one argument.
sep=$'\x1f'
flags="--remap-path-prefix=$ch=/cargo$sep--remap-path-prefix=$root=/sieve"
# A symlinked CARGO_HOME reaches rustc unresolved; map that spelling too.
[ "$ch_raw" = "$ch" ] || flags="$flags$sep--remap-path-prefix=$ch_raw=/cargo"
(cd "$root" && CARGO_ENCODED_RUSTFLAGS="$flags" CARGO_TARGET_DIR="$td" \
  cargo build --locked --release --target wasm32-wasip2 >&2)
echo "$td/wasm32-wasip2/release/sieve.wasm"
