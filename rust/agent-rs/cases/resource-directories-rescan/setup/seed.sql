-- The home skill imported at boot is gone, so the rescan imports it again; a stale snapshot row
-- from p1 is reconciled away.
DELETE FROM resources WHERE type = 'skill' AND name = 'h1';
INSERT INTO resources (id, type, name, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01J0000000000000000000000X', 'rule', 'gone', 'project', 'local_snapshot', '/tmp/ht-agent-projects/resource-directories-rescan/p1', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
