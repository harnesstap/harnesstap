-- The active profile's plugin loses its profile tag after the boot: it no longer counts.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-notes', 'rule', 'notes', '', 'stored', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order")
  SELECT id, 'seed-notes', 0 FROM plugins WHERE name = 'global default';
UPDATE plugins SET tags = '[]' WHERE name = 'global default';
