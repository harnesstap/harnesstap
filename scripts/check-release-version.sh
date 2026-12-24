#!/usr/bin/env bash
# Build and pack the CLI for this machine as a release does, then check that the
# packed `ht --version` prints the plain package.json version (issue #501).
# Takes HT_RUST_TARGET as build-cli.sh does.
set -euo pipefail

cd "$(dirname "$0")/.."
expected="$(node -p 'require("./package.json").version')"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

HT_RELEASE=1 bash scripts/build-cli.sh
HT_PACKAGE_PLATFORMS="$(node -p '`${process.platform}-${process.arch}`')" npm run --silent prepublishOnly
npm pack --ignore-scripts --silent --pack-destination "$work" >/dev/null
tar -xzf "$work"/harnesstap-*.tgz -C "$work"

actual="$(node "$work/package/dist/bin.js" --version)"
if [ "$actual" != "$expected" ]; then
  echo "Packed CLI reports '$actual', expected '$expected' from package.json." >&2
  exit 1
fi
echo "Packed CLI reports $actual, matching package.json."
