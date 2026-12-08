-- Profiles for PATCH /v1/profiles/:name, added after the boot's "global default".
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Old', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-work-2', 'work', '2.0.0', '', '', 'authored', 'Two', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z', NULL),
  ('seed-frozen', 'frozen', '1.0.0', '', '', 'authored', 'Ice', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-notprof', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('seed-blank-frozen', 'thawed', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '');
