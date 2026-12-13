UPDATE plugins SET tags = '["team"]' WHERE name = 'global default';
INSERT INTO upstream_checks (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, dismissed_version, message) VALUES
  ('aaa', 'aaa@^1.0.0', '1.0.0', '1.0.0', '2.0.0', 'major', '2026-01-01T00:00:00.000Z', '1.5.0', ''),
  ('zzz', 'zzz@^1.0.0', '1.0.0', '1.0.2', '', 'update', '2026-01-01T00:00:00.000Z', '', '');
