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
