-- Extra rows for GET /v1/harness/inventory, older than the boot's own rows.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-hook', 'hook', 'post-hook', '', '  echo content  ', '{"event":" PostToolUse ","matcher":"Edit","hook_entry":{"type":"command"}}', '~/.claude/settings.json', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-hook-empty', 'hook', 'empty-hook', '', '   ', '[]', '~/.claude/settings.json', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-local-mcp', 'mcp_server', 'local-mcp', '', '', '{}', '~/.claude.json#local:/tmp/ht-agent-projects/harness-inventory/p1', 'seed', 'local_snapshot', '/tmp/ht-agent-projects/harness-inventory/p1', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-outside', 'skill', 'outside', '', '', '{}', '/etc/skills/outside/SKILL.md', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-relative', 'skill', 'relative', '', '', '{}', 'skills/relative/SKILL.md', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-dotdot', 'skill', 'dotdot', '', '', '{}', '~/.claude/skills/../../escape/SKILL.md', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-deep', 'skill', 'Émile', 'accented', '', '{}', '~/.claude/skills/emile/nested/SKILL.md', '', 'manual', '~', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-shared', 'skill', 'shared-skill', 'Shared (manual)', '', '{}', '~/.agents/skills/shared-skill', 'seed', 'manual', 'shared-skill@market', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-cursor-dup', 'skill', 'Zeta Host', 'library copy', '', '{}', '~/.cursor/skills-cursor/zeta/SKILL.md', 'seed', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-old-cmd', 'command', 'old', '', '', '{}', '~/.config/opencode/command/old.md', 'seed', 'manual', 'relative/origin', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-foreign-origin', 'skill', 'foreign', '', '', '{}', '~/.claude/skills/foreign/SKILL.md', '', 'local_snapshot', '/srv/elsewhere', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-home-origin', 'agent', 'helper', '', '', '{}', '~/.claude/agents/helper.md', '', 'local_snapshot', '/tmp/ht-agent-projects/../ht-agent-projects', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-plugin', 'skill', 'plug-skill', '', '', '{}', '~/.claude/skills/plug/SKILL.md', 'seed', 'marketplace_link', 'p@m', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
