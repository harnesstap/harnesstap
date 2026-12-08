#!/usr/bin/env bash
# Records one group of sidecar routes from the original (ADR-011):
#   bash rust/agent-rs/record/record.sh <group>
# Requests come from rust/agent-rs/cases/<group>/inputs.jsonl and run in name order against
# one start of the original, as `rust-anything app record --http` does. The recording is made
# in a scratch repository, so the CLI's rust/app-cases config is left alone, then copied into
# rust/agent-rs/cases/<group>/. tests/replay.rs replays it against the Rust routes.
set -euo pipefail
group="${1:?usage: record.sh <group>}"
here="$(cd "$(dirname "$0")" && pwd)"
repo="$(cd "$here/../../.." && pwd)"
cases="$repo/rust/agent-rs/cases/$group"
[ -f "$cases/inputs.jsonl" ] || { echo "no $cases/inputs.jsonl" >&2; exit 2; }
scratch="$(mktemp -d "${TMPDIR:-/tmp}/ht-agent-record.XXXXXX")"
trap 'rm -rf "$scratch"' EXIT
bun="${BUN:-$(command -v bun || echo "$HOME/.bun/bin/bun")}"
# A group that pins a listing order needs a file system that lists by creation time (tmpfs).
tmp_home_dir="${TMPDIR:-/tmp}"
[ -f "$cases/setup/reverse-disk-order" ] && tmp_home_dir=/dev/shm
cat > "$scratch/serve.sh" <<SH
#!/usr/bin/env bash
export HT_RELEASE=1 AGENT_GROUP="$group" TMPDIR="$tmp_home_dir"
cd "$repo"
exec bash "$repo/rust/run-sandboxed.sh" "$bun" "$here/serve-original.ts"
SH
rust-anything app record "$scratch" --http --no-traps --timeout 30 \
  --inputs "$cases/inputs.jsonl" --normalize timestamps --normalize uuids \
  --normalize "ulid=\\b[0-9A-HJKMNP-TV-Z]{26}\\b" -- bash "$scratch/serve.sh"
find "$cases" -maxdepth 1 \( -name '*.toml' -o -name '*.body' \) -delete
cp "$scratch"/rust/app-cases/http/*.toml "$scratch"/rust/app-cases/http/*.body "$cases/"
python3 - "$scratch/rust/app-cases/rust-anything.json" "$cases/normalize.json" <<'PY'
import json, sys
config = json.load(open(sys.argv[1]))
keep = {k: config[k] for k in ("normalize", "normalizers", "unordered") if config.get(k)}
open(sys.argv[2], "w").write(json.dumps(keep, indent=2) + "\n")
PY
echo "recorded $(ls "$cases"/*.toml | wc -l) cases into $cases"
