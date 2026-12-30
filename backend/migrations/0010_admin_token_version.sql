-- Token version for administrator JWTs: bumping it (password change / logout) revokes all old tokens.
ALTER TABLE admins ADD COLUMN IF NOT EXISTS token_version INTEGER NOT NULL DEFAULT 0;
