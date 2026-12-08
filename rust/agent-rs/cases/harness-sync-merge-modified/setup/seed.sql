-- Earlier syncs wrote Cursor's MCP config and Claude's CLAUDE.md; both changed since (the hashes differ).
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m1', r.id, 'global', NULL, r.origin_ref, 'cursor', '.cursor/mcp.json', 'edit-file', 'mcp_server:git', 'sha256:0000000000000000000000000000000000000000000000000000000000000000', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'mcp_server' AND r.name = 'git' AND r.origin_ref LIKE '/%' LIMIT 1;
INSERT INTO resource_materializations
  (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at)
SELECT 'seed-m2', r.id, 'global', NULL, r.origin_ref, 'claude-code', '.claude/CLAUDE.md', 'edit-file', 'instruction:style', 'sha256:1111111111111111111111111111111111111111111111111111111111111111', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'
FROM resources r WHERE r.type = 'instruction' AND r.name = 'style' AND r.origin_ref LIKE '/%' LIMIT 1;
