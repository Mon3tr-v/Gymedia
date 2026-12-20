CREATE TABLE IF NOT EXISTS admins (
    id BIGSERIAL PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value JSONB NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS works (
    id BIGSERIAL PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'collection', 'tv')),
    tmdb_id BIGINT NOT NULL,
    title TEXT NOT NULL,
    original_title TEXT,
    year INT,
    poster_path TEXT,
    overview TEXT,
    folder_name TEXT NOT NULL,
    folder_id TEXT,
    status TEXT NOT NULL CHECK (status IN ('incomplete', 'staged', 'library')),
    needs_attention BOOLEAN NOT NULL DEFAULT FALSE,
    attention_note TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (kind, tmdb_id)
);

CREATE TABLE IF NOT EXISTS work_items (
    id BIGSERIAL PRIMARY KEY,
    work_id BIGINT NOT NULL REFERENCES works(id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('movie', 'episode')),
    tmdb_id BIGINT,
    season_number INT,
    episode_number INT,
    title TEXT NOT NULL,
    air_date DATE,
    released BOOLEAN NOT NULL DEFAULT TRUE,
    ignored BOOLEAN NOT NULL DEFAULT FALSE,
    present BOOLEAN NOT NULL DEFAULT FALSE,
    media_file_id BIGINT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX IF NOT EXISTS work_items_movie_uniq
    ON work_items (work_id, tmdb_id) WHERE kind = 'movie';

CREATE UNIQUE INDEX IF NOT EXISTS work_items_episode_uniq
    ON work_items (work_id, season_number, episode_number) WHERE kind = 'episode';

CREATE TABLE IF NOT EXISTS media_files (
    id BIGSERIAL PRIMARY KEY,
    cloud_file_id TEXT NOT NULL UNIQUE,
    parent_id TEXT NOT NULL,
    name TEXT NOT NULL,
    ext TEXT,
    size BIGINT NOT NULL DEFAULT 0,
    cloud_path TEXT,
    status TEXT NOT NULL DEFAULT 'pending',
    failure_code TEXT,
    failure_reason TEXT,
    parsed JSONB,
    probe JSONB,
    candidates JSONB,
    tmdb_type TEXT,
    tmdb_id BIGINT,
    forced BOOLEAN NOT NULL DEFAULT FALSE,
    work_id BIGINT REFERENCES works(id) ON DELETE SET NULL,
    work_item_id BIGINT REFERENCES work_items(id) ON DELETE SET NULL,
    season_number INT,
    episode_number INT,
    episode_end INT,
    renamed_name TEXT,
    target_dir TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS media_files_work_idx ON media_files (work_id);
CREATE INDEX IF NOT EXISTS media_files_status_idx ON media_files (status);

CREATE TABLE IF NOT EXISTS companion_files (
    id BIGSERIAL PRIMARY KEY,
    media_file_id BIGINT NOT NULL REFERENCES media_files(id) ON DELETE CASCADE,
    cloud_file_id TEXT NOT NULL,
    parent_id TEXT NOT NULL,
    original_name TEXT NOT NULL,
    role TEXT NOT NULL,
    lang_tags TEXT,
    target_name TEXT NOT NULL,
    moved BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS tasks (
    id BIGSERIAL PRIMARY KEY,
    kind TEXT NOT NULL,
    status TEXT NOT NULL,
    total INT NOT NULL DEFAULT 0,
    processed INT NOT NULL DEFAULT 0,
    succeeded INT NOT NULL DEFAULT 0,
    failed INT NOT NULL DEFAULT 0,
    message TEXT,
    started_at TIMESTAMPTZ NOT NULL DEFAULT now(),
    finished_at TIMESTAMPTZ
);

CREATE TABLE IF NOT EXISTS activity_logs (
    id BIGSERIAL PRIMARY KEY,
    level TEXT NOT NULL DEFAULT 'info',
    category TEXT NOT NULL,
    message TEXT NOT NULL,
    meta JSONB,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS alerts (
    id BIGSERIAL PRIMARY KEY,
    kind TEXT NOT NULL,
    work_id BIGINT REFERENCES works(id) ON DELETE CASCADE,
    title TEXT NOT NULL,
    message TEXT NOT NULL,
    read BOOLEAN NOT NULL DEFAULT FALSE,
    created_at TIMESTAMPTZ NOT NULL DEFAULT now()
);
