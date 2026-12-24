-- Plugins, attachments, versions and upstream links for the /v1/library/plugins/:selector routes.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, upstream_kind, upstream_ref, upstream_version_at_link) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["team","profile"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '', '', ''),
  ('seed-p2', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('seed-p3', 'parent', '1.2.0', '', '', 'authored', 'Parent', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('seed-p4', 'child', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'parent', '1.2.0'),
  ('seed-p5', 'orphan', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'ghost', '2.0.0'),
  ('seed-p6', 'forked', '1.0.0', '', '', 'upstream', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'fork', 'parent', '1.2.0'),
  ('seed-p7', 'dep', '1.4.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', ''),
  ('seed-p8', 'bare', '0.1.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-r11', 'skill', 's1', '', 'Skill one', '{}', '~/notes/s1.md', '', 'local_snapshot', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r12', 'hook', 'h1', '', '  echo hi  ', '{"event":"PostToolUse","matcher":"Edit"}', '~/.claude/settings.json', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r13', 'rule', 'r1', '', 'Rule', '{}', 'manual', '', 'manual', 'r1-origin', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r14', 'plugin', 'dep', '', '', '{"source_kind":"local","version_constraint":"^1.0.0"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r15', 'plugin', 'mp', '', '', '{"source_kind":"marketplace"}', '', '', 'marketplace_link', 'mp@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r16', 'plugin', 'work', '', '', '{"source_kind":"marketplace"}', '', 'self', 'marketplace_link', 'work@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r17', 'skill', 'ps1', '', 'Parent skill', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r18', 'rule', 'pr1', '', 'Parent rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r19', 'rule', 'shared', '', 'Shared', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r20', 'command', 'c1', '', 'Cmd', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000001', 'seed-r13', 0, '["opencode"]'),
  ('01JDT000000000000000000001', 'seed-r11', 1, 'all'),
  ('01JDT000000000000000000001', 'seed-r12', 2, '["cursor","claude-code"]'),
  ('01JDT000000000000000000001', 'seed-r14', 3, 'all'),
  ('01JDT000000000000000000001', 'seed-r15', 4, '["cursor"]'),
  ('01JDT000000000000000000001', 'seed-r16', 5, 'all'),
  ('01JDT000000000000000000001', 'seed-r20', 6, '[]'),
  ('seed-p3', 'seed-r17', 0, 'all'),
  ('seed-p3', 'seed-r18', 1, 'all'),
  ('seed-p3', 'seed-r19', 2, 'all'),
  ('seed-p4', 'seed-r19', 0, 'all'),
  ('seed-p4', 'seed-r20', 1, 'all'),
  ('seed-p6', 'seed-r13', 0, 'all');
INSERT INTO plugin_excludes (plugin_id, entry, created_at) VALUES
  ('seed-p4', 'rule:pr1', '2020-01-01T00:00:00.000Z'),
  ('seed-p4', 'agent:gone', '2020-01-01T00:00:00.000Z');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor","claude-code",""]', '2020-01-01T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at) VALUES
  ('seed-k1', 'kit', '1.0.0', '', '', 'authored', 'First', '["a"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-k2', 'kit', '1.1.0', '', '', 'authored', 'Second', '["b"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', NULL),
  ('seed-u1', 'upst', '1.0.0', 'acme', 'main', 'upstream', 'Up', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-c1', 'cat', '1.0.0', 'acme', 'main', 'catalog', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-f1', 'iced', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('seed-k1', 'seed-r11', 0, 'all'),
  ('seed-k1', 'seed-r13', 1, '["cursor"]'),
  ('seed-k2', 'seed-r20', 0, 'all'),
  ('seed-u1', 'seed-r13', 0, 'all'),
  ('seed-c1', 'seed-r13', 0, 'all');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-d1', 'rule', 'twice', '', 'A', '{}', 'manual', 'x', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-d2', 'rule', 'twice', '', 'B', '{}', 'manual', 'y', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO imported_snapshots (id, source_kind, source_label, plugin_name, plugin_version, resource_ids, metadata, created_at) VALUES
  ('seed-s1', 'claude-plugin', 'upst', 'upst', '1.0.0', '[]', '{"source_plugin_kind":"agent-plugin","legacy_warnings":["Old layout",3],"spec_load":{"ok":false,"mcpDisabled":"bad file","skipped":[{"component":"skill","name":"x","reason":"no SKILL.md","more":1},{"component":"skill"},null],"reported":[{"field":"name","message":"odd name"}]}}', '2026-01-01T00:00:00.000Z'),
  ('seed-s2', 'cursor-plugin', 'cat', 'cat', '1.0.0', '[]', '{"spec_load":{"ok":true,"skipped":[],"reported":[]}}', '2026-01-01T00:00:00.000Z');
INSERT INTO environments (id, name, description, created_at, updated_at) VALUES
  ('seed-e1', 'dev', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
