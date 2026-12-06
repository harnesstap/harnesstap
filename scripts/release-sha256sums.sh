#!/usr/bin/env bash
# Write a SHA256SUMS file (sha256sum text format) for Desktop installers in a
# directory. Output uses bare filenames, sorted in C locale order. Only regular
# files whose names end in .dmg, .exe, .msi, .AppImage, .deb, or .rpm are
# included.
#
# Usage: bash scripts/release-sha256sums.sh <asset-dir> <output-file>

set -euo pipefail

if [ "${1:-}" = "" ] || [ "${2:-}" = "" ]; then
  echo "usage: bash scripts/release-sha256sums.sh <asset-dir> <output-file>" >&2
  exit 1
fi

ASSET_DIR="$1"
OUTPUT="$2"

if [ ! -d "$ASSET_DIR" ]; then
  echo "release-sha256sums: not a directory: $ASSET_DIR" >&2
  exit 1
fi

ASSET_DIR="$(cd "$ASSET_DIR" && pwd)"

files=()
shopt -s nullglob
for ext in dmg exe msi AppImage deb rpm; do
  for path in "$ASSET_DIR"/*".$ext"; do
    [ -f "$path" ] || continue
    [ -L "$path" ] && continue
    name="$(basename "$path")"
    case "$name" in
      */*)
        echo "release-sha256sums: refusing path in filename: $name" >&2
        exit 1
        ;;
    esac
    files+=("$name")
  done
done

if [ "${#files[@]}" -eq 0 ]; then
  echo "release-sha256sums: no installer files in $ASSET_DIR" >&2
  exit 1
fi

tmp="$(mktemp)"
cleanup() {
  rm -f "$tmp"
}
trap cleanup EXIT

# sha256sum writes "hex  filename" (two spaces, text mode). Sort by filename.
(
  cd "$ASSET_DIR"
  printf '%s\n' "${files[@]}" | LC_ALL=C sort | while IFS= read -r name; do
    sha256sum -- "$name"
  done
) > "$tmp"

mkdir -p "$(dirname "$OUTPUT")"
cp "$tmp" "$OUTPUT"
