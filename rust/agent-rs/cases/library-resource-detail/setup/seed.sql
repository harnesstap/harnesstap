-- Resources for GET /v1/library/resources/:selector: packages, live refs, snapshots, attachers.
INSERT INTO resources (id, type, name, description, content, metadata, source, namespace, origin_kind, origin_ref, created_at, updated_at) VALUES
  ('seed-pkg', 'skill', 'pkg', '', '', '{}', 'skills/pkg', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-notes', 'rule', 'notes', 'Émile "d"', 'stored text', '{}', '~/notes/r.md', 'team', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z'),
  ('seed-live', 'rule', 'live', '', 'stale', '{"content_status":"live"}', '~/live/l.md', '', 'local_snapshot', '/tmp/ht-nowhere', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('seed-bin', 'rule', 'bin', '', '', '{"content_status":"live"}', '~/live/bin.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-03T00:00:00.000Z'),
  ('seed-live-missing', 'agent', 'gone', '', 'old', '{"content_status":"live"}', '~/live/missing.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-04T00:00:00.000Z'),
  ('seed-snap-manual', 'command', 'snap', '', 'kept', '{}', 'manual', '', 'local_snapshot', '/tmp/ht-nowhere', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-snap-comp', 'command', 'comp', '', 'kept', '{}', 'composition:x', '', 'local_snapshot', 'x', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-long', 'instruction', 'long', '', 'row 1
row 2
row 3
row 4
row 5
row 6
row 7
row 8
row 9
row 10
row 11
row 12
row 13
row 14
row 15
row 16
row 17
row 18
row 19
row 20
row 21
row 22
row 23
row 24
row 25
row 26
row 27
row 28
row 29
row 30
row 31
row 32
row 33
row 34
row 35
row 36
row 37
row 38
row 39
row 40
row 41
row 42
row 43
row 44
row 45
row 46
row 47
row 48
row 49
row 50
row 51
row 52
row 53
row 54
row 55
row 56
row 57
row 58
row 59
row 60
row 61
row 62
row 63
row 64
row 65
row 66
row 67
row 68
row 69
row 70
row 71
row 72
row 73
row 74
row 75
row 76
row 77
row 78
row 79
row 80
row 81
row 82
row 83
row 84
row 85', '{}', 'manual', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-06T00:00:00.000Z'),
  ('seed-snap-file', 'command', 'snapfile', '', 'kept', '{}', '~/snap/none.md', '', 'local_snapshot', '/tmp/ht-nowhere', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-manual-file', 'command', 'manualfile', '', 'kept', '{}', '~/none.md', '', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-05T00:00:00.000Z'),
  ('seed-twin-1', 'skill', 'twin', '', '', '{}', 'manual', 'alpha', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-twin-2', 'skill', 'twin', '', '', '{}', 'manual', 'beta', 'manual', '', '2026-01-01T00:00:00.000Z', '2026-01-02T00:00:00.000Z');
INSERT INTO plugins (id, name, version, org_slug, catalog_slug, origin, description, tags, dirty, created_at, updated_at) VALUES
  ('seed-tooling', 'tooling', '1.0.0', '', '', 'authored', '', '[]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z'),
  ('seed-alpha', 'alpha team', '1.0.0', '', '', 'authored', '', '["profile"]', 0, '2026-01-01T00:00:00.000Z', '2026-01-01T00:00:00.000Z');
INSERT INTO plugin_resources (plugin_id, resource_id, "order") VALUES
  ('seed-tooling', 'seed-notes', 0), ('seed-alpha', 'seed-notes', 0), ('seed-alpha', 'seed-live', 0);
INSERT INTO plugin_resources (plugin_id, resource_id, "order")
  SELECT id, 'seed-notes', 1 FROM plugins WHERE name = 'global default';
