-- Resources for GET /v1/library/resources: path lookups, hook wires, filtering and order.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-bare', 'skill', 'foo', 'Found under ~/.agents', '', '{}', 'skills/foo', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-09T00:00:00.000Z'),
  ('seed-tilde', 'rule', 'notes', 'Émile 🙂 "quoted"', '', '{}', '~/notes/r.md', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('seed-manual', 'instruction', 'plain', '', 'text', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-07T00:00:00.000Z'),
  ('seed-hook-full', 'hook', 'guard', '', 'ignored', '{"event":" PreToolUse ","script":"  ./guard.sh ","matcher":"Bash","hook_entry":{"type":"command"}}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('seed-hook-content', 'hook', 'content only', '', '  echo hi
', '{"hook_entry":["command"],"matcher":5}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('seed-hook-empty', 'hook', 'empty', '', '   ', '{"event":"","matcher":"x"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-hook-array', 'hook', 'array meta', '', 'run', '["event"]', '', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-origin', 'rule', 'a', '', '', '{}', 'rules/a.md', '', 'local_snapshot', '/tmp/ht-agent-projects/library-resources/repo', '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z'),
  ('seed-plugin-ref', 'command', 'cmd', '', '', '{}', 'missing.md', 'plug', 'marketplace_link', 'plug@mkt', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('seed-abs-dir', 'skill', 'abs', '', '', '{}', '/tmp/ht-agent-projects/library-resources/abs-skill', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-missing', 'agent', 'gone', '', '', '{}', '/tmp/ht-agent-projects/library-resources/nope.md', '', 'local_snapshot', '/tmp/ht-agent-projects/library-resources/nowhere', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-plugin', 'plugin', 'hidden plugin', '', '', '{}', 'composition:plugin', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-10T00:00:00.000Z');
