#!/usr/bin/env bash
# Builds dist/, what the npm package ships: the launcher (npm/bin.js) and the ht
# binary for one platform. Other platforms already in dist/native are kept.
#
#   HT_RUST_TARGET  Rust target to build, this machine's own when not set. For a
#                   Linux binary that runs on any distribution, use a musl target.
#                   A Windows binary links the C runtime statically.
#   HT_RELEASE=1    report the plain package version, without `-dev+<sha>`
set -euo pipefail

cd "$(dirname "$0")/.."
target="${HT_RUST_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
exe=""
case "$target" in
  aarch64-apple-darwin) platform=darwin-arm64 ;;
  x86_64-apple-darwin) platform=darwin-x64 ;;
  aarch64-unknown-linux-*) platform=linux-arm64 ;;
  x86_64-unknown-linux-*) platform=linux-x64 ;;
  aarch64-pc-windows-*) platform=win32-arm64 exe=.exe ;;
  x86_64-pc-windows-*) platform=win32-x64 exe=.exe ;;
  *)
    echo "ht has no build for $target." >&2
    exit 1
    ;;
esac

target_dir="${CARGO_TARGET_DIR:-$PWD/rust/target}"
# No Visual C++ runtime to install beside ht.
[ -z "$exe" ] || export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
CARGO_TARGET_DIR="$target_dir" cargo build --release --locked --target "$target" --manifest-path rust/app/Cargo.toml

mkdir -p dist/native
install -m 755 npm/bin.js dist/bin.js
install -m 755 "$target_dir/$target/release/ht$exe" "dist/native/ht-$platform$exe"
echo "Built dist/native/ht-$platform$exe"
