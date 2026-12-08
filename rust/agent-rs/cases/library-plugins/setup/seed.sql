-- Plugins for GET /v1/library/plugins, added after the boot's "global default".
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('seed-work-1', 'work', '1.0.0', '', '', 'authored', 'Work stuff', '["profile","team"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-work-9', 'work', '9.0.0', 'acme', 'tools', 'catalog', 'Catalog copy', '["profile"]', 0, '2026-01-02T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-zeta', 'Zeta', '0.1.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-emile', 'émile', '1.0.0', '', '', 'authored', 'Accented', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-alpha', 'alpha', '1.0.0', '', '', 'authored', '', '["team","profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-project', 'project default', '1.0.0', '', '', 'authored', 'Project seed', '["profile","project"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-tooling', 'tooling', '2.0.0', '', '', 'authored', 'Not a profile', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-mixed-1', 'mixed', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-mixed-2', 'mixed', '2.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-multi-2', 'multi', '1.2.0', '', '', 'authored', 'Older', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-multi-10', 'multi', '1.10.0', '', '', 'authored', 'Newer', '["profile"]', 1, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('seed-upper', 'Alpha', '1.0.0', '', '', 'authored', 'Capital, sorts before lowercase in SQLite', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-quote', 'quote"d', '1.0.0-beta.1', '', '', 'authored', 'Line one
line two	tab "quoted" \ backslash', '["x","y"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-emoji', '🙂 smile', '0.0.1', '', '', 'authored', 'Emoji and 中文', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
