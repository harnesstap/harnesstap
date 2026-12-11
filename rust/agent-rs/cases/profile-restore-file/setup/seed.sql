-- Plugins and one registered project (no snapshot) for POST /v1/profiles/:name/restore-file.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', 'Work', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000003', 'notprof', '1.0.0', '', '', 'authored', '', '["team"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000007', 'empty', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at)
VALUES ('seed-bare', '', 'path:/tmp/ht-agent-projects/profile-restore-file/bare', 'bare', '/tmp/ht-agent-projects/profile-restore-file/bare', '', '2026-01-01T00:00:00.000Z');
-- Profiles whose stack has material resources, for a project where a harness is detected:
-- `rich` on its own, `stack` stacking `kid` (a default environment replaces its rule) through a
-- ref scoped to Cursor, `broken` stacking a plugin that is not in the library.
INSERT INTO environments (id, name, created_at, updated_at) VALUES
  ('env-kid', 'kid-env', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, default_environment_id) VALUES
  ('01JDT000000000000000000011', 'rich', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000012', 'stack', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL),
  ('01JDT000000000000000000013', 'kid', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', 'env-kid'),
  ('01JDT000000000000000000014', 'broken', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL);
INSERT INTO resources (id, type, name, namespace, metadata, content, origin_ref, created_at, updated_at) VALUES
  ('seed-rich-agent', 'agent', 'helper', '', '{}', '---
name: helper
description: Helps
---
Expected help.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-rich-rule', 'rule', 'style', '', '{"globs":[],"always_apply":true}', 'Use tabs.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-rich-skill', 'skill', 'review', '', '{}', '---
name: review
description: Review code
---
Review it.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-rich-command', 'command', 'deploy', '', '{}', 'Deploy it.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-rich-instruction', 'instruction', 'agents', '', '{}', '# Shared
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-kid-rule', 'rule', 'kidrule', '', '{"globs":["*.ts"],"always_apply":false}', 'Kid rule.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-env-rule', 'rule', 'kidrule', 'env', '{"globs":[],"always_apply":true}', 'Environment rule.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-kid-agent', 'agent', 'kidagent', '', '{}', '---
name: kidagent
description: Kid
---
Kid agent.
', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-kid', 'plugin', 'kid', '', '{"source_kind":"local","version_constraint":"latest"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-ref-ghost', 'plugin', 'ghost', '', '{"source_kind":"local"}', '', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('01JDT000000000000000000011', 'seed-rich-agent', 0),
  ('01JDT000000000000000000011', 'seed-rich-rule', 1),
  ('01JDT000000000000000000011', 'seed-rich-skill', 2),
  ('01JDT000000000000000000011', 'seed-rich-command', 3),
  ('01JDT000000000000000000011', 'seed-rich-instruction', 4),
  ('01JDT000000000000000000012', 'seed-rich-rule', 0),
  ('01JDT000000000000000000013', 'seed-kid-rule', 0),
  ('01JDT000000000000000000013', 'seed-kid-agent', 1),
  ('01JDT000000000000000000014', 'seed-rich-agent', 0),
  ('01JDT000000000000000000014', 'seed-ref-ghost', 1);
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('01JDT000000000000000000012', 'seed-ref-kid', 1, '["cursor"]');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('env-kid', 'seed-env-rule', 0);
