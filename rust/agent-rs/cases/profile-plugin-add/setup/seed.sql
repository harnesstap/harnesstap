-- Plugins for POST /v1/profiles/:name/plugins, added after the boot's "global default".
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, claude_config) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '{}'),
  ('01JDT000000000000000000002', 'work', '2.0.0', '', '', 'authored', 'Work two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, '{}'),
  ('01JDT000000000000000000003', 'frozen', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '{}'),
  ('01JDT000000000000000000004', 'frozen-pinned', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z', '{"plugins":[{"id":"held@mk","version":"latest","enabled":true}]}'),
  ('01JDT000000000000000000005', 'tool', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '{}');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-pin', 'plugin', 'held', 'Dependency: held@mk', '{}', '{"source_kind":"marketplace","marketplace_name":"mk","sync_status":"never_synced","portable":"reference"}', 'composition:plugin', 'mk', 'marketplace_link', 'held@mk', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000004', 'seed-pin', 0, 'all');
