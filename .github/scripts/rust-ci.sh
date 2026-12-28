#!/usr/bin/env bash
# Helpers for .github/workflows/rust-ci.yml: discover crates under rust/
# and run cargo fmt, clippy and test, or the replay of the recorded command lines.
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
    if ! cargo clippy --manifest-path "${manifest}" --all-targets --locked -- -D warnings; then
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
  if ! cargo test --manifest-path "${manifest}" --locked --no-fail-fast "$@"; then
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

# cli-rs holds the bulk of the test time, so its tests are split by name. They are compiled once
# (build-cli), as cli-tests/ in the target folder: the shards only run them.
CLI_MANIFEST=rust/cli-rs/Cargo.toml
CLI_TESTS="${CARGO_TARGET_DIR:-}/cli-tests"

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

# Doc tests have no binary to keep: they run here.
run_build_cli() {
  local built bin
  echo "::group::cargo test --no-run --manifest-path ${CLI_MANIFEST}"
  built="$(cargo test --manifest-path "${CLI_MANIFEST}" --locked --no-run --message-format json-render-diagnostics |
    jq -r 'select(.reason == "compiler-artifact" and .profile.test and .executable) | .executable')"
  rm -rf "${CLI_TESTS}"
  mkdir -p "${CLI_TESTS}"
  while IFS= read -r bin; do
    ln "${bin}" "${CLI_TESTS}/"
  done <<<"${built}"
  echo "::endgroup::"
  test_crate "${CLI_MANIFEST}" --doc
}

# Runs every binary of build-cli with these arguments where cargo would, in the crate's folder.
run_cli_tests() {
  local bin failed=0
  for bin in "${CLI_TESTS}"/*; do
    echo "     Running $(basename "${bin}")" >&2
    if ! (cd "$(dirname "${CLI_MANIFEST}")" && "${bin}" "$@"); then
      echo "::error::$(basename "${bin}") failed" >&2
      failed=1
    fi
  done
  return "${failed}"
}

# cli-rs: a name that two test binaries share runs in both.
run_test_cli() {
  check_shard "$1" "$2"
  if [ ! -d "${CLI_TESTS}" ]; then
    echo "::error::no ${CLI_TESTS}: run build-cli first"
    return 1
  fi
  local listing all names=() name
  listing="$(run_cli_tests --list --format terse)"
  all="$(sed -n 's/: test$//p' <<<"${listing}" | LC_ALL=C sort -u)"
  while IFS= read -r name; do
    [ -z "${name}" ] || names+=("${name}")
  done < <(shard_lines "$1" "$2" <<<"${all}")
  if [ "${#names[@]}" -eq 0 ]; then
    echo "::error::no cli-rs test in shard $1 of $2"
    return 1
  fi
  echo "shard $1 of $2: ${#names[@]} of $(wc -l <<<"${all}") cli-rs tests"
  run_cli_tests --exact "${names[@]}"
}

run_test() {
  local failed=0
  run_test_crates 1 1 || failed=1
  { run_build_cli && run_test_cli 1 1; } || failed=1
  return "${failed}"
}

run_replay() {
  if ! has_front_door; then
    echo "rust/app, app-cases or run-sandboxed.sh missing; skipping replay."
    return 0
  fi
  for tool in cargo rust-anything; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
      echo "::error::replay needs ${tool} on PATH"
      return 1
    fi
  done

  echo "::group::HT_RELEASE=1 cargo build --manifest-path rust/app/Cargo.toml"
  # The cases hold the version they were recorded with: build as that version.
  local built=0
  cp package.json package.json.release
  sed -i.bak -E "s/^(  \"version\": \")[^\"]*/\1$(cat rust/recorded-version)/" package.json
  HT_RELEASE=1 cargo build --manifest-path rust/app/Cargo.toml --locked || built=$?
  mv package.json.release package.json
  rm -f package.json.bak
  [ "${built}" -eq 0 ] || return "${built}"
  echo "::endgroup::"

  local bin="${CARGO_TARGET_DIR}/debug/ht"
  if [ ! -x "${bin}" ]; then
    echo "::error::ht binary not found at ${bin}"
    return 1
  fi
  # The cases were recorded as `harnesstap` (ADR-018): run the build under that name.
  ln -f "${bin}" "${CARGO_TARGET_DIR}/debug/harnesstap"
  bin="${CARGO_TARGET_DIR}/debug/harnesstap"

  echo "::group::rust-anything app replay"
  echo "rust-anything $(rust-anything --version 2>/dev/null || true)"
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
  echo "usage: $0 fmt|clippy|test|test-crates I N|build-cli|test-cli I N|replay|has-crates|has-front-door" >&2
  exit 2
}

case "${1:-}" in
  fmt) run_fmt ;;
  clippy) run_clippy ;;
  test) run_test ;;
  test-crates) run_test_crates "${2:-}" "${3:-}" ;;
  build-cli) run_build_cli ;;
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
