-- At most one running scan task: prevents concurrent POST /api/scan/start requests from
-- racing past the application-level check-then-insert and spawning two scans.
-- Keep only the newest running scan if historical duplicates exist before creating the index.
UPDATE tasks
SET status = 'failed',
    message = '重复运行扫描任务已清理',
    finished_at = now()
WHERE kind = 'scan'
  AND status = 'running'
  AND id <> (
      SELECT max(id) FROM tasks WHERE kind = 'scan' AND status = 'running'
  );

CREATE UNIQUE INDEX IF NOT EXISTS tasks_one_running_scan_uniq
    ON tasks ((kind))
    WHERE kind = 'scan' AND status = 'running';
