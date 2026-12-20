-- JSON 秒传（光鸭秒传 JSON 导入 / 反向提取）
CREATE TABLE IF NOT EXISTS miaochuan_jobs (
  id BIGSERIAL PRIMARY KEY,
  kind TEXT NOT NULL,                    -- import | export
  status TEXT NOT NULL DEFAULT 'pending',-- pending | running | paused | completed | canceled | failed
  sample BOOLEAN NOT NULL DEFAULT FALSE,
  source_name TEXT NOT NULL DEFAULT '',
  target_dir_id TEXT NOT NULL DEFAULT '',
  target_dir_path TEXT NOT NULL DEFAULT '',
  total_files BIGINT NOT NULL DEFAULT 0,
  total_bytes BIGINT NOT NULL DEFAULT 0,
  processed BIGINT NOT NULL DEFAULT 0,
  success_count BIGINT NOT NULL DEFAULT 0,
  miss_count BIGINT NOT NULL DEFAULT 0,
  skip_count BIGINT NOT NULL DEFAULT 0,
  fail_count BIGINT NOT NULL DEFAULT 0,
  message TEXT NOT NULL DEFAULT '',
  options JSONB NOT NULL DEFAULT '{}'::jsonb,
  result JSONB,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  finished_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS miaochuan_items (
  id BIGSERIAL PRIMARY KEY,
  job_id BIGINT NOT NULL REFERENCES miaochuan_jobs(id) ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  rel_path TEXT NOT NULL,
  dir_path TEXT NOT NULL DEFAULT '',
  file_name TEXT NOT NULL,
  size BIGINT NOT NULL DEFAULT 0,
  md5 TEXT NOT NULL DEFAULT '',
  etag_raw TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL DEFAULT 'pending', -- pending | ok | miss | forbidden | skipped | dir_failed | failed
  error TEXT NOT NULL DEFAULT '',
  cloud_file_id TEXT NOT NULL DEFAULT '',
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_miaochuan_items_job_seq ON miaochuan_items (job_id, seq);
CREATE INDEX IF NOT EXISTS idx_miaochuan_items_job_status ON miaochuan_items (job_id, status);

-- 任务内已创建目录的缓存（支持断点续跑避免重复创建目录）
CREATE TABLE IF NOT EXISTS miaochuan_dirs (
  job_id BIGINT NOT NULL REFERENCES miaochuan_jobs(id) ON DELETE CASCADE,
  rel_dir TEXT NOT NULL,
  dir_id TEXT NOT NULL,
  PRIMARY KEY (job_id, rel_dir)
);
