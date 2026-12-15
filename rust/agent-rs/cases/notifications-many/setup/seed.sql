-- More rows than the largest page (500), the newest one read.
INSERT INTO notifications (id, kind, title, created_at, read_at)
  WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 503)
  SELECT 'n' || i, 'k', '', printf('%04d', i), CASE WHEN i = 503 THEN 'r' END FROM n;
