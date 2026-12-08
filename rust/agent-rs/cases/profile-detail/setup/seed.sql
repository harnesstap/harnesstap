-- Profiles, attachments, dependencies and upstream links for GET /v1/profiles/:name.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, upstream_kind, upstream_ref, upstream_version_at_link) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["team","profile"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000002', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000003', 'parent', '1.2.0', '', '', 'authored', 'Parent', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000004', 'child', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'parent', '1.2.0'),
  ('01JDT000000000000000000005', 'orphan', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'ghost', '2.0.0'),
  ('01JDT000000000000000000006', 'forked', '1.0.0', '', '', 'upstream', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'fork', 'parent', '1.2.0'),
  ('01JDT000000000000000000007', 'dep', '1.4.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000008', 'bare', '0.1.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'skill', 's1', '', 'Skill one', '{}', '~/notes/s1.md', '', 'local_snapshot', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'hook', 'h1', '', '  echo hi  ', '{"event":"PostToolUse","matcher":"Edit"}', '~/.claude/settings.json', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000013', 'rule', 'r1', '', 'Rule', '{}', 'manual', '', 'manual', 'r1-origin', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000014', 'plugin', 'dep', '', '', '{"source_kind":"local","version_constraint":"^1.0.0"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000015', 'plugin', 'mp', '', '', '{"source_kind":"marketplace"}', '', '', 'marketplace_link', 'mp@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000016', 'plugin', 'work', '', '', '{"source_kind":"marketplace"}', '', 'self', 'marketplace_link', 'work@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000017', 'skill', 'ps1', '', 'Parent skill', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000018', 'rule', 'pr1', '', 'Parent rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000019', 'rule', 'shared', '', 'Shared', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000020', 'command', 'c1', '', 'Cmd', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000001', '01JDT000000000000000000013', 0, '["opencode"]'),
  ('01JDT000000000000000000001', '01JDT000000000000000000011', 1, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000012', 2, '["cursor","claude-code"]'),
  ('01JDT000000000000000000001', '01JDT000000000000000000014', 3, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000015', 4, '["cursor"]'),
  ('01JDT000000000000000000001', '01JDT000000000000000000016', 5, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000020', 6, '[]'),
  ('01JDT000000000000000000003', '01JDT000000000000000000017', 0, 'all'),
  ('01JDT000000000000000000003', '01JDT000000000000000000018', 1, 'all'),
  ('01JDT000000000000000000003', '01JDT000000000000000000019', 2, 'all'),
  ('01JDT000000000000000000004', '01JDT000000000000000000019', 0, 'all'),
  ('01JDT000000000000000000004', '01JDT000000000000000000020', 1, 'all');
INSERT INTO plugin_excludes (plugin_id, entry, created_at) VALUES
  ('01JDT000000000000000000004', 'rule:pr1', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000004', 'agent:gone', '2020-01-01T00:00:00.000Z');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor","claude-code",""]', '2020-01-01T00:00:00.000Z');
