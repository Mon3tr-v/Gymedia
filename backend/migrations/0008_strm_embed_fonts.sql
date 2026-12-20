-- 标记 STRM 同步后本地伴随文件是否已处理（0 = 原始下载，1 = 已按当前设置处理，例如 ASS 内嵌字体）
ALTER TABLE strm_files ADD COLUMN IF NOT EXISTS processed INTEGER NOT NULL DEFAULT 0;
