-- A profile with scoped attachments and no registered harness.
DELETE FROM harness_preferences;
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'rule', 'r1', '', 'Rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'rule', 'r2', '', 'Rule', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000001', '01JDT000000000000000000011', 0, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000012', 1, '["cursor"]');
