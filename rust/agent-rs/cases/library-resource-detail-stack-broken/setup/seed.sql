-- The active profile stacks `kid` and `ghost`, which is not in the library: the stack throws,
-- so only the profile's own resources count.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'kid', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-own', 'rule', 'own', '', 'own', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-kid', 'rule', 'kidrule', '', 'kid', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-kid', 'plugin', 'kid', '', '', '{"source_kind":"local"}', '', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-ghost', 'plugin', 'ghost', '', '', '{"source_kind":"local"}', '', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order")
  SELECT id, 'seed-own', 0 FROM plugins WHERE name = 'global default';
INSERT INTO plugin_resources (plugin_id, resource_id, "order")
  SELECT id, 'seed-ref-kid', 1 FROM plugins WHERE name = 'global default';
INSERT INTO plugin_resources (plugin_id, resource_id, "order")
  SELECT id, 'seed-ref-ghost', 2 FROM plugins WHERE name = 'global default';
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('01JDT000000000000000000001', 'seed-kid', 0);
