CREATE TABLE IF NOT EXISTS agent_discussions (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    room_id TEXT NOT NULL REFERENCES team_rooms(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES team_messages(id) ON DELETE CASCADE,
    topic TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('round_robin', 'debate', 'review')),
    participant_ids_json TEXT NOT NULL CHECK (json_valid(participant_ids_json)),
    max_rounds INTEGER NOT NULL CHECK (max_rounds BETWEEN 1 AND 12),
    current_round INTEGER NOT NULL DEFAULT 0 CHECK (current_round >= 0),
    status TEXT NOT NULL CHECK (status IN ('running', 'paused', 'completed', 'stopped', 'failed')),
    summary TEXT,
    error TEXT,
    board_card_id TEXT,
    created_by TEXT NOT NULL REFERENCES members(id),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE IF NOT EXISTS agent_discussion_turns (
    id TEXT PRIMARY KEY,
    discussion_id TEXT NOT NULL REFERENCES agent_discussions(id) ON DELETE CASCADE,
    round INTEGER NOT NULL CHECK (round >= 0),
    seq INTEGER NOT NULL CHECK (seq > 0),
    speaker_kind TEXT NOT NULL CHECK (speaker_kind IN ('assistant', 'member', 'summary')),
    speaker_id TEXT,
    speaker_name TEXT NOT NULL,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    message_id TEXT REFERENCES team_messages(id) ON DELETE SET NULL,
    content TEXT NOT NULL,
    agreed INTEGER NOT NULL DEFAULT 0 CHECK (agreed IN (0, 1)),
    created_at INTEGER NOT NULL,
    UNIQUE (discussion_id, seq)
) STRICT;

CREATE INDEX IF NOT EXISTS agent_discussions_space
    ON agent_discussions(space_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS agent_discussions_room
    ON agent_discussions(space_id, room_id, updated_at DESC);

CREATE INDEX IF NOT EXISTS agent_discussion_turns_seq
    ON agent_discussion_turns(discussion_id, seq ASC);
