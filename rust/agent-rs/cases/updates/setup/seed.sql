-- Stored upstream checks for GET /v1/updates and the dismissals.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, upstream_kind, upstream_ref, upstream_version_at_link, frozen_at) VALUES
  ('u-1', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('u-2', 'team', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'acme/main/team@^1.0.0', '1.0.0', NULL),
  ('u-3', 'lib', '1.0.0', '', '', 'catalog', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('u-4', 'forked', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'fork', 'acme/main/forked', '1.0.0', NULL),
  ('u-5', 'other', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('u-6', 'tool', '1.0.0', '', '', 'upstream', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('u-7', 'lib', '0.9.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', '2026-01-02T00:00:00.000Z'),
  ('u-8', 'child', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'extends', 'work', '1.0.0', NULL);
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('u-r1', 'plugin', 'lib', '', '', '{"source_kind":"local"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('u-r2', 'plugin', 'forked', '', '', '{"source_kind":"local"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('u-r3', 'plugin', 'acme/main/base', '', '', '{"source_kind":"catalog"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('u-1', 'u-r1', 0, 'all'),
  ('u-5', 'u-r2', 0, 'all'),
  ('u-5', 'u-r3', 1, 'all');
INSERT INTO upstream_checks (plugin_name, ref, local_version, latest_in_range, latest_major, status, checked_at, dismissed_version, message) VALUES
  ('lib', 'acme/main/lib@^1.0.0', '1.0.0', '1.2.0', '2.0.0', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('lib', 'acme/main/lib-extra', '1.0.0', '', '3.0.0', 'major', '2026-01-01T00:00:00.000Z', '', ''),
  ('forked', 'acme/main/forked', '1.0.0', '', '2.0.0', 'major', '2026-01-01T00:00:00.000Z', '', ''),
  ('team', 'acme/main/team@^1.0.0', '1.0.0', '1.1.0', '', 'update', '2026-01-01T00:00:00.000Z', '1.1.0', ''),
  ('base', 'acme/main/base@1.0.0', '1.0.0', '1.0.1', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('tool', 'x@y@2', '1.0.0', '', '', 'unreachable', '2026-01-01T00:00:00.000Z', '', 'Its down'),
  ('gone', '@at', '1.0.0', '1.5.0', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('work', 'w', '1.0.0', '', '', 'current', '2026-01-01T00:00:00.000Z', '', ''),
  ('sp ace', 's', '1.0.0', '1.0.1', '', 'update', '2026-01-01T00:00:00.000Z', '', ''),
  ('zed', 'z', '1.0.0', '1.0.1', '2.0.0', 'major', '2026-01-01T00:00:00.000Z', '1.9.0', '');
