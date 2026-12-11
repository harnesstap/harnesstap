-- Profiles for POST /v1/profiles/:name/discard-resource and discard-all-resources (profile-discard-write).
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at, default_environment_id) VALUES
  ('01JDT000000000000000000001', 'work', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', NULL);
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDT000000000000000000031', 'agent', 'p', '', 'P.', '{}', '/tmp/ht-agent-projects/profile-discard-write/proj/.claude/agents/p.md', 'project', 'local_snapshot', '/tmp/ht-agent-projects/profile-discard-write/proj', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDT000000000000000000032', 'skill', 'ps', '', 'PS.', '{}', '/tmp/ht-agent-projects/profile-discard-write/proj/.claude/skills/ps/SKILL.md', 'project', 'local_snapshot', '/tmp/ht-agent-projects/profile-discard-write/proj', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
