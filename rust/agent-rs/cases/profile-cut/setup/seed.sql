-- Profiles for POST /v1/profiles/:name/cut, added after the boot's "global default".
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Old', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-work-2', 'work', '2.0.0', '', '', 'authored', 'Two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL),
  ('seed-frozen', 'frozen', '1.0.0', '', '', 'authored', 'Ice', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-notprof', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-thawed', 'thawed', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', ''),
  ('seed-team', 'team', '1.0.0', '', '', 'authored', 'Edited', '["profile","edited"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', NULL),
  ('seed-rich', 'rich', '1.0.0', '', '', 'authored', 'Rich', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-dep', 'dep', '1.4.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-hist-5', 'hist', '5.0.0', '', '', 'authored', 'Head', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z', NULL),
  ('seed-hist-1', 'hist', '1.0.0', '', '', 'authored', 'One', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-hist-2', 'hist', '2.0.0', '', '', 'authored', 'Two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-hist-3', 'hist', '3.0.0', '', '', 'authored', 'Three', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '2026-01-03T00:00:00.000Z');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-r1', 'skill', 's1', '', 'Skill one', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r2', 'rule', 'r1', '', 'Rule one', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r3', 'command', 'c1', '', 'Cmd', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r4', 'plugin', 'dep', '', '', '{"source_kind":"local","version_constraint":"^1.0.0"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r5', 'plugin', 'hist', '', '', '{"source_kind":"local","version_constraint":"1.0.0"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('seed-rich', 'seed-r2', 0, '["opencode"]'),
  ('seed-rich', 'seed-r1', 1, 'all'),
  ('seed-rich', 'seed-r3', 2, '["cursor","claude-code"]'),
  ('seed-rich', 'seed-r4', 3, 'all'),
  ('seed-team', 'seed-r3', 0, 'all'),
  ('seed-notprof', 'seed-r5', 0, 'all');
INSERT INTO plugin_excludes (plugin_id, entry, created_at) VALUES
  ('seed-rich', 'rule:gone', '2020-01-01T00:00:00.000Z'),
  ('seed-rich', 'agent:old', '2020-01-01T00:00:00.000Z'),
  ('seed-team', 'skill:hidden', '2020-01-01T00:00:00.000Z');
-- An older snapshot, without harness_scopes and excludes: the cut reads the head's excludes.
INSERT INTO plugin_working_snapshots (plugin_id, source_version, payload, created_at) VALUES
  ('seed-team', '1.0.0', '{"resource_ids":["seed-r1","","seed-r2"],"description":"Before","tags":["profile"],"claude_config":"{}","needs_config":"[]","default_environment_id":null,"source_version":"1.0.0","resolved_set":[{"name":"dep","version":"1.4.0"}]}', '2026-01-02T00:00:00.000Z');
