CREATE TABLE import_hydration_intent (
    session_id        TEXT NOT NULL REFERENCES import_session(id) ON DELETE CASCADE,
    project_id        TEXT NOT NULL REFERENCES project(id) ON DELETE CASCADE,
    branch_id         TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    structure_digest  TEXT,
    decision_revision TEXT,
    requested_scenes  INTEGER CHECK (requested_scenes IN (0, 1)),
    completed_scenes  INTEGER CHECK (completed_scenes IN (0, 1)),
    placement         TEXT CHECK (json_valid(placement)),
    report            TEXT NOT NULL CHECK (json_valid(report)),
    PRIMARY KEY (session_id, project_id, branch_id),
    CHECK (
        (structure_digest IS NULL AND decision_revision IS NULL AND requested_scenes IS NULL
         AND completed_scenes IS NULL AND placement IS NULL)
        OR
        (structure_digest IS NOT NULL AND decision_revision IS NOT NULL AND requested_scenes IS NOT NULL
         AND completed_scenes IS NOT NULL AND placement IS NOT NULL AND completed_scenes <= requested_scenes)
    )
);

-- Retain the last published receipt without assigning it an input revision or
-- placement it never recorded. A pending receipt may also have a visible predecessor.
WITH legacy_reports AS (
    SELECT id AS session_id,
        CASE WHEN json_type(hydration_report, '$.pending_publication') IS NULL
            THEN hydration_report
            ELSE hydration_report -> '$.pending_publication.previous_report'
        END AS report
    FROM import_session
    WHERE hydration_report IS NOT NULL
)
INSERT INTO import_hydration_intent (session_id, project_id, branch_id, report)
SELECT legacy.session_id, branch.project_id, branch.id, json(legacy.report)
FROM legacy_reports legacy
JOIN bible_branch branch
    ON branch.id = COALESCE(legacy.report ->> '$.branch_id', legacy.report ->> '$.target_branch_id')
    AND branch.project_id = legacy.report ->> '$.project_id'
WHERE legacy.report ->> '$.session_id' = legacy.session_id;
