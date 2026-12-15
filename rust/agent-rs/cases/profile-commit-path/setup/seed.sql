-- Profiles for POST /v1/profiles/:name/commit-resource by path (profile-commit-path).
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, frozen_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000003', 'withskill', '1.0.0', '', '', 'authored', '', '["team", "profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000007', 'other', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000008', 'frozen', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('01JDT000000000000000000009', 'withps', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT00000000000000000000A', 'frozenps', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('01JDT00000000000000000000B', 'projall', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT00000000000000000000C', 'withagent', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT00000000000000000000D', 'plain', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL);
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000021', 'skill', 'alpha', '', 'Team alpha', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000032', 'skill', 'ps', '', 'PS.', '{}', '/tmp/ht-agent-projects/profile-commit-path/proj/.claude/skills/ps/SKILL.md', 'project', 'local_snapshot', '/tmp/ht-agent-projects/profile-commit-path/proj', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000033', 'agent', 'helper', '', 'Old helper.', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000034', 'skill', 'gone', '', 'Gone.', '{}', 'manual', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000003', '01JDT000000000000000000021', 0, 'all'),
  ('01JDT000000000000000000009', '01JDT000000000000000000032', 0, 'all'),
  ('01JDT00000000000000000000A', '01JDT000000000000000000032', 0, 'all'),
  ('01JDT00000000000000000000C', '01JDT000000000000000000033', 0, 'all'),
  ('01JDT000000000000000000003', '01JDT000000000000000000034', 1, 'all');
INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) VALUES
  ('01JDT000000000000000000041', '01JDT000000000000000000032', 'project', NULL, '/tmp/ht-agent-projects/profile-commit-path/proj', 'claude-code', '.claude/skills/ps/SKILL.md', 'delete-file', 'skill:ps', 'h1', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000042', '01JDT000000000000000000032', 'project', NULL, '/tmp/ht-agent-projects/profile-commit-path/proj', 'codex', '.agents/skills/ps/SKILL.md', 'delete-file', 'skill:ps', 'h2', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
