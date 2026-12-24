#!/usr/bin/env bash
# Runs before `npm publish` (prepublishOnly): dist/ must hold the launcher and an
# executable for every platform, and ht must report the plain package version.
# harnesstap 1.4.0 shipped as 1.4.0-dev+9dcdc1f (issue #501).
#
# Windows is required on purpose: ht has no Windows build yet, and none may be
# published without it (ADR-035).
#
#   HT_PACKAGE_PLATFORMS  platforms to require, all of them when not set
set -euo pipefail

cd "$(dirname "$0")/.."
failed=0
for file in dist/bin.js $(printf 'dist/native/ht-%s ' ${HT_PACKAGE_PLATFORMS:-darwin-arm64 darwin-x64 linux-arm64 linux-x64 win32-arm64.exe win32-x64.exe}); do
  if [ ! -x "$file" ]; then
    echo "$file is missing or not executable." >&2
    failed=1
  fi
done
[ "$failed" -eq 0 ] || exit 1

expected="$(node -p 'require("./package.json").version')"
actual="$(node dist/bin.js --version)"
if [ "$actual" != "$expected" ]; then
  echo "ht reports '$actual', expected '$expected' from package.json." >&2
  exit 1
fi
