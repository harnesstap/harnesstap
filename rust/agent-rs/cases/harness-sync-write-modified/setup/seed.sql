-- A previous sync wrote Claude's helper agent; the file has changed since (the hash differs).
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m1', r.id, 'global', NULL, r.origin_ref, 'claude-code', '.claude/agents/helper.md', 'delete-file', 'agent:helper', 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'agent' AND r.name = 'helper' AND r.origin_ref LIKE '/%' LIMIT 1;
