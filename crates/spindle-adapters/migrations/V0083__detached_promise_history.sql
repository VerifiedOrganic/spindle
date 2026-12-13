-- A promise belongs to one branch, but descendants may have independently
-- edited its shared journal. Keep their entries while the owning branch is
-- rewound to before the promise existed. This is not a live promise or a
-- member of the owning branch's save-point manifest.
CREATE TABLE detached_promise_history (
    project_id       TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    owner_branch_id  TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    promise_id       TEXT NOT NULL,
    entries          TEXT NOT NULL CHECK (json_valid(entries) AND json_type(entries) = 'array' AND json_array_length(entries) > 0),
    PRIMARY KEY (project_id, owner_branch_id, promise_id)
);

-- Preserve the order of author decisions even if a rewind predates their
-- first canon backfill. A promise may be absent from the live table.
CREATE TABLE promise_journal_order (
    project_id       TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    owner_branch_id  TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    promise_id       TEXT NOT NULL,
    author_branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    event_id         TEXT NOT NULL,
    recorded_at      TEXT NOT NULL,
    ordinal          INTEGER NOT NULL CHECK (ordinal BETWEEN 1 AND 4294967295),
    PRIMARY KEY (project_id, owner_branch_id, promise_id, author_branch_id, event_id)
) STRICT;
