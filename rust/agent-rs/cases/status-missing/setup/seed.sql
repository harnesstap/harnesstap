DELETE FROM plugins;
INSERT INTO upstream_checks (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, dismissed_version, message) VALUES
  ('alpha', 'alpha@^1.0.0', '1.0.0', '1.2.0', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('beta', 'acme/tools/beta@^1.0.0', '1.0.0', '1.1.0', '', 'update', '2026-01-01T00:00:00.000Z', '1.1.0', ''),
  ('beta', 'beta@^1.0.0', '1.0.0', '1.3.0', '', 'update', '2026-01-01T00:00:00.000Z', '1.1.0', ''),
  ('delta', 'delta@^2.0.0', '2.0.0', '2.0.0', '3.0.0', 'major', '2026-01-01T00:00:00.000Z', '', ''),
  ('epsilon', 'epsilon@^1.0.0', '1.0.0', '1.0.0', '2.0.0', 'major', '2026-01-01T00:00:00.000Z', '2.0.0', ''),
  ('gamma', 'gamma@^1.0.0', '1.0.0', '1.0.0', '', 'current', '2026-01-01T00:00:00.000Z', '', ''),
  ('kappa', 'kappa@^1.0.0', '1.0.0', '', '', 'unreachable', '2026-01-01T00:00:00.000Z', '', 'offline'),
  ('Zeta', 'Zeta@^1.0.0', '1.0.0', '1.0.1', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('ápha', 'ápha@^0.1.0', '0.1.0', '0.1.5', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('eta', 'eta@^1.0.0', '1.0.0', '1.4.0', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('theta', 'theta@^1.0.0', '1.0.0', '1.9.0', '', 'update', '2026-01-01T00:00:00.000Z', '', '');
INSERT INTO notifications (id, kind, title, body, plugin_name, payload, created_at, read_at) VALUES
  ('n1', 'update', 'One', '', 'alpha', '{"version":"1.2.0"}', '2026-01-01T00:00:00.000Z', NULL),
  ('n2', 'update', 'Two', '', 'beta', '{"version":"1.3.0"}', '2026-01-02T00:00:00.000Z', NULL),
  ('n3', 'update', 'Three', '', 'gamma', '{"version":"1.0.0"}', '2026-01-03T00:00:00.000Z', '2026-01-04T00:00:00.000Z');
