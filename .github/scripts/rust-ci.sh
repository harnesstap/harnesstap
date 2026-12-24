#!/usr/bin/env bash
# Helpers for .github/workflows/rust-ci.yml: discover crates under rust/
# and run cargo fmt, clippy and test, or the front-door replay.
#
# Replay uses the published rust-anything 3.3.0 from crates.io (see the
# workflow). It does not go through record/gate/map, so it does not need
# the local with_local_imports patch.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

if [ -d rust ]; then
  export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$root/rust/target}"
fi

# SQLite counts its memory under one global lock, taken at every allocation, so tests that run in
# parallel mostly wait for each other. Nothing here reads those counts.
export LIBSQLITE3_FLAGS="${LIBSQLITE3_FLAGS:--DSQLITE_DEFAULT_MEMSTATUS=0}"

list_crates() {
  if [ ! -d rust ]; then
    return 0
  fi
  find rust -name Cargo.toml -not -path '*/target/*' | LC_ALL=C sort
}

has_crates() {
  [ -n "$(list_crates)" ]
}

has_front_door() {
  [ -f rust/app/Cargo.toml ] && [ -d rust/app-cases ] && [ -f rust/run-sandboxed.sh ]
}

# rust-anything crates currently declare rust-version 1.97 while ADR-013
# sets MSRV to 1.90. The code builds on 1.90; this flag ignores the
# metadata so CI can use the MSRV toolchain. Drop it once those crates
# declare rust-version = "1.90".
IGNORE_MSRV=(--ignore-rust-version)

# Crates with crate-type = ["cdylib", "rlib"] (the rust-anything N-API ports)
# get no hash in their file names, so every crate that builds one writes the
# same target/<profile>/deps/lib<name>.rlib, against its own build of shared
# dependencies such as serde_json. Cargo still sees that file as fresh for the
# next crate, which then fails with E0308 "two different versions of crate".
# Delete those unhashed outputs before each crate so cargo rebuilds them.
drop_unhashed_libs() {
  [ -d "${CARGO_TARGET_DIR:-}" ] || return 0
  find "${CARGO_TARGET_DIR}" -path '*/deps/lib*' -type f ! -name '*-*' \
    \( -name '*.rlib' -o -name '*.rmeta' -o -name '*.so' -o -name '*.dylib' \) -delete
}

run_fmt() {
  if ! has_crates; then
    echo "No Cargo.toml files under rust/; skipping fmt."
    return 0
  fi
  local manifest failed=0
  while IFS= read -r manifest; do
    echo "::group::cargo fmt --check --manifest-path ${manifest}"
    if ! cargo fmt --all --check --manifest-path "${manifest}"; then
      echo "::error::cargo fmt --check failed for ${manifest}"
      failed=1
    fi
    echo "::endgroup::"
  done < <(list_crates)
  return "${failed}"
}

run_clippy() {
  if ! has_crates; then
    echo "No Cargo.toml files under rust/; skipping clippy."
    return 0
  fi
  local manifest failed=0
  while IFS= read -r manifest; do
    echo "::group::cargo clippy --manifest-path ${manifest}"
    drop_unhashed_libs
    if ! cargo clippy --manifest-path "${manifest}" --all-targets --locked "${IGNORE_MSRV[@]}" -- -D warnings; then
      echo "::error::cargo clippy failed for ${manifest}"
      failed=1
    fi
    echo "::endgroup::"
  done < <(list_crates)
  return "${failed}"
}

# Tests one crate; arguments after the manifest go to cargo test.
test_crate() {
  local manifest="$1" ok=0
  shift
  echo "::group::cargo test --manifest-path ${manifest}"
  drop_unhashed_libs
  if ! cargo test --manifest-path "${manifest}" --locked "${IGNORE_MSRV[@]}" --no-fail-fast "$@"; then
    echo "::error::cargo test failed for ${manifest}"
    ok=1
  fi
  echo "::endgroup::"
  return "${ok}"
}

# Every INDEX-th line of COUNT, from 1: the shards together are the whole list.
shard_lines() {
  awk -v i="$1" -v n="$2" 'NR % n == i % n'
}

check_shard() {
  if ! [[ "$1" =~ ^[1-9][0-9]*$ && "$2" =~ ^[1-9][0-9]*$ ]] || [ "$1" -gt "$2" ]; then
    echo "::error::bad shard '$1' of '$2'"
    exit 2
  fi
}

# cli-rs holds the bulk of the test time, so its tests are split by name.
CLI_MANIFEST=rust/cli-rs/Cargo.toml

# Every crate but cli-rs.
run_test_crates() {
  check_shard "$1" "$2"
  local manifest manifests failed=0
  manifests="$(list_crates | grep -vxF "${CLI_MANIFEST}" | shard_lines "$1" "$2")"
  while IFS= read -r manifest; do
    [ -n "${manifest}" ] || continue
    test_crate "${manifest}" || failed=1
  done <<<"${manifests}"
  return "${failed}"
}

# cli-rs: a name that two test binaries share runs in both.
run_test_cli() {
  check_shard "$1" "$2"
  local listing all names=() name
  drop_unhashed_libs
  listing="$(cargo test --manifest-path "${CLI_MANIFEST}" --locked "${IGNORE_MSRV[@]}" -- --list --format terse)"
  all="$(sed -n 's/: test$//p' <<<"${listing}" | LC_ALL=C sort -u)"
  while IFS= read -r name; do
    [ -z "${name}" ] || names+=("${name}")
  done < <(shard_lines "$1" "$2" <<<"${all}")
  if [ "${#names[@]}" -eq 0 ]; then
    echo "::error::no cli-rs test in shard $1 of $2"
    return 1
  fi
  echo "shard $1 of $2: ${#names[@]} of $(wc -l <<<"${all}") cli-rs tests"
  test_crate "${CLI_MANIFEST}" -- --exact "${names[@]}"
}

run_test() {
  local failed=0
  run_test_crates 1 1 || failed=1
  run_test_cli 1 1 || failed=1
  return "${failed}"
}

run_replay() {
  if ! has_front_door; then
    echo "Front door, app-cases or run-sandboxed.sh missing; skipping replay."
    return 0
  fi
  for tool in bun node cargo rust-anything; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
      echo "::error::replay needs ${tool} on PATH"
      return 1
    fi
  done

  echo "::group::HT_RELEASE=1 bun run build"
  HT_RELEASE=1 bun run build
  echo "::endgroup::"

  if [ -f src/generated/scenarios.ts ]; then
    git checkout -- src/generated/scenarios.ts
  fi

  echo "::group::HT_RELEASE=1 cargo build --manifest-path rust/app/Cargo.toml"
  HT_RELEASE=1 cargo build --manifest-path rust/app/Cargo.toml --locked "${IGNORE_MSRV[@]}"
  echo "::endgroup::"

  local bin="${CARGO_TARGET_DIR}/debug/ht"
  if [ ! -x "${bin}" ]; then
    echo "::error::front-door binary not found at ${bin}"
    return 1
  fi
  # The cases were recorded as `harnesstap` (ADR-018): run the build under that name.
  ln -f "${bin}" "${CARGO_TARGET_DIR}/debug/harnesstap"
  bin="${CARGO_TARGET_DIR}/debug/harnesstap"

  echo "::group::rust-anything app replay"
  echo "node $(node --version), rust-anything $(rust-anything --version 2>/dev/null || true)"
  # rust-anything inherits the process environment. `ht init` reads SHELL
  # for the tab-completion hint. Recordings used the generic form, so drop
  # the runner's SHELL=/bin/bash.
  unset SHELL
  if rust-anything app replay . --timeout 30 --build "bash rust/run-sandboxed.sh ${bin}"; then
    echo "::endgroup::"
    return 0
  fi
  echo "::endgroup::"
  # Print the start of the report so a mismatch is visible in the job log.
  if [ -f rust/app-cases/replay-report.md ]; then
    echo "::group::replay-report.md (first 200 lines)"
    sed -n '1,200p' rust/app-cases/replay-report.md
    echo "::endgroup::"
  fi
  return 1
}

usage() {
  echo "usage: $0 fmt|clippy|test|test-crates I N|test-cli I N|replay|has-crates|has-front-door" >&2
  exit 2
}

case "${1:-}" in
  fmt) run_fmt ;;
  clippy) run_clippy ;;
  test) run_test ;;
  test-crates) run_test_crates "${2:-}" "${3:-}" ;;
  test-cli) run_test_cli "${2:-}" "${3:-}" ;;
  replay) run_replay ;;
  has-crates)
    if has_crates; then echo true; else echo false; exit 1; fi
    ;;
  has-front-door)
    if has_front_door; then echo true; else echo false; exit 1; fi
    ;;
  *) usage ;;
esac
