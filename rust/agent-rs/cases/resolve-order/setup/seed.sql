-- Projects with and without an apply snapshot, and plugins that offer the same resources.
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, upstream_kind, upstream_ref, upstream_version_at_link, frozen_at) VALUES
  ('o-root', 'root', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('o-a', 'liba', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('o-b', 'libb', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('o-broken', 'broken', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL),
  ('o-solo', 'solo', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '', '', '', NULL);
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('od-a', 'plugin', 'liba', '', '', '{"source_kind":"local"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('od-b', 'plugin', 'libb', '', '', '{"source_kind":"local"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('od-x', 'plugin', 'missing', '', '', '{"source_kind":"local"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-r1', 'rule', 'same', '', 'From root', '{}', 'manual', 'r', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-r2', 'rule', 'same', '', 'From a', '{}', 'manual', 'a', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-r3', 'rule', 'same', '', 'From b', '{}', 'manual', 'b', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-e0', 'env_var', 'zero', '', '0', '{"key":"API"}', 'manual', 'r', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-e1', 'env_var', 'one', '', '1', '{"key":"API"}', 'manual', 'a', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-e2', 'env_var', 'two', '', '2', '{"key":"API"}', 'manual', 'b', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-s1', 'skill', 'sk', '', 'A', '{}', 'manual', 'a', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-s2', 'skill', 'sk', '', 'B', '{}', 'manual', 'b', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('o-c', 'command', 'only', '', 'C', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order", harness_scope) VALUES
  ('o-root', 'od-a', 0, 'all'),
  ('o-root', 'od-b', 1, 'all'),
  ('o-root', 'o-r1', 2, 'all'),
  ('o-root', 'o-e0', 3, 'all'),
  ('o-a', 'o-r2', 0, 'all'),
  ('o-a', 'o-e1', 1, 'all'),
  ('o-a', 'o-s1', 2, 'all'),
  ('o-b', 'o-r3', 0, 'all'),
  ('o-b', 'o-e2', 1, 'all'),
  ('o-b', 'o-s2', 2, 'all'),
  ('o-broken', 'od-x', 0, 'all'),
  ('o-solo', 'o-c', 0, 'all');
INSERT INTO projects (id, git_origin, local_id, name, local_path, tracked_at, created_at) VALUES
  ('op-1', '', 'l1', 'Applied', '/tmp/ht-agent-projects/resolve-order/1', '', '2026-01-01T00:00:00.000Z'),
  ('op-2', '', 'l2', 'Again', '/tmp/ht-agent-projects/resolve-order/2', '', '2026-01-02T00:00:00.000Z'),
  ('op-3', '', 'l3', 'Never', '/tmp/ht-agent-projects/resolve-order/3', '', '2026-01-03T00:00:00.000Z'),
  ('op-4', '', 'l4', 'Empty', '/tmp/ht-agent-projects/resolve-order/4', '', '2026-01-04T00:00:00.000Z'),
  ('op-5', '', 'l5', 'Broken', '/tmp/ht-agent-projects/resolve-order/5', '', '2026-01-05T00:00:00.000Z'),
  ('op-6', '', 'l6', 'Solo', '/tmp/ht-agent-projects/resolve-order/6', '', '2026-01-06T00:00:00.000Z'),
  ('op-7', '', 'l7', 'Null root', '/tmp/ht-agent-projects/resolve-order/7', '', '2026-01-07T00:00:00.000Z'),
  ('op-8', '', 'l8', 'Never too', '/tmp/ht-agent-projects/resolve-order/8', '', '2026-01-08T00:00:00.000Z');
INSERT INTO snapshots (id, project_id, label, state, created_at) VALUES
  ('os-0', 'op-1', '', '{"plugins": [{"name": "solo"}], "resources": []}', '2026-01-01T00:00:00.000Z'),
  ('os-1', 'op-1', '', '{"plugins": [{"name": "liba"}, {"name": "root"}], "resources": [{"id": "o-r3", "type": "rule", "name": "same"}, {"id": "o-s2", "type": "skill", "name": "sk"}, {"id": "o-e2", "type": "env_var", "name": "two", "metadata": {"key": "API"}}, {"id": "gone", "type": "rule", "name": "x"}, {"id": null}]}', '2026-01-02T00:00:00.000Z'),
  ('os-2', 'op-2', '', '{"plugins": [{"name": "root"}], "resources": [{"id": "o-r2", "type": "rule", "name": "same"}, {"id": "o-s2", "type": "skill", "name": "sk"}]}', '2026-01-02T00:00:00.000Z'),
  ('os-4', 'op-4', '', '{"plugins": []}', '2026-01-02T00:00:00.000Z'),
  ('os-5', 'op-5', '', '{"plugins": [{"name": "broken"}]}', '2026-01-02T00:00:00.000Z'),
  ('os-6', 'op-6', '', '{"plugins": [{"name": "solo"}], "resources": [{"id": "o-c", "type": "command", "name": "only"}]}', '2026-01-02T00:00:00.000Z'),
  ('os-7', 'op-7', '', '{"plugins": [null]}', '2026-01-02T00:00:00.000Z');
