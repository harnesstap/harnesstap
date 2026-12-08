-- p2 has its own harness set (Cursor with Codex) and Cursor skill mode. An earlier sync wrote
-- AGENTS.md there; it changed since (the hash differs).
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at)
VALUES ('seed-p2', '', 'path:/tmp/ht-agent-projects/harness-sync-project-own/p2', 'p2', '/tmp/ht-agent-projects/harness-sync-project-own/p2', '', '2026-01-01T00:00:00.000Z');
INSERT INTO project_harnesses (project_id, registered_harnesses, materialization_strategy, cursor_skill_mode, updated_at)
VALUES ('seed-p2', '["cursor","codex"]', 'symlink-preferred', 'always-on', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, created_at, updated_at)
VALUES ('seed-r1', 'instruction', 'style', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
VALUES ('seed-m1', 'seed-r1', 'project', NULL, '/tmp/ht-agent-projects/harness-sync-project-own/p2', 'codex', 'AGENTS.md', 'edit-file', 'instruction:style', 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
