-- STRM mirror index: which local .strm / companion files were generated from cloud files.
CREATE TABLE IF NOT EXISTS strm_files (
  id BIGSERIAL PRIMARY KEY,
  source_id TEXT NOT NULL,
  rel_path TEXT NOT NULL,
  local_path TEXT NOT NULL UNIQUE,
  cloud_file_id TEXT NOT NULL,
  cloud_name TEXT NOT NULL,
  kind TEXT NOT NULL,               -- video | subtitle | font | audio | extra
  size BIGINT NOT NULL DEFAULT 0,
  utime BIGINT NOT NULL DEFAULT 0,
  content TEXT,
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  UNIQUE (source_id, rel_path)
);

CREATE INDEX IF NOT EXISTS idx_strm_files_source ON strm_files (source_id, rel_path);
