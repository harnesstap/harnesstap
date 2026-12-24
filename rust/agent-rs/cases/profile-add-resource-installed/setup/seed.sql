-- A profile whose parts come from installed plugins: a skill Claude Code loads from its own
-- install of tidy@mkt, one of a plugin nobody installed, and an MCP server of the installed kit,
-- its data folder made before.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000002', 'kit', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000003', 'spare', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000021', 'skill', 'tidy-skill', 'Tidies', 'Tidy.', '{}', 'manual', '', 'marketplace_link', 'tidy@mkt', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000022', 'skill', 'absent-skill', '', 'Absent.', '{}', 'manual', '', 'marketplace_link', 'absent@mkt', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000023', 'mcp_server', 'kit-server', '', '', '{"transport":"stdio","command":"./bin/run.sh","args":["${CLAUDE_PLUGIN_ROOT}/x"],"env":{"DATA":"${CLAUDE_PLUGIN_DATA}"}}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000001', '01JDT000000000000000000021', 0, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000022', 1, 'all'),
  ('01JDT000000000000000000001', '01JDT000000000000000000023', 2, 'all'),
  ('01JDT000000000000000000002', '01JDT000000000000000000023', 0, 'all');
INSERT INTO plugin_install_files (plugin_name, plugin_version, relative_path, content_hash) VALUES
  ('kit', '1.0.0', 'bin/run.sh', 'h');
INSERT INTO plugin_data_dirs (plugin_name, path, created_at) VALUES ('kit', '', '2026-01-01T00:00:00.000Z');
