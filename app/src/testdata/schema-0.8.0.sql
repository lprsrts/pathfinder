-- The tables and triggers of a store written by Pathfinder 0.8.0, as that
-- version made them, so migration tests start from what users have on disk.
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    cwd TEXT NOT NULL,
    goal TEXT,
    state_json TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE outcomes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    title TEXT NOT NULL,
    outcome TEXT NOT NULL,
    notes TEXT,
    recorded_at TEXT NOT NULL DEFAULT (datetime('now')),
    status TEXT
);
CREATE INDEX idx_outcomes_session ON outcomes(session_id);
CREATE TABLE critic_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    tier TEXT NOT NULL,
    accepted INTEGER NOT NULL,
    escalated INTEGER NOT NULL,
    violations_json TEXT NOT NULL,
    recorded_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_critic_session ON critic_events(session_id);
CREATE TABLE events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    session_id TEXT NOT NULL,
    concept TEXT NOT NULL,
    kind TEXT NOT NULL,
    ref TEXT,
    detail_json TEXT NOT NULL DEFAULT 'null',
    at INTEGER NOT NULL
);
CREATE INDEX idx_events_concept ON events(workspace, concept, id);
CREATE INDEX idx_events_concept_global ON events(concept, id);
CREATE TRIGGER events_append_only_update BEFORE UPDATE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TRIGGER events_append_only_delete BEFORE DELETE ON events
    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
CREATE TABLE secrets (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    payload_json TEXT NOT NULL,
    probe TEXT NOT NULL,
    opened_at_turn INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    created_at TEXT NOT NULL DEFAULT (datetime('now'))
);
CREATE INDEX idx_secrets_session ON secrets(session_id, status);
CREATE TABLE ledger (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    workspace TEXT NOT NULL,
    id TEXT NOT NULL UNIQUE,
    entry_json TEXT NOT NULL,
    hash TEXT NOT NULL
);
CREATE INDEX idx_ledger_workspace ON ledger(workspace, seq);
CREATE TRIGGER ledger_append_only_update BEFORE UPDATE ON ledger
    BEGIN SELECT RAISE(ABORT, 'the ledger is append-only'); END;
CREATE TRIGGER ledger_append_only_delete BEFORE DELETE ON ledger
    BEGIN SELECT RAISE(ABORT, 'the ledger is append-only'); END;
CREATE TABLE misconceptions (
    id TEXT PRIMARY KEY,
    workspace TEXT NOT NULL,
    concept TEXT NOT NULL,
    statement TEXT NOT NULL,
    source TEXT NOT NULL
);
CREATE TABLE plugin_sessions (
    workspace_root TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    edit_grant_kind TEXT,
    edit_grant_part_id TEXT,
    edit_grant_base_tree TEXT,
    edit_grant_granted_at INTEGER,
    updated_at INTEGER NOT NULL
);
CREATE TABLE concepts (
    id TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    aliases_json TEXT NOT NULL DEFAULT '[]',
    domain TEXT NOT NULL DEFAULT '',
    created_by TEXT NOT NULL
);
CREATE TABLE prerequisites (
    concept TEXT NOT NULL,
    needs TEXT NOT NULL,
    source TEXT NOT NULL,
    PRIMARY KEY (concept, needs)
);
CREATE TABLE workspace_concepts (
    workspace TEXT NOT NULL,
    concept_id TEXT NOT NULL,
    PRIMARY KEY (workspace, concept_id)
);
CREATE INDEX idx_workspace_concepts_concept ON workspace_concepts(concept_id);
CREATE TABLE concept_id_map (
    workspace TEXT NOT NULL,
    legacy_id TEXT NOT NULL,
    concept_id TEXT NOT NULL,
    max_event_id INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (workspace, legacy_id)
);
CREATE INDEX idx_concept_id_map_concept ON concept_id_map(concept_id);
-- Made by 0.8.0's telemetry on first use, in the same file.
CREATE TABLE telemetry_outbox (seq INTEGER PRIMARY KEY AUTOINCREMENT, json TEXT NOT NULL);
CREATE TABLE history_outbox (id TEXT PRIMARY KEY, json TEXT NOT NULL);
-- Made by 0.8.0's shared histories on the first MCP tool call.
CREATE TABLE plugin_tool_calls (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    name TEXT NOT NULL,
    args_json TEXT NOT NULL,
    result_json TEXT NOT NULL,
    ok INTEGER NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX idx_plugin_tool_calls_session ON plugin_tool_calls(session_id, seq);
