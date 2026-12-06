-- V0059: Golden Voice Anchor Bank.
-- Curated prose excerpts and anti-examples bound to a branch and content rating
-- so drafting passes match the author's preferred voice without leaking explicit
-- prose across rating boundaries.

CREATE TABLE voice_anchor (
    id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,
    character_id TEXT,
    scene_id TEXT,
    content_rating TEXT NOT NULL DEFAULT 'general',
    excerpt TEXT NOT NULL,
    note TEXT,
    source_sha256 TEXT NOT NULL,
    pinned INTEGER NOT NULL DEFAULT 0,
    archived_at INTEGER,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_voice_anchor_project_branch
    ON voice_anchor(project_id, branch_id, archived_at, pinned DESC, updated_at DESC);

CREATE INDEX idx_voice_anchor_character
    ON voice_anchor(project_id, character_id);
