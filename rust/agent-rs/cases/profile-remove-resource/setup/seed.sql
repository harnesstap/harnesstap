-- Profiles, attachments and plugin pins for POST /v1/profiles/:name/remove-resource.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, upstream_kind, upstream_ref, upstream_version_at_link) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000002', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000003', 'frozen', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', '', '', ''),
  ('01JDT000000000000000000004', 'parent', '1.2.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000005', 'child', '1.0.0', '', '', 'authored', '', '["profile"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, 'extends', 'parent', '1.2.0'),
  ('01JDT000000000000000000006', 'pinned', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000007', 'pinned', '2.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, '', '', '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'skill', 's1', '', 'Skill one', '{}', '~/notes/s1.md', '', 'local_snapshot', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'hook', 'h1', '', '  echo hi  ', '{"event":"PostToolUse","matcher":"Edit"}', '~/.claude/settings.json', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000013', 'rule', 'r1', '', 'Rule', '{}', 'manual', '', 'manual', 'r1-origin', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000014', 'rule', 'twin', '', 'Twin a', '{}', 'manual', 'nsa', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000015', 'rule', 'twin', '', 'Twin b', '{}', 'manual', 'nsb', 'manual', '', '2020-01-02T00:00:00.000Z', '2020-01-02T00:00:00.000Z'),
  ('01JDT000000000000000000016', 'command', 'loose', '', 'Not attached', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000017', 'skill', 'ps1', '', 'Parent skill', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000018', 'rule', 'cr1', '', 'Child rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000019', 'plugin', 'mp', '', '', '{"source_kind":"marketplace"}', '', '', 'marketplace_link', 'mp@mkt', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000020', 'agent', 'a1', '', 'Agent', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000001', '01JDT000000000000000000013', 0, '["opencode"]'),
  ('01JDT000000000000000000001', '01JDT000000000000000000011', 1, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000012', 2, '["cursor","claude-code"]'),
  ('01JDT000000000000000000001', '01JDT000000000000000000014', 3, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000020', 4, 'all'),
  ('01JDT000000000000000000003', '01JDT000000000000000000013', 0, 'all'),
  ('01JDT000000000000000000004', '01JDT000000000000000000017', 0, 'all'),
  ('01JDT000000000000000000005', '01JDT000000000000000000018', 0, 'all'),
  ('01JDT000000000000000000007', '01JDT000000000000000000019', 0, 'all'),
  ('01JDT000000000000000000007', '01JDT000000000000000000020', 1, 'all'),
  ('01JDT000000000000000000006', '01JDT000000000000000000020', 0, 'all');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor","claude-code",""]', '2020-01-01T00:00:00.000Z');
-- A profile stacking library plugins: `stacked` stacks `kid` and the frozen `icy`, `kid` stacks
-- `grand`; `broken` stacks a plugin that is not in the library.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, upstream_kind, upstream_ref, upstream_version_at_link) VALUES
  ('01JDT000000000000000000008', 'stacked', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT000000000000000000009', 'kid', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT00000000000000000000A', 'grand', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', ''),
  ('01JDT00000000000000000000B', 'icy', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', '', '', ''),
  ('01JDT00000000000000000000C', 'broken', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '', '', '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000021', 'rule', 'sr1', '', 'Stacked rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000022', 'skill', 'kr1', '', 'Kid skill', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000023', 'command', 'gr1', '', 'Grand command', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000024', 'agent', 'kr2', '', 'Kid agent', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000025', 'rule', 'ir1', '', 'Icy rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000026', 'rule', 'both', '', 'Shared rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000027', 'plugin', 'kid', '', '', '{"source_kind":"local","version_constraint":"latest"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000028', 'plugin', 'grand', '', '', '{"source_kind":"local"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000029', 'plugin', 'icy', '', '', '{"source_kind":"local","version_constraint":"1.0.0"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT00000000000000000002A', 'plugin', 'ghost', '', '', '{"source_kind":"local"}', '', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000008', '01JDT000000000000000000021', 0, 'all'),
  ('01JDT000000000000000000008', '01JDT000000000000000000026', 1, 'all'),
  ('01JDT000000000000000000008', '01JDT000000000000000000027', 2, 'all'),
  ('01JDT000000000000000000008', '01JDT000000000000000000029', 3, 'all'),
  ('01JDT000000000000000000009', '01JDT000000000000000000022', 0, 'all'),
  ('01JDT000000000000000000009', '01JDT000000000000000000024', 1, '["cursor"]'),
  ('01JDT000000000000000000009', '01JDT000000000000000000026', 2, 'all'),
  ('01JDT000000000000000000009', '01JDT000000000000000000028', 3, 'all'),
  ('01JDT00000000000000000000A', '01JDT000000000000000000023', 0, 'all'),
  ('01JDT00000000000000000000B', '01JDT000000000000000000025', 0, 'all'),
  ('01JDT00000000000000000000C', '01JDT000000000000000000021', 0, 'all'),
  ('01JDT00000000000000000000C', '01JDT00000000000000000002A', 1, 'all');
