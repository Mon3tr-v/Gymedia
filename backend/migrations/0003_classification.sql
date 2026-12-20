-- Category (classification) directory name for each work, relative to its flow directory:
-- <flow>/<category>/<work folder>/... ; empty string means classification disabled / no category.
ALTER TABLE works ADD COLUMN IF NOT EXISTS category TEXT NOT NULL DEFAULT '';
