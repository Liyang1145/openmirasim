//! Embedded schema migrations, applied in order and tracked with `PRAGMA user_version`.

/// Each entry is one migration; index + 1 is the resulting `user_version`.
/// Never edit a released migration: append a new one instead.
pub(super) const MIGRATIONS: &[&str] = &[
    // v1: Phase 0 core schema.
    r#"
    CREATE TABLE spaces (
        id          TEXT PRIMARY KEY,
        name        TEXT NOT NULL,
        created_at  INTEGER NOT NULL
    );

    CREATE TABLE members (
        id            TEXT PRIMARY KEY,
        space_id      TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        display_name  TEXT NOT NULL,
        role          TEXT NOT NULL,
        created_at    INTEGER NOT NULL
    );
    CREATE INDEX members_space ON members(space_id);

    CREATE TABLE sessions (
        id                 TEXT PRIMARY KEY,
        space_id           TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        config             TEXT NOT NULL,
        status             TEXT NOT NULL,
        head_seq           INTEGER NOT NULL DEFAULT 0,
        native_session_id  TEXT,
        created_at         INTEGER NOT NULL,
        updated_at         INTEGER NOT NULL
    );
    CREATE INDEX sessions_space ON sessions(space_id, created_at DESC);

    CREATE TABLE events (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        seq         INTEGER NOT NULL,
        ts          INTEGER NOT NULL,
        type        TEXT NOT NULL,
        payload     TEXT NOT NULL,
        PRIMARY KEY (session_id, seq)
    ) WITHOUT ROWID;

    CREATE TABLE approvals (
        id                  TEXT PRIMARY KEY,
        session_id          TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        harness_request_id  TEXT NOT NULL,
        tool_call_id        TEXT,
        title               TEXT NOT NULL,
        options             TEXT NOT NULL,
        status              TEXT NOT NULL,
        decision            TEXT,
        resolved_by         TEXT,
        created_at          INTEGER NOT NULL,
        resolved_at         INTEGER
    );
    CREATE INDEX approvals_session ON approvals(session_id, status);

    CREATE TABLE audit_logs (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        ts      INTEGER NOT NULL,
        actor   TEXT,
        action  TEXT NOT NULL,
        target  TEXT,
        detail  TEXT
    );
    "#,
    // v2 (W1-2): registered repositories and per-session worktrees / scratch dirs.
    r#"
    CREATE TABLE workspaces (
        id              TEXT PRIMARY KEY,
        space_id        TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name            TEXT NOT NULL,
        repo_path       TEXT NOT NULL,
        git_common_dir  TEXT NOT NULL,
        default_branch  TEXT NOT NULL,
        created_at      INTEGER NOT NULL,
        UNIQUE (space_id, name)
    );

    CREATE TABLE worktrees (
        session_id    TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        workspace_id  TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
        path          TEXT NOT NULL UNIQUE,
        branch        TEXT,
        base_commit   TEXT,
        git_dir       TEXT,
        home_path     TEXT,
        created_at    INTEGER NOT NULL,
        removed_at    INTEGER
    );
    CREATE INDEX worktrees_workspace ON worktrees(workspace_id);
    "#,
    // v3 (W1-3): approval policy metadata, remembered "always" rules and audit index.
    r#"
    ALTER TABLE approvals ADD COLUMN tool_kind TEXT;
    ALTER TABLE approvals ADD COLUMN locations TEXT;
    ALTER TABLE approvals ADD COLUMN auto_rule TEXT;

    CREATE TABLE approval_rules (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        rule_key    TEXT NOT NULL,
        allow       INTEGER NOT NULL,
        option_kind TEXT NOT NULL,
        created_by  TEXT,
        created_at  INTEGER NOT NULL,
        PRIMARY KEY (session_id, rule_key)
    ) WITHOUT ROWID;

    CREATE INDEX audit_logs_target ON audit_logs(target, ts);
    "#,
    // v4 (W2-1): member disabling and hashed device tokens.
    r#"
    ALTER TABLE members ADD COLUMN disabled_at INTEGER;

    CREATE TABLE device_tokens (
        id            TEXT PRIMARY KEY,
        member_id     TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        token_hash    TEXT NOT NULL UNIQUE,
        label         TEXT NOT NULL,
        created_at    INTEGER NOT NULL,
        expires_at    INTEGER,
        last_used_at  INTEGER,
        revoked_at    INTEGER
    );
    CREATE INDEX device_tokens_member ON device_tokens(member_id);

    CREATE INDEX audit_logs_actor ON audit_logs(actor, ts);
    "#,
    // v5 (W4-1): schedules and their runs.
    r#"
    CREATE TABLE schedules (
        id           TEXT PRIMARY KEY,
        space_id     TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name         TEXT NOT NULL,
        spec         TEXT NOT NULL,
        target       TEXT NOT NULL,
        created_by   TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        enabled      INTEGER NOT NULL,
        missed       TEXT NOT NULL,
        overlap      TEXT NOT NULL,
        next_run_at  INTEGER,
        last_run_at  INTEGER,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL,
        UNIQUE (space_id, name)
    );
    CREATE INDEX schedules_due ON schedules(next_run_at) WHERE enabled = 1;

    CREATE TABLE schedule_runs (
        id             TEXT PRIMARY KEY,
        schedule_id    TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
        scheduled_for  INTEGER NOT NULL,
        fired_at       INTEGER NOT NULL,
        outcome        TEXT NOT NULL,
        session_id     TEXT,
        manual         INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX schedule_runs_schedule ON schedule_runs(schedule_id, fired_at DESC);
    "#,
    // v6 (W4-1): goals and session-to-session dispatches.
    r#"
    CREATE TABLE goals (
        id            TEXT PRIMARY KEY,
        space_id      TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        session_id    TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        objective     TEXT NOT NULL,
        done_marker   TEXT NOT NULL,
        max_turns     INTEGER NOT NULL,
        turns_used    INTEGER NOT NULL DEFAULT 0,
        deadline_at   INTEGER,
        created_by    TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        status        TEXT NOT NULL,
        ended_reason  TEXT,
        created_at    INTEGER NOT NULL,
        updated_at    INTEGER NOT NULL
    );
    CREATE INDEX goals_session ON goals(session_id, created_at DESC);
    CREATE UNIQUE INDEX goals_one_active ON goals(session_id) WHERE status = 'active';

    CREATE TABLE dispatches (
        id               TEXT PRIMARY KEY,
        space_id         TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        from_session     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        to_session       TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        member_id        TEXT NOT NULL,
        depth            INTEGER NOT NULL,
        created_session  INTEGER NOT NULL,
        submit           TEXT NOT NULL,
        created_at       INTEGER NOT NULL
    );
    CREATE INDEX dispatches_from ON dispatches(from_session, created_at DESC);
    CREATE INDEX dispatches_to ON dispatches(to_session, created_at DESC);
    "#,
    // v7 (review P0-5): audit entries belong to a space. Existing rows are backfilled
    // from their target or actor (same rule as `audit::space_of`).
    r#"
    ALTER TABLE audit_logs ADD COLUMN space_id TEXT;
    UPDATE audit_logs SET space_id = COALESCE(
        (SELECT space_id FROM sessions WHERE id = audit_logs.target),
        (SELECT s.space_id FROM approvals a JOIN sessions s ON s.id = a.session_id
          WHERE a.id = audit_logs.target),
        (SELECT space_id FROM members WHERE id = audit_logs.target),
        (SELECT m.space_id FROM device_tokens t JOIN members m ON m.id = t.member_id
          WHERE t.id = audit_logs.target),
        (SELECT space_id FROM goals WHERE id = audit_logs.target),
        (SELECT space_id FROM schedules WHERE id = audit_logs.target),
        (SELECT space_id FROM dispatches WHERE id = audit_logs.target),
        (SELECT space_id FROM workspaces WHERE id = audit_logs.target),
        (SELECT space_id FROM members WHERE id = audit_logs.actor));
    CREATE INDEX audit_logs_space ON audit_logs(space_id, id DESC);
    CREATE INDEX audit_logs_space_target ON audit_logs(space_id, target, id DESC);
    "#,
    // v8: track the originating turn id on agent dispatches so per-turn fan-out limits
    // are immune to wall-clock steps and separate from manual dispatches.
    r#"
    ALTER TABLE dispatches ADD COLUMN from_turn_id TEXT;
    CREATE INDEX dispatches_from_turn ON dispatches(from_session, from_turn_id);
    "#,
    // v9 (Phase 5A): subscription pools. Account secrets (key + optional egress proxy)
    // are stored only as AEAD ciphertext bound to the account id; routing state is kept
    // so a restart does not hammer accounts that were rate-limited.
    r#"
    CREATE TABLE subscription_pools (
        id                   TEXT PRIMARY KEY,
        space_id             TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name                 TEXT NOT NULL,
        provider             TEXT NOT NULL,
        strategy             TEXT NOT NULL,
        drain_threshold_pct  INTEGER NOT NULL CHECK (drain_threshold_pct BETWEEN 1 AND 100),
        sticky_ttl_secs      INTEGER NOT NULL CHECK (sticky_ttl_secs >= 0),
        fallback_pool_id     TEXT REFERENCES subscription_pools(id) ON DELETE SET NULL,
        is_default           INTEGER NOT NULL DEFAULT 0,
        enabled              INTEGER NOT NULL DEFAULT 1,
        created_at           INTEGER NOT NULL,
        updated_at           INTEGER NOT NULL,
        UNIQUE (space_id, name),
        CHECK (fallback_pool_id IS NULL OR fallback_pool_id <> id)
    );
    CREATE UNIQUE INDEX subscription_pools_default
        ON subscription_pools(space_id, provider) WHERE is_default = 1;

    CREATE TABLE pool_accounts (
        id                      TEXT PRIMARY KEY,
        pool_id                 TEXT NOT NULL REFERENCES subscription_pools(id) ON DELETE CASCADE,
        label                   TEXT NOT NULL,
        priority                INTEGER NOT NULL CHECK (priority >= 0),
        kind                    TEXT NOT NULL,
        secret_ciphertext       TEXT NOT NULL,
        upstream_base_url       TEXT,
        has_egress_proxy        INTEGER NOT NULL DEFAULT 0,
        max_concurrency         INTEGER NOT NULL CHECK (max_concurrency BETWEEN 1 AND 256),
        soft_limit_requests_5h  INTEGER CHECK (soft_limit_requests_5h IS NULL OR soft_limit_requests_5h > 0),
        enabled                 INTEGER NOT NULL DEFAULT 1,
        created_at              INTEGER NOT NULL,
        updated_at              INTEGER NOT NULL,
        CHECK ((kind = 'external_relay') = (upstream_base_url IS NOT NULL))
    );
    CREATE INDEX pool_accounts_order ON pool_accounts(pool_id, priority, id);

    CREATE TABLE pool_account_states (
        account_id          TEXT PRIMARY KEY REFERENCES pool_accounts(id) ON DELETE CASCADE,
        state               TEXT NOT NULL,
        window_used_pct     REAL,
        window_started_at   INTEGER,
        requests_in_window  INTEGER NOT NULL DEFAULT 0,
        last_used_at        INTEGER,
        updated_at          INTEGER NOT NULL
    );
    "#,
    // v10: shared model credits, scoped to a space and funded in batches, plus the
    // period indexes the usage dashboard reads.
    r#"
    CREATE TABLE model_credit_batches (
        id          INTEGER PRIMARY KEY,
        space_id    TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        reference   TEXT NOT NULL,
        amount      INTEGER NOT NULL CHECK (amount > 0),
        remaining   INTEGER NOT NULL CHECK (remaining BETWEEN 0 AND amount),
        expires_at  INTEGER,
        created_at  INTEGER NOT NULL,
        UNIQUE (space_id, reference)
    ) STRICT;
    CREATE INDEX model_credit_active_batches ON model_credit_batches(space_id, expires_at)
        WHERE remaining > 0;

    CREATE TABLE model_credit_debt (
        space_id    TEXT PRIMARY KEY REFERENCES spaces(id) ON DELETE CASCADE,
        units       INTEGER NOT NULL CHECK (units >= 0)
    ) STRICT;

    CREATE TABLE model_credit_members (
        member_id   TEXT PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
        committed   INTEGER NOT NULL DEFAULT 0 CHECK (committed >= 0),
        cap         INTEGER CHECK (cap >= 0)
    ) STRICT;

    CREATE TABLE model_credit_calls (
        id          TEXT PRIMARY KEY,
        space_id    TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        member_id   TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        turn_id     TEXT NOT NULL,
        provider    TEXT NOT NULL,
        model       TEXT NOT NULL,
        reserved    INTEGER NOT NULL CHECK (reserved > 0),
        charged     INTEGER CHECK (charged >= 0),
        state       TEXT NOT NULL CHECK (state IN ('held', 'measured', 'rejected', 'unverified')),
        usage       TEXT,
        created_at  INTEGER NOT NULL,
        settled_at  INTEGER
    ) STRICT;
    CREATE INDEX model_credit_calls_space ON model_credit_calls(space_id, id DESC);
    CREATE INDEX model_credit_calls_member ON model_credit_calls(space_id, member_id, id DESC);

    CREATE TABLE model_credit_holds (
        call_id     TEXT NOT NULL REFERENCES model_credit_calls(id) ON DELETE CASCADE,
        batch_id    INTEGER NOT NULL REFERENCES model_credit_batches(id) ON DELETE CASCADE,
        units       INTEGER NOT NULL CHECK (units > 0),
        PRIMARY KEY (call_id, batch_id)
    ) STRICT;
    CREATE INDEX model_credit_calls_space_period
        ON model_credit_calls(space_id, created_at DESC, id DESC);
    CREATE INDEX model_credit_calls_member_period
        ON model_credit_calls(space_id, member_id, created_at DESC, id DESC);
    "#,
    // v11: team invitations and join requests. Codes are stored only as hashes.
    r#"
    CREATE TABLE team_invites (
        id                 TEXT PRIMARY KEY,
        space_id           TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        code_hash          TEXT NOT NULL UNIQUE,
        role               TEXT NOT NULL CHECK (role IN ('viewer', 'member', 'admin', 'owner')),
        requires_approval  INTEGER NOT NULL CHECK (requires_approval IN (0, 1)),
        max_uses           INTEGER NOT NULL CHECK (max_uses BETWEEN 1 AND 30),
        uses               INTEGER NOT NULL DEFAULT 0 CHECK (uses BETWEEN 0 AND max_uses),
        created_by         TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        -- Retain the issuing token id even if an expired/revoked device is later pruned.
        created_with       TEXT NOT NULL,
        created_at         INTEGER NOT NULL,
        expires_at         INTEGER NOT NULL,
        revoked_at         INTEGER
    ) STRICT;
    CREATE INDEX team_invites_space ON team_invites(space_id, created_at DESC);

    CREATE TABLE team_join_requests (
        id                 TEXT PRIMARY KEY,
        invite_id          TEXT NOT NULL REFERENCES team_invites(id) ON DELETE CASCADE,
        claim_hash         TEXT NOT NULL UNIQUE,
        display_name       TEXT NOT NULL,
        status             TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'claimed')),
        created_at         INTEGER NOT NULL,
        decided_by         TEXT REFERENCES members(id),
        decided_with       TEXT,
        CHECK ((decided_by IS NULL) = (decided_with IS NULL))
    ) STRICT;
    CREATE INDEX team_join_invite ON team_join_requests(invite_id, status);
    "#,
    // v12: per-session access policy. A session without a row keeps the space-wide
    // rules (any member whose role allows the action), as before v12.
    r#"
    -- A missing policy retains the behavior of sessions created through the legacy API.
    CREATE TABLE session_access (
        session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        owner_id TEXT NOT NULL REFERENCES members(id),
        private INTEGER NOT NULL CHECK (private IN (0, 1)),
        shared INTEGER NOT NULL CHECK (shared IN (0, 1)),
        requester_approvals_only INTEGER NOT NULL CHECK (requester_approvals_only IN (0, 1)),
        CHECK (shared = 0 OR (private = 0 AND requester_approvals_only = 0))
    ) STRICT;
    CREATE TABLE session_control_requests (
        session_id TEXT NOT NULL REFERENCES session_access(session_id) ON DELETE CASCADE,
        member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        granted INTEGER NOT NULL DEFAULT 0 CHECK (granted IN (0, 1)),
        PRIMARY KEY (session_id, member_id)
    ) STRICT, WITHOUT ROWID;
    "#,
    // v13: space conversations, assistants and team tasks.
    r#"
    CREATE TABLE team_assistants (
        id TEXT PRIMARY KEY,
        space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        description TEXT NOT NULL,
        instructions TEXT NOT NULL,
        harness_id TEXT NOT NULL,
        model TEXT,
        workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
        disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1))
    ) STRICT;

    CREATE UNIQUE INDEX team_active_assistant_names
        ON team_assistants(space_id, name COLLATE NOCASE) WHERE disabled = 0;

    CREATE TABLE team_settings (
        space_id TEXT PRIMARY KEY REFERENCES spaces(id) ON DELETE CASCADE,
        coordinator_id TEXT REFERENCES team_assistants(id) ON DELETE SET NULL
    ) STRICT;

    CREATE TABLE team_rooms (
        id TEXT PRIMARY KEY,
        space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        room_key TEXT NOT NULL,
        kind TEXT NOT NULL CHECK (kind IN ('channel', 'direct', 'mira', 'assistant')),
        title TEXT NOT NULL,
        owner_id TEXT REFERENCES members(id),
        peer_id TEXT REFERENCES members(id),
        assistant_id TEXT REFERENCES team_assistants(id),
        created_at INTEGER NOT NULL,
        UNIQUE (space_id, room_key),
        CHECK (
            (kind = 'channel' AND owner_id IS NULL AND peer_id IS NULL AND assistant_id IS NULL) OR
            (kind = 'direct' AND owner_id IS NOT NULL AND peer_id IS NOT NULL AND assistant_id IS NULL) OR
            (kind = 'mira' AND owner_id IS NOT NULL AND peer_id IS NULL AND assistant_id IS NULL) OR
            (kind = 'assistant' AND owner_id IS NOT NULL AND peer_id IS NULL AND assistant_id IS NOT NULL)
        )
    ) STRICT;

    CREATE TABLE team_messages (
        id TEXT PRIMARY KEY,
        room_id TEXT NOT NULL REFERENCES team_rooms(id) ON DELETE CASCADE,
        thread_id TEXT REFERENCES team_messages(id) ON DELETE CASCADE,
        speaker TEXT NOT NULL CHECK (speaker IN ('member', 'mira', 'assistant')),
        author_name TEXT NOT NULL,
        member_id TEXT REFERENCES members(id),
        assistant_id TEXT REFERENCES team_assistants(id),
        text TEXT NOT NULL,
        session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
        client_ref TEXT,
        request_json TEXT,
        created_at INTEGER NOT NULL
    ) STRICT;

    CREATE INDEX team_message_threads ON team_messages(room_id, thread_id, id);
    CREATE UNIQUE INDEX team_message_idempotency ON team_messages(room_id, member_id, client_ref)
        WHERE client_ref IS NOT NULL;

    CREATE TABLE team_bot_requests (
        message_id TEXT PRIMARY KEY REFERENCES team_messages(id) ON DELETE CASCADE,
        mode TEXT NOT NULL CHECK (mode IN ('chat', 'delegate')),
        assistant_id TEXT REFERENCES team_assistants(id),
        text TEXT NOT NULL,
        state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done'))
    ) STRICT;

    CREATE TABLE team_tasks (
        id TEXT PRIMARY KEY,
        room_id TEXT NOT NULL REFERENCES team_rooms(id) ON DELETE CASCADE,
        thread_id TEXT NOT NULL REFERENCES team_messages(id) ON DELETE CASCADE,
        origin_thread_id TEXT NOT NULL REFERENCES team_messages(id) ON DELETE CASCADE,
        requester_id TEXT NOT NULL REFERENCES members(id),
        assistant_id TEXT NOT NULL REFERENCES team_assistants(id),
        assistant_name TEXT NOT NULL,
        profile_json TEXT NOT NULL,
        title TEXT NOT NULL,
        session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
        status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'failed')),
        result TEXT,
        archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    ) STRICT;

    CREATE INDEX team_tasks_room ON team_tasks(room_id, id);
    CREATE INDEX team_tasks_threads ON team_tasks(room_id, requester_id, origin_thread_id);

    CREATE TABLE team_task_inputs (
        id TEXT PRIMARY KEY,
        task_id TEXT NOT NULL REFERENCES team_tasks(id) ON DELETE CASCADE,
        text TEXT NOT NULL,
        state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done')),
        UNIQUE (task_id, id)
    ) STRICT;

    CREATE INDEX team_task_input_queue ON team_task_inputs(task_id, state, id);
    CREATE UNIQUE INDEX team_task_input_running ON team_task_inputs(task_id) WHERE state = 'running';

    CREATE TABLE team_revisions (
        space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        audience TEXT NOT NULL,
        revision INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (space_id, audience)
    ) STRICT;
    -- The exact bot request a task came from, so later conversation in the same
    -- topic is never counted as that task's work.
    ALTER TABLE team_tasks ADD COLUMN request_message_id TEXT REFERENCES team_messages(id) ON DELETE SET NULL;
    CREATE INDEX team_task_request ON team_tasks(request_message_id);
    "#,
    // v14: external agent shares. Share secrets are stored only as hashes.
    r#"
    CREATE TABLE agent_shares (
        id TEXT PRIMARY KEY,
        space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name TEXT NOT NULL,
        assistant_id TEXT NOT NULL REFERENCES team_assistants(id) ON DELETE CASCADE,
        profile_hash TEXT NOT NULL,
        secret_hash TEXT NOT NULL UNIQUE,
        created_by TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        created_with TEXT NOT NULL,
        created_at INTEGER NOT NULL,
        expires_at INTEGER NOT NULL,
        max_sessions INTEGER NOT NULL CHECK (max_sessions BETWEEN 1 AND 16),
        sessions_used INTEGER NOT NULL DEFAULT 0 CHECK (sessions_used BETWEEN 0 AND max_sessions),
        revoked_at INTEGER
    ) STRICT;
    CREATE INDEX agent_shares_space ON agent_shares(space_id, created_at DESC);

    CREATE TABLE agent_share_sessions (
        session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        share_id TEXT NOT NULL REFERENCES agent_shares(id) ON DELETE CASCADE
    ) STRICT;
    CREATE INDEX agent_share_sessions_share ON agent_share_sessions(share_id);
    "#,
    // v15–v19: published artifacts, space issues, schedule execution indexes, the
    // attention inbox and session branches.
    include_str!("migrations/artifacts.sql"),
    include_str!("migrations/issues.sql"),
    include_str!("migrations/schedule_execution.sql"),
    include_str!("migrations/attention.sql"),
    include_str!("migrations/session_branches.sql"),
    // v20: where a rate-limited pool account goes once its rest is over.
    r#"
    ALTER TABLE subscription_pools ADD COLUMN rate_limit_placement TEXT NOT NULL
        DEFAULT 'keep_place' CHECK (rate_limit_placement IN ('keep_place', 'to_back'));
    "#,
    // v21: whether a conversation stays on the pool account that answered it.
    r#"
    ALTER TABLE subscription_pools ADD COLUMN session_affinity TEXT NOT NULL
        DEFAULT 'auto' CHECK (session_affinity IN ('auto', 'session', 'turn', 'off', 'strict'));
    "#,
    // v22–v24: multi-agent discussions, team kanban board, and quick file transfer.
    include_str!("migrations/discussions.sql"),
    include_str!("migrations/board.sql"),
    include_str!("migrations/files.sql"),
];
