-- A branch's search projection can point to an authored entity inherited
-- from a different branch, or to an independently published document. The
-- stored projection branch and document bytes do not prove its origin.
-- Existing rows remain readable with unproven origin.
ALTER TABLE search_embedding ADD COLUMN source_branch_id TEXT;
ALTER TABLE search_embedding ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'legacy'
    CHECK ((source_kind = 'authored' AND source_branch_id IS NOT NULL)
        OR (source_kind IN ('legacy', 'independent') AND source_branch_id IS NULL));

ALTER TABLE planning_embedding_refresh ADD COLUMN source_branch_id TEXT;
ALTER TABLE planning_embedding_refresh ADD COLUMN source_kind TEXT NOT NULL DEFAULT 'legacy'
    CHECK ((source_kind = 'authored' AND source_branch_id IS NOT NULL)
        OR (source_kind IN ('legacy', 'independent') AND source_branch_id IS NULL));

-- Legacy provenance cannot establish whether an obsolete projection was
-- inherited or independently published with the same identity. Preserve its
-- original record and vector bytes outside the serving and rebuild inputs.
CREATE TABLE retired_legacy_search_embedding (
    id TEXT PRIMARY KEY NOT NULL,
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id TEXT REFERENCES bible_branch(id) ON DELETE CASCADE,
    entity_table TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    title TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    content TEXT NOT NULL,
    generation_id TEXT NOT NULL,
    embedding_version TEXT NOT NULL,
    dimension INTEGER NOT NULL CHECK (dimension > 0),
    embedding BLOB NOT NULL CHECK (length(embedding) = dimension * 4),
    updated_at INTEGER NOT NULL
);

CREATE INDEX idx_retired_legacy_search_embedding_branch
    ON retired_legacy_search_embedding(project_id, branch_id);
