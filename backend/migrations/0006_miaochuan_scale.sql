-- 百万级条目秒传的队列查询索引：只索引待处理/问题项，避免处理后期扫描全量索引
CREATE INDEX IF NOT EXISTS idx_miaochuan_items_pending_seq
  ON miaochuan_items (job_id, seq) WHERE status = 'pending';

CREATE INDEX IF NOT EXISTS idx_miaochuan_items_problem_seq
  ON miaochuan_items (job_id, seq) WHERE status NOT IN ('pending', 'ok');
