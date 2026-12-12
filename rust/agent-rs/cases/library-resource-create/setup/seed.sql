-- A skill already in the library, for the 409 of POST /v1/library/resources.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-r1', 'skill', 's1', '', 'Skill one', '{}', 'manual', '', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z'),
  ('seed-r2', 'skill', 'ns-skill', '', 'Namespaced', '{}', 'manual', 'team', 'manual', '', '2020-01-01T00:00:00.000Z', '2020-01-01T00:00:00.000Z');
