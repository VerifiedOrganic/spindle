-- Earlier measurements have no provenance. Keep their recorded values without
-- assigning them to whichever prose happens to be current at upgrade time.
ALTER TABLE scene_beat_annotation ADD COLUMN intensity_source TEXT
    CHECK (intensity_source IS NULL OR json_valid(intensity_source));

-- Keep the historical receipt. Once superseded, an annotation cannot become
-- current again merely because an edit returns to the earlier prose.
CREATE TRIGGER scene_intensity_source_on_rewrite
AFTER UPDATE OF full_text, project_id, branch_id ON scene
WHEN NEW.full_text IS NOT OLD.full_text
    OR NEW.project_id IS NOT OLD.project_id
    OR NEW.branch_id IS NOT OLD.branch_id
BEGIN
    UPDATE scene_beat_annotation
    SET intensity_source = json_set(intensity_source, '$.superseded', json('true'))
    WHERE scene_id = OLD.id AND project_id = OLD.project_id
      AND json_extract(intensity_source, '$.superseded') = 0;
END;
