-- A profile with an MCP server, a permission, a hook and an env var, and a profile stacking a
-- plugin that links an MCP server, for POST /v1/profiles/:name/restore-file on MCP-linked
-- profiles (`generateFiles` with `process.cwd()`).
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000021', 'scoped', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000022', 'stack', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000023', 'tools', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, namespace, metadata, content, origin_ref, created_at, updated_at) VALUES
  ('seed-scoped-mcp', 'mcp_server', 'srv', '', '{"transport":"stdio","command":"node","args":["srv.js"],"env":{"B":"2","1":"one"}}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-scoped-perm', 'permission', 'allow-Bash(ls)', '', '{"action":"allow","pattern":"Bash(ls)"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-scoped-hook', 'hook', 'PreToolUse-Bash', '', '{"event":"PreToolUse","script":"echo pre","matcher":"Bash","timeout":30}', 'echo pre', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-scoped-env', 'env_var', 'API_KEY', '', '{"key":"API_KEY","value":"abc"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-tools-mcp', 'mcp_server', 'kit', '', '{"transport":"http","url":"https://example.invalid/kit"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-tools', 'plugin', 'tools', '', '{"source_kind":"local","version_constraint":"latest"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('01JDT000000000000000000021', 'seed-scoped-mcp', 0),
  ('01JDT000000000000000000021', 'seed-scoped-perm', 1),
  ('01JDT000000000000000000021', 'seed-scoped-hook', 2),
  ('01JDT000000000000000000021', 'seed-scoped-env', 3),
  ('01JDT000000000000000000022', 'seed-ref-tools', 0),
  ('01JDT000000000000000000023', 'seed-tools-mcp', 0);
