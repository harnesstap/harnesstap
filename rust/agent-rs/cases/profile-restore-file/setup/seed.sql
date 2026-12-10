-- Plugins and one registered project (no snapshot) for POST /v1/profiles/:name/restore-file.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000003', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000007', 'empty', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at)
VALUES ('seed-bare', '', 'path:/tmp/ht-agent-projects/profile-restore-file/bare', 'bare', '/tmp/ht-agent-projects/profile-restore-file/bare', '', '2026-01-01T00:00:00.000Z');
