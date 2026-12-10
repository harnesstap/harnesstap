-- A stale snapshot row from p1 that the scan no longer finds: the add reconciles it away.
INSERT INTO resources (id, type, name, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-stale', 'rule', 'gone', 'project', 'local_snapshot', '/tmp/ht-agent-projects/resource-directories-write/p1', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
