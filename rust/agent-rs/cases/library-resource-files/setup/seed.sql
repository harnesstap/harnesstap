-- Resources for GET /v1/library/resources/:selector/files: package entries, plain files, ambiguity.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-pkg', 'skill', 'pkg', '', '', '{}', 'skills/pkg', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-notpkg', 'rule', 'notpkg', '', '', '{}', '~/notes/r.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-manual', 'instruction', 'plain', '', 'text', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-plugjson', 'agent', 'plugjson', '', '', '{}', '/tmp/ht-agent-projects/library-resource-files/plug/plugin.json', '', 'local_snapshot', '/tmp/ht-agent-projects/library-resource-files/plug', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-dup-1', 'skill', 'dup', '', '', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-dup-2', 'rule', 'dup', '', '', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-emile', 'skill', 'émile', '', '', '{}', '~/uni/été', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-twin-1', 'skill', 'twin', '', '', '{}', 'manual', 'alpha', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-twin-2', 'skill', 'twin', '', '', '{}', 'manual', 'beta', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
