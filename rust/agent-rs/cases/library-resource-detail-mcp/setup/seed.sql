-- MCP server resources for the detail route: entries read from files, the metadata or the body.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('01JDQ000000000000000000001', 'mcp_server', 'fromfile', 'From a file', 'stored', '{}', '~/cfg/alt.json', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000002', 'mcp_server', 'metaonly', '', 'stored', '{"command":"npx","args":["-y","pkg"],"env":{"K":"v"}}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('01JDQ000000000000000000003', 'mcp_server', 'remote', '', '', '{"url":"https://r.example/mcp","transport":"http","headers":{"A":"b"}}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000004', 'mcp_server', 'plain', '', 'stored body', '{"unrelated":true}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000005', 'mcp_server', 'absent', '', 'absent body', '{}', '~/cfg/alt.json', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000006', 'mcp_server', 'second', '', '', '{}', '  ~/cfg/wrappers.json  ', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000007', 'mcp_server', 'tomlish', '', 'toml body', '{}', '~/cfg/servers.toml', '', 'manual', '~/cfg/origin.json', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000008', 'mcp_server', 'dup', '', '', '{}', '~/cfg/dup.json', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ000000000000000000009', 'mcp_server', 'snap', '', 'snap body', '{}', '~/cfg/gone.json', '', 'local_snapshot', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ00000000000000000000A', 'mcp_server', 'hinted', '', 'hint body', '{"command":"meta"}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ00000000000000000000B', 'mcp_server', 'emptymeta', '', 'empty meta body', '{"command":""}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('01JDQ00000000000000000000C', 'mcp_server', 'arraymeta', '', 'array meta body', '[1]', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
