CREATE TABLE IF NOT EXISTS team_files (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    room_id TEXT,
    session_id TEXT,
    filename TEXT NOT NULL,
    content_type TEXT NOT NULL,
    size_bytes INTEGER NOT NULL CHECK (size_bytes >= 0),
    sha256 TEXT NOT NULL,
    storage_rel_path TEXT NOT NULL,
    note TEXT NOT NULL DEFAULT '',
    uploaded_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER,
    download_count INTEGER NOT NULL DEFAULT 0 CHECK (download_count >= 0)
) STRICT;

CREATE INDEX IF NOT EXISTS team_files_space_created
    ON team_files(space_id, created_at DESC);

CREATE INDEX IF NOT EXISTS team_files_space_room_created
    ON team_files(space_id, room_id, created_at DESC);
