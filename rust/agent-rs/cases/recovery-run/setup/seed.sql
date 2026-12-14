-- Plugins and dependencies for POST /v1/recovery/run.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, overrides) VALUES
  ('01JDT000000000000000000001', 'app', '1.0.0', '', '', 'authored', 'App', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, ''),
  ('01JDT000000000000000000002', 'frozen', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', '{}'),
  ('01JDT000000000000000000003', 'ov', '1.0.0', '', '', 'authored', '', '["x"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '{"versions":{"kid":"1.0.0"},"resources":{}}'),
  ('01JDT000000000000000000004', 'existing', '1.0.0', '', '', 'authored', 'Here already', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, '');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'plugin', 'kid', 'Dependency: kid', '{}', '{"source_kind":"local","sync_status":"never_synced","portable":"reference"}', 'composition:plugin', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'plugin', 'cat', '', '{}', '{"source_kind":"catalog"}', 'composition:plugin', 'acme/tools', 'marketplace_link', 'acme/tools/cat', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000013', 'plugin', 'dup', '', '{}', '{"source_kind":"catalog"}', 'composition:plugin', 'a/x', 'marketplace_link', 'a/x/dup', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000014', 'plugin', 'dup', '', '{}', '{"source_kind":"catalog"}', 'composition:plugin', 'b/y', 'marketplace_link', 'b/y/dup', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000015', 'plugin', 'mk', '', '{}', '{"source_kind":"marketplace","marketplace_name":"market"}', 'composition:plugin', 'market', 'marketplace_link', 'mk@market', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000016', 'plugin', 'gt', '', '{}', '{"source_kind":"git"}', 'composition:plugin', 'github.com/o', 'marketplace_link', 'https://github.com/o/gt.git/', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('01JDT000000000000000000001', '01JDT000000000000000000011', 0),
  ('01JDT000000000000000000001', '01JDT000000000000000000012', 1),
  ('01JDT000000000000000000001', '01JDT000000000000000000013', 2),
  ('01JDT000000000000000000001', '01JDT000000000000000000014', 3),
  ('01JDT000000000000000000001', '01JDT000000000000000000015', 4),
  ('01JDT000000000000000000001', '01JDT000000000000000000016', 5),
  ('01JDT000000000000000000002', '01JDT000000000000000000011', 0);
