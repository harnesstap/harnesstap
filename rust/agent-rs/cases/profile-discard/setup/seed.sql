-- Profiles for POST /v1/profiles/:name/discard-resource and discard-all-resources (profile-discard).
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, default_environment_id) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000002', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000003', 'withskill', '1.0.0', '', '', 'authored', '', '["team", "profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000004', 'withagent', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL);
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000021', 'skill', 'alpha', '', 'Team alpha', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000022', 'agent', 'p', '', 'Team p', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000003', '01JDT000000000000000000021', 0, 'all'),
  ('01JDT000000000000000000004', '01JDT000000000000000000022', 0, 'all'),
  ('01JDT000000000000000000002', '01JDT000000000000000000021', 0, 'all');
