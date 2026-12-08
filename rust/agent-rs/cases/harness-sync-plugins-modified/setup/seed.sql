-- An earlier sync wrote the linter skill into Claude's plugin cache and the planner command into
-- Cursor's local plugins; both changed since (the hashes differ). The linter rule there is the
-- user's own (no row).
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m1', r.id, 'global', NULL, (SELECT origin_ref FROM resources WHERE type = 'skill' AND name = 'review' AND origin_ref LIKE '/%' LIMIT 1), 'claude-code', '.claude/plugins/cache/obra/linter/0.3.0/skills/lint/SKILL.md', 'delete-file', 'plugin:linter@obra', 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'plugin' AND r.name = 'linter' LIMIT 1;
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m2', r.id, 'global', NULL, (SELECT origin_ref FROM resources WHERE type = 'skill' AND name = 'review' AND origin_ref LIKE '/%' LIMIT 1), 'cursor', '.cursor/plugins/local/planner/commands/plan.md', 'delete-file', 'plugin:planner@obra', 'sha256:1111111111111111111111111111111111111111111111111111111111111111', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'plugin' AND r.name = 'planner' LIMIT 1;
