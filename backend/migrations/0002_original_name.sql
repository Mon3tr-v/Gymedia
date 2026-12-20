-- Preserve the original filename of every discovered media file (the cloud file gets renamed after
-- a successful match, so `name` / `renamed_name` alone cannot show what it was called in inbox).
ALTER TABLE media_files ADD COLUMN IF NOT EXISTS original_name TEXT;

UPDATE media_files
SET original_name = COALESCE(
    NULLIF(original_name, ''),
    NULLIF(regexp_replace(COALESCE(cloud_path, ''), '^.*/', ''), ''),
    name
)
WHERE original_name IS NULL OR original_name = '';
