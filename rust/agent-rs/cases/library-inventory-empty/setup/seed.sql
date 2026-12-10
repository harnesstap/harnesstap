-- One resource and no registered harness: the row is not set up anywhere.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('inv-only', 'skill', 'only', '', '', '{}', 'skills/only', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
DELETE FROM harness_preferences;
