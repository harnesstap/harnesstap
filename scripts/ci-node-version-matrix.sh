#!/usr/bin/env bash
# G1: install the packed CLI in a clean Node image and smoke ht/--help/-V/init.
# Expected env:
#   TARBALL          path to harnesstap-*.tgz (inside the container)
#   BUNX_SMOKE       true|false (also run the tarball with `bun x`, #501)
set -euo pipefail

TARBALL="${TARBALL:?TARBALL is required}"
BUNX_SMOKE="${BUNX_SMOKE:-false}"

if [[ ! -f "$TARBALL" ]]; then
  echo "Tarball not found: $TARBALL" >&2
  exit 1
fi

# npx must extract the package into a writable directory. The CI mount of /pack is read-only.
work="$(mktemp -d)"
cp "$TARBALL" "$work/"
TARBALL="$(ls "$work"/harnesstap-*.tgz | head -n 1)"

echo "Node $(node -p 'process.versions.node') on $(command -v node)"
echo "npm $(npm -v)"

# The package has no dependencies and no install scripts: npm only unpacks it.
npm install -g --ignore-scripts "$TARBALL"

HOME_DIR="$(mktemp -d)"
export HOME="$HOME_DIR"
mkdir -p "$HOME_DIR"

run_cli() {
  local label="$1"
  shift
  local out err code
  out="$(mktemp)"
  err="$(mktemp)"
  set +e
  env HOME="$HOME_DIR" "$@" >"$out" 2>"$err"
  code=$?
  set -e
  echo "--- $label (exit $code) ---"
  echo "stdout:"
  cat "$out"
  echo "stderr:"
  cat "$err"
  if grep -q "ExperimentalWarning" "$err" || grep -q "ExperimentalWarning" "$out"; then
    echo "G1 failed: ExperimentalWarning in $label output" >&2
    exit 1
  fi
  if [[ "$code" -ne 0 ]]; then
    echo "G1 failed: $label exited $code" >&2
    exit 1
  fi
  if [[ ! -s "$out" ]]; then
    echo "G1 failed: $label produced empty stdout" >&2
    exit 1
  fi
}

run_cli "ht --help" ht --help
run_cli "ht -V" ht -V
run_cli "ht init --no-interactive" ht init --no-interactive

run_cli "ht harness set" ht harness set --harnesses claude-code
run_cli "ht profile use" ht profile use "global default" --no-interactive
run_cli "ht profile status" ht profile status

npx_home="$(mktemp -d)"
npx_env=(env HOME="$npx_home")
npx_flags=(--yes --package "$TARBALL")
run_cli "npx --help" "${npx_env[@]}" npx "${npx_flags[@]}" -- ht --help
run_cli "npx -V" "${npx_env[@]}" npx "${npx_flags[@]}" -- ht -V

# #501: `bun x harnesstap` installs the package with bun, on Node.js or with `--bun` on Bun.
if [[ "$BUNX_SMOKE" == "true" ]]; then
  bun_prefix="$(mktemp -d)"
  npm install -g --prefix "$bun_prefix" bun@1.3.14 >/dev/null 2>&1
  bun_bin="$bun_prefix/bin/bun"
  echo "bun $("$bun_bin" --version)"
  bunx_home="$(mktemp -d)"
  bunx_tmp="$(mktemp -d)"
  bunx_out="$(mktemp)"
  set +e
  env HOME="$bunx_home" TMPDIR="$bunx_tmp" "$bun_bin" x -p "$TARBALL" ht --version >"$bunx_out" 2>&1
  bunx_code=$?
  set -e
  echo "--- bun x ht --version (exit $bunx_code) ---"
  cat "$bunx_out"
  [[ "$bunx_code" -eq 0 ]] || { echo "G1 failed: bun x exited $bunx_code" >&2; exit 1; }
  set +e
  env HOME="$bunx_home" TMPDIR="$bunx_tmp" "$bun_bin" x --bun -p "$TARBALL" ht --version >"$bunx_out" 2>&1
  bunx_code=$?
  set -e
  echo "--- bun x --bun ht --version (exit $bunx_code) ---"
  cat "$bunx_out"
  if [[ "$bunx_code" -ne 0 ]] || [[ ! -s "$bunx_out" ]]; then
    echo "G1 failed: bun x --bun did not run the CLI on Bun" >&2
    exit 1
  fi
fi

echo "G1 smoke passed for Node $(node -p 'process.versions.node')"
