-- Resources for POST /v1/open-path: no file on disk, ambiguity, hints.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-gone', 'rule', 'gone', '', '', '{}', '~/gone.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-manual', 'instruction', 'plain', '', 'text', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-composed', 'agent', 'composed', '', 'text', '{}', 'composition:x', '', 'local_snapshot', '/tmp/ht-agent-projects/open-path/gone', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-plugref', 'command', 'plugref', '', 'text', '{}', 'manual', '', 'marketplace_link', 'foo@market', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-twin-1', 'skill', 'twin', '', '', '{}', 'manual', 'alpha', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-twin-2', 'skill', 'twin', '', '', '{}', 'manual', 'beta', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
-- A project root for the reveal roots: dir2 is outside it.
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at) VALUES
  ('seed-project', '', 'local-dir', 'dir', '/tmp/ht-agent-projects/open-path/dir', '', '2026-01-01T00:00:00.000Z');
