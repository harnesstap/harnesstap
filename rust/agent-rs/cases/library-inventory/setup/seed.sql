-- Rows for GET /v1/library/inventory: resources, plugin refs that collide, packages and labels.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('inv-claude', 'instruction', 'claude-instructions', '', '', '{}', '', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('inv-agents', 'instruction', 'agents-instructions', 'Shared file', '', '{}', 'AGENTS.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('inv-hook-full', 'hook', 'guard', '', 'ignored', '{"event":" PreToolUse ","script":"  ./bin/guard.sh --fast ","matcher":"Bash","hook_entry":{"type":"command"}}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('inv-hook-content', 'hook', 'stop-notify', '', '  npx notify-me
', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('inv-hook-empty', 'hook', 'empty hook', '', '   ', '{"event":""}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('inv-skill-z', 'skill', 'Zeta', 'Capital', '', '{}', 'skills/Zeta', '  team  ', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z'),
  ('inv-skill-e', 'skill', 'émile', 'Accented', '', '{}', 'skills/emile', '', 'local_snapshot', '/tmp/ht-agent-projects/library-inventory/repo', '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z'),
  ('inv-skill-a', 'skill', 'alpha', 'Lower', '', '{}', 'skills/alpha', 'global', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z'),
  ('inv-rule', 'rule', 'style', 'Work rules "quoted"', '', '{}', 'rules/style.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('inv-dup-a', 'plugin', 'dup', 'First dup', '', '{}', 'composition:plugin', 'mkt-a', 'marketplace_link', 'dup@mkt-a', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('inv-dup-b', 'plugin', 'dup', 'Second dup', '', '{}', 'composition:plugin', 'mkt-b', 'marketplace_link', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('inv-dup-c', 'plugin', ' dup ', 'Spaced dup', '', '{}', 'composition:plugin', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('inv-solo', 'plugin', 'solo', '', '', '{}', 'composition:plugin', 'mkt-a', 'marketplace_link', 'solo@mkt-a', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('inv-lonely', 'plugin', 'lonely', 'Ref beside a package', '', '{}', 'composition:plugin', 'mkt-c', 'marketplace_link', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('inv-mcp', 'mcp_server', 'github', 'GitHub MCP', '', '{}', 'manual', 'plug', 'marketplace_link', 'plug@mkt', '2026-01-01T00:00:00.000Z', '2026-01-07T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, origin_locator, frozen_at, created_at, updated_at) VALUES
  ('inv-pkg-work', 'work', '1.0.0', '', '', 'authored', 'Work stuff', '["profile","team"]', 1, '', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-shop', 'shop', '2.0.0', 'acme', 'tools', 'catalog', 'From the shop', '[]', 0, 'shop@acme', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-dup', 'dup', '0.1.0', '', '', 'authored', 'Package dup', '[]', 0, 'dup@pkg', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-snap', 'snapped', '0.2.0', '', '', 'upstream', '', '["imported"]', 0, '', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-goose', 'goosey', '0.3.0', '', '', 'authored', '', '[]', 0, '', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-legacy', 'legacy', '0.4.0', '', '', 'authored', '', '[]', 0, '', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-lonely', 'lonely', '1.0.0', '', '', 'authored', 'Package beside a ref', '[]', 0, '', NULL, '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z'),
  ('inv-pkg-frozen', 'frozen', '1.0.0', '', '', 'authored', 'Hidden', '[]', 0, '', '2026-01-09T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '2026-01-08T00:00:00.000Z');
INSERT INTO imported_snapshots (id, source_kind, source_label, plugin_name, plugin_version, resource_ids, metadata, created_at) VALUES
  ('inv-snap-old', 'cursor-plugin', 'old', 'snapped', '0.1.0', '[]', '{}', '2026-01-01T00:00:00.000Z'),
  ('inv-snap-new', 'claude-plugin', 'new', 'snapped', '0.2.0', '[]', '{"source_plugin_kind":""}', '2026-01-05T00:00:00.000Z'),
  ('inv-snap-goose', 'marketplace', 'goose', 'goosey', '0.3.0', '[]', '{"source_plugin_kind":"goose-plugin"}', '2026-01-05T00:00:00.000Z'),
  ('inv-snap-legacy', 'skill-package', 'legacy', 'legacy', '0.4.0', '[]', '{"source_plugin_kind":5}', '2026-01-05T00:00:00.000Z');
INSERT OR REPLACE INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES
  ('default', '["claude-code","cursor","claude-code",""]', '2026-01-01T00:00:00.000Z');
