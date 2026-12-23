-- Resources and ledger rows for PATCH and DELETE /v1/library/resources/:selector. Ledger roots sit
-- under the fixed project folder; home paths come from scans and ~/ sources.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES
  ('01JDP000000000000000000001', 'rule', 'standalone', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000002', 'rule', 'edited', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000003', 'rule', 'nohash', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000004', 'rule', 'multi', '', '', '{}', 'manual', 'team', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000005', 'skill', 'owned', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000006', 'rule', 'changed', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000007', 'mcp_server', 'gh-mcp', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000008', 'env_var', 'API_TOKEN', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000009', 'mcp_server', 'local-mcp', '', '', '{}', '~/.claude.json#local:/x/y', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000010', 'mcp_server', 'other', '', '', '{"claude_mcp_scope":"local"}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000011', 'rule', 'notes', '', '', '{}', '~/notes/r.md', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000012', 'hook', 'cfg-hook', '', '', '{}', '~/cfg/hooks.json', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000013', 'mcp_server', 'src-mcp', '', '', '{}', '  ~/cfg/mcp.json  ', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000014', 'mcp_server', 'cj', '', '', '{}', '~/cfg/.claude.json', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000015', 'skill', 'mine', '', '', '{}', '~/myskills/s/SKILL.md', '', 'local_snapshot', '~/myskills/s/SKILL.md', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000016', 'agent', 'planner', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000017', 'skill', 'twin', '', '', '{}', 'manual', 'a', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000018', 'skill', 'twin', '', '', '{}', 'manual', 'b', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000019', 'rule', 'lonely', '', '', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000020', 'rule', 'abs', '', '', '{}', '/tmp/ht-agent-projects/library-resource-edit/root/rules/nohash.md', '', 'manual', '/tmp/ht-agent-projects/library-resource-edit/root/missing-origin.md', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000021', 'mcp_server', 'ip-mcp', '', '', '{}', '~/cfg/installed_plugins.json', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000022', 'rule', 'skill-shaped', '', '', '{}', '~/myskills/s/SKILL.md', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at) VALUES
  ('proj-demo', '', 'demo', 'Demo', '/tmp/ht-agent-projects/library-resource-edit/proj', '', '2026-01-01T00:00:00.000Z'),
  ('proj-gone', '', 'gone', 'Gone', '/tmp/ht-agent-projects/library-resource-edit/nowhere', '', '2026-01-01T00:00:00.000Z'),
  ('proj-root', '', 'root', 'Root', '/tmp/ht-agent-projects/library-resource-edit/root', '', '2026-01-01T00:00:00.000Z');
INSERT INTO resource_materializations (id, resource_id, scope, project_id, root_path, platform_id, path, action, ownership_key, generated_hash, managed_container, created_at, updated_at) VALUES
  ('m01', '01JDP000000000000000000001', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'rules/standalone.md', 'delete-file', 'rule:standalone', 'sha256:5b565a33b80b75dc462328a68cb5b57d31e3fe1a246438e70629059fcb8aca19', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m02', '01JDP000000000000000000002', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'rules/edited.md', 'delete-file', 'rule:edited', 'sha256:0682c5f2076f099c34cfdd15a9e063849ed437a49677e6fcc5b4198c76575be5', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m03', '01JDP000000000000000000003', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'cursor', '/tmp/ht-agent-projects/library-resource-edit/root/rules/nohash.md', 'delete-file', 'rule:nohash', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m04', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', '../outside.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m05', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'missing.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m06', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'adir', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m07', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', '.', 'delete-directory', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m08', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'cursor', '.cursor/skills-cursor/x/SKILL.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m09', '01JDP000000000000000000004', 'project', 'proj-gone', '/tmp/ht-agent-projects/library-resource-edit/root', 'codex', 'rules/nohash.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-02T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m10', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'codex', './rules/nohash.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-03T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m11', '01JDP000000000000000000004', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'codex', 'bad.json', 'edit-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m12', '01JDP000000000000000000005', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'skills/owned/SKILL.md', 'delete-directory', 'skill:owned', 'sha256:29fcddc21843bc748b85cb5f2337aff4f365fe6adfe6c1bcdc2eb045f2f3529c', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m13', '01JDP000000000000000000005', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'skills/dirskill', 'delete-directory', 'skill:owned', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m14', '01JDP000000000000000000006', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'skills/changed/SKILL.md', 'delete-directory', 'rule:changed', 'sha256:8147a2c8ec554091c72f8c4c4a0e90daea226aaf1f44f1fb2d7454672f5ce4ac', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m15', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'mcp.json', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m16', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'codex', 'config.toml', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m17', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'gemini-cli', 'bad.json', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m18', '01JDP000000000000000000008', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'settings.json', 'edit-file', 'env_var:API_TOKEN', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m19', '01JDP000000000000000000009', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'mcp.json', 'edit-file', 'mcp_server:local-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m20', '01JDP000000000000000000010', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'mcp.json', 'edit-file', 'mcp_server:other', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m21', '01JDP000000000000000000005', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'claude-code', 'skills/owned', 'delete-file', 'skill:owned', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m22', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'codex', 'config2.toml', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m23', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'grok-build', 'config3.toml', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m24', '01JDP000000000000000000007', 'global', NULL, '/tmp/ht-agent-projects/library-resource-edit/root', 'zed', 'zed.json', 'edit-file', 'mcp_server:gh-mcp', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m25', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'cursor', '.cursor/skills-cursor/../../rules/nohash.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('m26', '01JDP000000000000000000004', 'project', 'proj-root', '/tmp/ht-agent-projects/library-resource-edit/root', 'cursor', 'nodir/missing.md', 'delete-file', 'rule:multi@team', '', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
-- The boot imports the home skills and Cursor MCP; one of them gets a hash no scan matches.
UPDATE resources SET content_hash = 'sha256:0000' WHERE type = 'skill' AND name = 'mid';
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, content_hash, created_at, updated_at) VALUES
  ('01JDP000000000000000000031', 'plugin', 'dep', '', '', '{"source_kind":"local"}', '', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000032', 'rule', 'free', 'Free', 'Text', '{"a":1}', 'manual', 'ns', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDP000000000000000000033', 'rule', 'taken', '', 'Text', '{}', 'manual', 'ns', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('plain-id', 'rule', 'plain', '', 'Text', '{}', 'manual', '', 'manual', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDP000000000000000000041', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDP000000000000000000041', '01JDP000000000000000000032', 0, 'all'),
  ('01JDP000000000000000000041', '01JDP000000000000000000031', 1, 'all');
