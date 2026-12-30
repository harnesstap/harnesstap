#!/usr/bin/env bash
# Fresh-install `ht apply` of every public catalog plugin, each in its own HOME.
# Not run by CI: it needs the network and the live catalog. Run from the repo root:
#   bash scripts/check-catalog-fresh-apply.sh [path-to-ht]
set -euo pipefail

HT="${1:-}"
if [ -z "$HT" ]; then
  if [ -x dist/native/ht-linux-x64 ]; then
    HT="$PWD/dist/native/ht-linux-x64"
  elif [ -x dist/native/ht-linux-arm64 ]; then
    HT="$PWD/dist/native/ht-linux-arm64"
  else
    echo "Build the CLI first, or pass the ht binary." >&2
    exit 1
  fi
fi

PLUGINS=(
  engineering-foundation
  solo-founder
  frontend-engineer
  agentic-ai-engineer
  backend-engineer
  data-engineer
  data-scientist
  devops-engineer
  ml-engineer
  qa-engineer
  security-engineer
  staff-engineer
  technical-writer
  ui-ux-designer
)

export HARNESSTAP_SKIP_UPDATE_CHECK=1
export HARNESSTAP_TELEMETRY=0
export NO_COLOR=1
export GIT_TERMINAL_PROMPT=0

fail=0
for plugin in "${PLUGINS[@]}"; do
  HOME_DIR=$(mktemp -d "/tmp/ht-catalog-${plugin}-XXXX")
  PROJ=$(mktemp -d "/tmp/ht-catalog-proj-${plugin}-XXXX")
  if ! HOME="$HOME_DIR" "$HT" init --harnesses claude-code,cursor,codex >/dev/null; then
    echo "FAIL $plugin (init)"
    fail=1
    continue
  fi
  if (cd "$PROJ" && HOME="$HOME_DIR" "$HT" apply "$plugin" --yes); then
    echo "PASS $plugin"
  else
    echo "FAIL $plugin"
    fail=1
  fi
done
exit "$fail"
