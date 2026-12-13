-- The published feature branch already installed V0078. Its original
-- receipts lack physical revision evidence and remain historical only.
DROP TRIGGER scene_intensity_source_on_rewrite;

-- Existing scenes keep an unknown revision. This preserves checkpoint
-- pre-images until the scene is edited or explicitly measured.
ALTER TABLE scene ADD COLUMN prose_revision TEXT NOT NULL DEFAULT '';

CREATE TRIGGER scene_prose_revision_on_insert
AFTER INSERT ON scene
WHEN NEW.prose_revision = ''
BEGIN
    UPDATE scene SET prose_revision = lower(hex(randomblob(16))) WHERE id = NEW.id;
END;

-- A branch rewind can supply the saved revision with its owned scene row.
-- Ordinary writes leave the revision alone and receive a new one here.
CREATE TRIGGER scene_prose_revision_on_rewrite
AFTER UPDATE OF full_text, project_id, branch_id ON scene
WHEN NEW.prose_revision = OLD.prose_revision AND (
    NEW.full_text IS NOT OLD.full_text
    OR NEW.project_id IS NOT OLD.project_id
    OR NEW.branch_id IS NOT OLD.branch_id
)
BEGIN
    UPDATE scene SET prose_revision = lower(hex(randomblob(16))) WHERE id = NEW.id;
END;
