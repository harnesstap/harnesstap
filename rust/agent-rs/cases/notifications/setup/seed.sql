-- Notifications added after the boot. Ids are not ULIDs and some times are not ISO, so the
-- recording compares them as they are.
INSERT INTO notifications (id, kind, title, body, plugin_name, payload, created_at, read_at) VALUES
  ('n-old', 'update_available', 'Old', 'Body', 'alpha', '{"version":"1.0.0"}', 'a-1', NULL),
  ('n-tie-1', 'update_available', 'Tie first', '', 'beta', '{"version":"2.0.0","n":1.0,"big":1e21,"small":1e-7,"zero":-0,"f":0.10,"deep":{"a":[null,true,{}]}}', 'a-3', NULL),
  ('n-tie-2', 'update_available', 'Tie second', '', 'gamma', '{"b":1,"10":"ten","2":"two","a":2,"b":3}', 'a-3', NULL),
  ('n-tie-0', 'auto_installed', 'Tie third', '', 'gamma', '{"__proto__":{"x":1},"constructor":null,"":0}', 'a-3', NULL),
  ('n-read', 'parent_published', 'Read', 'Done', 'delta', '{"version":"3.0.0"}', 'a-4', 'earlier'),
  ('n-array', 'check_failed', 'Array payload', '', '', '[1,2]', 'b-1', NULL),
  ('n-null', 'check_failed', 'Null payload', '', '', 'null', 'b-2', NULL),
  ('n-string', 'check_failed', 'String payload', '', '', '"text"', 'b-3', NULL),
  ('n-json5', 'check_failed', 'Payload only SQLite reads', '', '', '{version:''x'',}', 'b-4', NULL),
  ('n-unicode', 'check_failed', 'Quotes " \ and é 🎉', 'line' || char(10) || 'tab' || char(9) || 'bell' || char(7) || 'sep' || char(8232), 'café', '{"t":"é🎉\u0007\/ 🎉"}', 'b-5', NULL),
  ('a/b', 42, 7, 1.5, 'number', '{"version":5}', '2026-01-02T00:00:00.000Z', NULL),
  ('café', 'custom', '', '', '', '{}', '2026-01-03T00:00:00.000Z', NULL),
  ('read-all', 'custom', 'Named like the route', '', '', '{}', '2026-01-04T00:00:00.000Z', NULL);
