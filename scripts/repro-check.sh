#!/usr/bin/env bash
# Reproducibility gate for the WASI component (sieve#56). Rebuilds the
# committed tree from a second path with a separate CARGO_HOME and asserts
# the bytes equal WASM_A, built by scripts/build-component.sh in the
# checkout. Planted control: the same second tree built WITHOUT the remap
# must differ, so a comparison that cannot fail is caught. The component
# must also embed no host path (checkout, CARGO_HOME, sysroot, HOME), with
# the unmapped build as that check's control.
#   repro-check.sh WASM_A
# Exit 0 = reproducible and the control differs, 1 = not, 2 = usage.
set -euo pipefail
die() { echo "repro-check: $*" >&2; exit 1; }
[ $# = 1 ] || { echo "usage: repro-check.sh WASM_A" >&2; exit 2; }
a=$1
[ -s "$a" ] || die "no component at $a"
root=$(cd "$(dirname "$0")/.." && pwd -P)
o=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/sieve-repro.XXXXXX")
trap 'rm -rf "$o"' EXIT
mkdir -p "$o/elsewhere/src" "$o/cargo-home"
git -C "$root" archive HEAD | tar -x -C "$o/elsewhere/src"
b=$(CARGO_HOME="$o/cargo-home" "$o/elsewhere/src/scripts/build-component.sh" "$o/target-b")
(cd "$o/elsewhere/src" && CARGO_HOME="$o/cargo-home" CARGO_TARGET_DIR="$o/target-plain" \
  cargo build --locked --release --target wasm32-wasip2 >&2)
p="$o/target-plain/wasm32-wasip2/release/sieve.wasm"
ha=$(shasum -a 256 "$a" | awk '{print $1}')
hb=$(shasum -a 256 "$b" | awk '{print $1}')
hp=$(shasum -a 256 "$p" | awk '{print $1}')
echo "repro-check: checkout $ha, elsewhere $hb, elsewhere without remap $hp"
[ "$ha" = "$hb" ] || die "the component depends on the build path or CARGO_HOME"
[ "$ha" != "$hp" ] || die "control: the unmapped build matches too, so this check proves nothing"
# No host path may survive in the component: the checkout, CARGO_HOME, the
# toolchain sysroot and HOME (each as printed and symlink-resolved). This
# catches what one host cannot vary, such as the sysroot. Control: the
# unmapped build must contain at least one of them.
sysroot=$(cd "$root" && rustc --print sysroot)
leaks() {
  local f=$1 p
  for p in "$root" "$o" "${CARGO_HOME:-$HOME/.cargo}" "$sysroot" "$HOME"; do
    for q in "$p" "$(cd "$p" 2>/dev/null && pwd -P)"; do
      [ -n "$q" ] && [ "$q" != / ] && grep -aqF "$q/" "$f" && { echo "$q"; return 0; }
    done
  done
  return 1
}
if l=$(leaks "$a"); then die "the component embeds the host path $l"; fi
leaks "$p" >/dev/null || die "control: the unmapped build embeds no host path, so the path check proves nothing"
echo "repro-check: the component is byte-identical from another path and CARGO_HOME and embeds no host path; the unmapped control differs and embeds one"
