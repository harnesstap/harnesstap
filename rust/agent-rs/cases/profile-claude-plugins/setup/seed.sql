-- Profiles stacking a plugin with a Claude Code plugin config (marketplaces and plugin pins),
-- for POST /v1/profiles/:name/file-diff and restore-file (`applyClaudePluginExtensions`):
-- `stack` stacks `hostcfg` (a permission, so a settings.json is generated), `stack-rules`
-- stacks `hostrules` (a rule only, so the settings on disk are rewritten).
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, claude_config) VALUES
  ('01JDT000000000000000000031', 'stack', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{}'),
  ('01JDT000000000000000000032', 'stack-rules', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{}'),
  ('01JDT000000000000000000033', 'hostcfg', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{"marketplaces":{"mkt":{"source":{"source":"github","repo":"o/mkt"}},"9":{"source":{"source":"git","url":"https://example.invalid/nine.git"}}},"plugins":[{"id":"demo@mkt"},{"id":"off@mkt","enabled":false},{"id":"gone@mkt"}]}'),
  ('01JDT000000000000000000034', 'hostrules', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '{"marketplaces":{"mkt":{"source":{"source":"github","repo":"o/mkt"}}},"plugins":[{"id":"demo@mkt","enabled":true},{"id":"off@mkt"}]}');
INSERT INTO resources (id, type, name, namespace, metadata, content, origin_ref, created_at, updated_at) VALUES
  ('seed-hostcfg-perm', 'permission', 'allow-Bash(ls)', '', '{"action":"allow","pattern":"Bash(ls)"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-hostrules-rule', 'rule', 'style', '', '{"globs":[],"always_apply":true}', 'Use tabs.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-hostcfg', 'plugin', 'hostcfg', '', '{"source_kind":"local","version_constraint":"latest"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-hostrules', 'plugin', 'hostrules', '', '{"source_kind":"local","version_constraint":"latest"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('01JDT000000000000000000031', 'seed-ref-hostcfg', 0),
  ('01JDT000000000000000000032', 'seed-ref-hostrules', 0),
  ('01JDT000000000000000000033', 'seed-hostcfg-perm', 0),
  ('01JDT000000000000000000034', 'seed-hostrules-rule', 0);
