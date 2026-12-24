-- Environments with every kind of value, added after the boot.
INSERT INTO environments (id, name, description, created_at, updated_at) VALUES
  ('01JENVPRD00000000000000000', 'prod', 'Production', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVDEV00000000000000000', 'dev', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVSYNC0000000000000000', 'insync', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVEMPTY000000000000000', 'empty', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVONE00000000000000000', 'twin one', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVNAMED000000000000000', 'café', 'Déjà vu', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JENVREF00000000000000000', 'referenced', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES00000000000000000000', 'env_var', 'LOG_LEVEL', 'prod', '{"key": "LOG_LEVEL", "value": "warn"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES00000000000000000000', 0);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES01000000000000000000', 'env_var', 'API_BASE', 'prod', '{"key": "API_BASE", "value": "http://localhost:1/v1"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES01000000000000000000', 1);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES02000000000000000000', 'env_var', '10', 'prod', '{"key": "10", "value": "ten"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES02000000000000000000', 2);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES03000000000000000000', 'env_var', 'constructor', 'prod', '{"key": "constructor", "value": "inherited"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES03000000000000000000', 3);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES04000000000000000000', 'model_config', 'default', 'prod', '{"model": "m-large", "provider": "acme"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES04000000000000000000', 4);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES05000000000000000000', 'model_config', 'Fast', 'prod', '{"model": "m-small"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES05000000000000000000', 5);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES06000000000000000000', 'permission', 'allow-Bash(ls:*)', 'prod', '{"action": "allow", "pattern": "Bash(ls:*)"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES06000000000000000000', 6);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES07000000000000000000', 'permission', 'no-rm', 'prod', '{"action": "deny", "pattern": "Bash(rm:*)"}', 'environment:prod', 'manual', 'environment:01JENVPRD00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVPRD00000000000000000', '01JRES07000000000000000000', 7);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES08000000000000000000', 'env_var', 'HT_SET_VAR', 'insync', '{"key": "HT_SET_VAR", "value": "set"}', 'environment:insync', 'manual', 'environment:01JENVSYNC0000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVSYNC0000000000000000', '01JRES08000000000000000000', 8);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES09000000000000000000', 'env_var', 'HT_SET_VAR', 'dev', '{"key": "HT_SET_VAR", "value": "other"}', 'environment:dev', 'manual', 'environment:01JENVDEV00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVDEV00000000000000000', '01JRES09000000000000000000', 9);
INSERT INTO resources (id, type, name, namespace, metadata, source, origin_kind, origin_ref, created_at, updated_at) VALUES ('01JRES10000000000000000000', 'env_var', 'ONLY', 'referenced', '{"key": "ONLY", "value": "x"}', 'environment:referenced', 'manual', 'environment:01JENVREF00000000000000000', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO environment_resources (environment_id, resource_id, "order") VALUES ('01JENVREF00000000000000000', '01JRES10000000000000000000', 10);
INSERT INTO environment_secret_refs (environment_id, key, provider, ref) VALUES
  ('01JENVPRD00000000000000000', 'FROM_ENV', 'env', 'HT_SET_VAR'),
  ('01JENVPRD00000000000000000', 'FROM_NOWHERE', 'env', 'HT_UNSET_VAR'),
  ('01JENVPRD00000000000000000', 'FROM_FILE', 'file', '/nonexistent/ht-fake-value'),
  ('01JENVPRD00000000000000000', 'toString', 'env', 'HT_SET_VAR');
INSERT INTO plugins (id, name, version, tags, created_at, updated_at, default_environment_id) VALUES
  ('p-one', 'one', '1.0.0', '["profile"]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '01JENVREF00000000000000000'),
  ('p-two', 'two', '1.0.0', '[]', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z', '01JENVREF00000000000000000');
