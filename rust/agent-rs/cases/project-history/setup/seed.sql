-- Projects whose folders do not exist, so their path ids read the same on every system.
INSERT INTO projects (id, local_id, name, local_path, created_at) VALUES
  ('p-app', 'path:/no-such-folder/app', 'app', '/no-such-folder/app', '2026-01-01T00:00:00.000Z'),
  ('p-bare', 'path:/no-such-folder/bare', 'bare', '/no-such-folder/bare', '2026-01-01T00:00:00.000Z');
INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES
  ('snap-app-one', 'p-app', 'First', '{"platform_files": {"claude-code": {"CLAUDE.md": "a", ".mcp.json": "{}"}, "cursor": {"AGENTS.md": "b"}}}', '2026-01-02T00:00:00.000Z'),
  ('snap-app-two', 'p-app', 'Été "two"', '{"platform_files": {}}', '2026-01-03T00:00:00.000Z'),
  ('snap-app-three', 'p-app', '', '{"platform_files": {"cursor": {}}, "disk_files": {"a": "b"}}', '2026-01-01T00:00:00.000Z');
