-- A branch can index independent material and authored canon under the same
-- opaque entity ID. Keep one pending update per table, just as in the index.
CREATE TABLE planning_embedding_refresh_by_table (
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    entity_id TEXT NOT NULL,
    entity_table TEXT NOT NULL,
    title TEXT NOT NULL,
    excerpt TEXT NOT NULL,
    content TEXT NOT NULL,
    source_branch_id TEXT,
    source_kind TEXT NOT NULL DEFAULT 'legacy'
        CHECK ((source_kind = 'authored' AND source_branch_id IS NOT NULL)
            OR (source_kind IN ('legacy', 'independent') AND source_branch_id IS NULL)),
    PRIMARY KEY(project_id, branch_id, entity_id, entity_table)
);

INSERT INTO planning_embedding_refresh_by_table
    (project_id, branch_id, entity_id, entity_table, title, excerpt, content,
     source_branch_id, source_kind)
SELECT project_id, branch_id, entity_id, entity_table, title, excerpt, content,
       source_branch_id, source_kind
FROM planning_embedding_refresh;
DROP TABLE planning_embedding_refresh;
ALTER TABLE planning_embedding_refresh_by_table RENAME TO planning_embedding_refresh;
