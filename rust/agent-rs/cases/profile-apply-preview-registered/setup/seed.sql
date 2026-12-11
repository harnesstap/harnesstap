-- A registered harness set (so no `not_set_up`) for POST /v1/profiles/apply-preview.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000003', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor"]', '2026-01-01T00:00:00.000Z');
