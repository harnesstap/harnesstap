-- Resources whose origin_ref points at the tracked directories.
INSERT INTO resources (id, type, name, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-r1', 'skill', 'from p1', 'local_snapshot', '/tmp/ht-agent-projects/resource-directories/p1', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-r2', 'rule', 'padded ref', 'local_snapshot', '  /tmp/ht-agent-projects/resource-directories/p1  ', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-r3', 'rule', 'missing dir', 'local_snapshot', '/tmp/ht-agent-projects/resource-directories/missing', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-r4', 'rule', 'trailing slash', 'local_snapshot', '/tmp/ht-agent-projects/resource-directories/p1/', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
