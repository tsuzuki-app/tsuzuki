#!/bin/bash
# Builds the Rust core's UniFFI library and generates the Swift bindings for the macOS shell.
# Run on a Mac from anywhere: bash platforms/macos/build-ffi.sh [output-dir]
set -euo pipefail

root="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/../.." && pwd)"
out="${1:-$root/target/macos-ffi}"
mkdir -p "$out"

cd "$root"
cargo build --locked --release -p tsuzuki-ffi
# --no-format: swift-format has hung at full CPU on the generated file (Xcode 26/CLT), and the
# bindings compile the same unformatted.
cargo run --locked --release -p tsuzuki-ffi --features cli --bin uniffi-bindgen -- \
  generate --no-format --library "$root/target/release/libtsuzuki_ffi.dylib" \
  --language swift --out-dir "$out"
cp "$root/target/release/libtsuzuki_ffi.a" "$out/"
echo "Swift bindings and libtsuzuki_ffi.a are in $out"
