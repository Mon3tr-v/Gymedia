-- 原生光鸭 JSON 导入：gcid 与云端复制源 ID（历史条目默认为空字符串，仍走原 MD5 秒传）
ALTER TABLE miaochuan_items ADD COLUMN IF NOT EXISTS gcid TEXT NOT NULL DEFAULT '';
ALTER TABLE miaochuan_items ADD COLUMN IF NOT EXISTS source_file_id TEXT NOT NULL DEFAULT '';
ALTER TABLE miaochuan_items ADD COLUMN IF NOT EXISTS source_parent_id TEXT NOT NULL DEFAULT '';
