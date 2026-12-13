-- Every manuscript placement write invalidates a previously attached draft.
-- An authoring writer replaces this default revision with its operation identity
-- inside the same transaction, before the new draft can be observed.
CREATE TABLE authoring_scene_revision (
    scene_id TEXT PRIMARY KEY REFERENCES scene(id) ON DELETE CASCADE,
    revision TEXT NOT NULL,
    run_id TEXT REFERENCES authoring_run(id) ON DELETE SET NULL
);

CREATE TRIGGER authoring_scene_revision_on_insert AFTER INSERT ON scene BEGIN
    INSERT INTO authoring_scene_revision (scene_id, revision, run_id)
    VALUES (NEW.id, lower(hex(randomblob(16))), NULL)
    ON CONFLICT(scene_id) DO UPDATE SET revision = excluded.revision, run_id = NULL;
END;

CREATE TRIGGER authoring_scene_revision_on_update
AFTER UPDATE OF full_text, summary, content_rating, tone, location_id,
    project_id, branch_id, book_number, chapter_number, scene_order ON scene BEGIN
    INSERT INTO authoring_scene_revision (scene_id, revision, run_id)
    VALUES (NEW.id, lower(hex(randomblob(16))), NULL)
    ON CONFLICT(scene_id) DO UPDATE SET revision = excluded.revision, run_id = NULL;
END;

-- This receipt commits with the continuity side effects. The artifact pointer
-- may be selected separately without changing or replaying those effects.
CREATE TABLE authoring_continuity_receipt (
    run_id TEXT NOT NULL REFERENCES authoring_run(id) ON DELETE CASCADE,
    branch_id TEXT NOT NULL REFERENCES bible_branch(id) ON DELETE CASCADE,
    scene_id TEXT NOT NULL REFERENCES scene(id) ON DELETE CASCADE,
    revision TEXT NOT NULL,
    artifact_path TEXT NOT NULL,
    output_json TEXT NOT NULL,
    finalized INTEGER NOT NULL DEFAULT 0 CHECK (finalized IN (0, 1)),
    PRIMARY KEY (run_id, branch_id, scene_id, revision, artifact_path)
);
