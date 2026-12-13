DELETE FROM plugins;
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('seed-tooling-1', 'tooling', '1.0.0', '', '', 'authored', 'Not a profile', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
