CREATE TABLE IF NOT EXISTS team_board_cards (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    column_key TEXT NOT NULL CHECK (column_key IN ('todo', 'in_progress', 'in_review', 'done')),
    position INTEGER NOT NULL DEFAULT 0,
    title TEXT NOT NULL,
    description TEXT NOT NULL DEFAULT '',
    priority TEXT NOT NULL DEFAULT 'p2' CHECK (priority IN ('p0', 'p1', 'p2', 'p3')),
    labels_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(labels_json)),
    assignee_member_id TEXT,
    assignee_assistant_id TEXT,
    session_id TEXT,
    discussion_id TEXT,
    linked_file_ids_json TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(linked_file_ids_json)),
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX IF NOT EXISTS team_board_cards_column_pos
    ON team_board_cards(space_id, column_key, position ASC);

CREATE INDEX IF NOT EXISTS team_board_cards_updated
    ON team_board_cards(space_id, updated_at DESC);
