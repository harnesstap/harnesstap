-- Profiles, library plugins and resources for POST, DELETE and PATCH /v1/profiles/:name/attachments.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, upstream_kind, upstream_ref, upstream_version_at_link) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work one', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000002', 'work', '2.0.0', '', '', 'authored', 'Work two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000003', 'team', '1.0.0', '', '', 'authored', 'Team', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000004', 'frozen', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000005', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000006', 'lib-a', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000007', 'lib-b', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'skill', 's1', '', 'Skill one', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'rule', 'r1', '', 'Rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000013', 'command', 'c1', '', 'Command', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000014', 'agent', 'a1', '', 'Agent', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000015', 'plugin', 'mp', '', '{}', '{"source_kind":"marketplace","marketplace_name":"mkt"}', 'composition:plugin', 'mkt', 'marketplace_link', 'mp@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000016', 'plugin', 'dep', '', '{}', '{"source_kind":"local","version_constraint":"^1.0.0"}', 'composition:plugin', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000017', 'plugin', 'bad', '', '{}', '{"source_kind":"local","version_constraint":"not a range"}', 'composition:plugin', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000018', 'plugin', 'star', '', '{}', '{"source_kind":"local","version_constraint":"*"}', 'composition:plugin', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000019', 'plugin', 'r', '', '{}', '{"source_kind":"git"}', 'composition:plugin', '', 'marketplace_link', 'https://github.com/o/r', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000003', '01JDT000000000000000000013', 0, 'all'),
  ('01JDT000000000000000000003', '01JDT000000000000000000015', 1, 'all'),
  ('01JDT000000000000000000004', '01JDT000000000000000000013', 0, 'all');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor","claude-code",""]', '2020-01-01T00:00:00.000Z');
