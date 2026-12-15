INSERT INTO plugins (id, name, version, tags, created_at, updated_at) VALUES
  ('01HZZZZZZZZZZZZZZZZZZZZZA1', 'work', '1.0.0', '["team", "profile", "x", "profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA2', 'live', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA3', 'plain', '1.0.0', '["team"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA4', 'a/b', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA5', 'old', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA6', 'old', '2.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA7', 'été', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA8', 'parent', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01HZZZZZZZZZZZZZZZZZZZZZA9', 'stash', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
UPDATE plugins SET frozen_at = '2026-01-02T00:00:00.000Z' WHERE name = 'old' AND version = '1.0.0';
UPDATE plugins SET upstream_kind = 'extends', upstream_ref = 'parent', upstream_plugin_id = '01HZZZZZZZZZZZZZZZZZZZZZA8' WHERE name = 'work';
