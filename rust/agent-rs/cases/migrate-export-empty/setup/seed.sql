DELETE FROM plugins;
DELETE FROM environments;
INSERT INTO harness_preferences (scope, registered_harnesses, updated_at) VALUES ('default', '["claude-code","cursor"]', '2026-01-01T00:00:00.000Z');
