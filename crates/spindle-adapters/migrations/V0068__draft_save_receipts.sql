-- A revision save receipt outlives its generation grant and is written in
-- the same transaction as the manuscript, version, and accepted draft data.
-- The scope survives a later edit or scene deletion so a retry cannot repeat
-- an already accepted operation at the old position.
CREATE TABLE draft_save_receipt (
    project_id TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    operation_id TEXT NOT NULL,
    receipt_json TEXT NOT NULL CHECK (json_valid(receipt_json)),
    PRIMARY KEY (project_id, branch_id, operation_id)
);
