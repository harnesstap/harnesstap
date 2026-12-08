-- Plugins, plugin-typed resources and an apply snapshot for POST /v1/profiles/:name/rename.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000002', 'other', '1.0.0', '', '', 'authored', '', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000003', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000004', 'taken', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000005', 'dup', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000006', 'dup', '2.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000011', 'plugin', 'work', '', '', '{}', '', '', 'manual', 'work', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000012', 'plugin', 'work', '', '', '{}', '', 'ns2', 'manual', 'other-ref', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000013', 'plugin', 'work', '', '', '{}', '', 'ns3', 'manual', 'work', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000014', 'plugin', 'renamed', '', '', '{}', '', 'ns3', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
INSERT INTO global_apply_snapshots (id, profile_name, plugin_ids, created_at) VALUES
  ('01JDT000000000000000000021', 'work', '[]', '2020-01-01T00:00:00.000Z');
