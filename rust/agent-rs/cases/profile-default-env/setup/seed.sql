-- Profiles, a plugin that is not one, and environments, added after the boot.
INSERT INTO environments (id, name, description, created_at, updated_at) VALUES
  ('env-prod', 'prod', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('env-two', 'two words', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT0000000000000000000ZZ', 'by ulid', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at, default_environment_id) VALUES
  ('p-work-1', 'work', '1.0.0', '', '', 'authored', 'Old', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL),
  ('p-work-2', 'work', '2.0.0', '', '', 'authored', 'Two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL, NULL),
  ('p-linked', 'linked', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, 'env-two'),
  ('p-frozen', 'frozen', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z', 'env-prod'),
  ('p-notprof', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL),
  ('p-empty', 'empty', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL),
  ('p-cafe', 'café', '1.0.0', '', '', 'authored', '', '["profile"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL, NULL);
INSERT INTO plugins (id, name, version, tags, created_at, updated_at, upstream_kind, upstream_ref) VALUES
  ('p-child', 'child', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'gone/gone/gone@1.0.0');
