-- A previous sync placed the review skill in the shared hub and in OpenCode's folder.
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m1', r.id, 'global', NULL, r.origin_ref, 'codex', '.agents/skills/review/SKILL.md', 'delete-file', 'seed', 'h1', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'skill' AND r.name = 'review' AND r.origin_ref LIKE '/%' LIMIT 1;
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m2', r.id, 'global', NULL, r.origin_ref, 'opencode', '.config/opencode/skills/review/SKILL.md', 'delete-file', 'seed', 'h2', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'skill' AND r.name = 'review' AND r.origin_ref LIKE '/%' LIMIT 1;
