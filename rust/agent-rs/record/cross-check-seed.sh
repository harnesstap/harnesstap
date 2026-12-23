#!/usr/bin/env bash
# The start of the library cross-check.ts asks its questions about, made with the original CLI:
# harness files in HOME ($1/home) and in a project ($2), a local marketplace ($1/market), two
# environments. cross-check.ts adds the plugins and profiles through the original's routes.
set -euo pipefail
base="${1:?usage: cross-check-seed.sh <folder> <project>}"
proj="${2:?no project folder}"
repo="$(cd "$(dirname "$0")/../../.." && pwd)"
bun="${BUN:-bun}"
mkdir -p "$base"/{home,market} "$proj"
export HOME="$base/home" HT_SANDBOX_HOME="$base/home"
ht() {
  echo "+ ht $*"
  (cd "$proj" && "$bun" "$repo/src/bin.ts" "$@" </dev/null) || echo "! exit $? : ht $*"
}
write() { mkdir -p "$(dirname "$1")"; cat > "$1"; }

write "$HOME/.claude/skills/home-skill/SKILL.md" <<'EOF'
---
name: home-skill
description: A skill in HOME
---
Home skill body.
EOF
write "$HOME/.claude/CLAUDE.md" <<< "# Home instructions"
write "$proj/.claude/skills/proj-skill/SKILL.md" <<'EOF'
---
name: proj-skill
description: A skill in the project
---
Project skill body.
EOF
write "$proj/.claude/agents/helper.md" <<'EOF'
---
name: helper
description: Helps
---
Helper body.
EOF
write "$proj/.mcp.json" <<'EOF'
{ "mcpServers": { "files": { "command": "node", "args": ["files.js"] } } }
EOF
write "$base/market/.claude-plugin/marketplace.json" <<'EOF'
{ "name": "local-market", "owner": { "name": "Example" }, "plugins": [
  { "name": "tidy", "source": "./plugins/tidy", "description": "Tidy", "version": "1.0.0" },
  { "name": "other", "source": "./plugins/other", "description": "Other", "version": "1.0.0" } ] }
EOF
for name in tidy other; do
  write "$base/market/plugins/$name/.claude-plugin/plugin.json" <<< "{ \"name\": \"$name\", \"version\": \"1.0.0\", \"description\": \"$name\" }"
  write "$base/market/plugins/$name/skills/$name-skill/SKILL.md" <<EOF
---
name: $name-skill
description: Skill of $name
---
Body of $name.
EOF
done
write "$proj/../configured/apm.yml" <<'EOF'
name: configured
version: 1.0.0
EOF
git -C "$base/market" init -q -b main
git -C "$base/market" -c user.name=Example -c user.email=example@example.invalid add -A
git -C "$base/market" -c user.name=Example -c user.email=example@example.invalid commit -q -m seed

ht init
ht scan
ht marketplace add "$base/market" --name local-market
ht environment create dev
ht environment create prod
