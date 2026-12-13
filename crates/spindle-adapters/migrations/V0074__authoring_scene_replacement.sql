-- Track the existing write stamp with an ordinal that survives removal and
-- restoration of the same scene ID. A missing legacy stamp has ordinal zero.
ALTER TABLE authoring_scene_revision ADD COLUMN replacement_revision INTEGER NOT NULL DEFAULT 1
    CHECK (replacement_revision BETWEEN 1 AND 2147483647);

CREATE TABLE authoring_scene_replacement_clock (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    revision INTEGER NOT NULL CHECK (revision BETWEEN 1 AND 2147483647)
);
INSERT INTO authoring_scene_replacement_clock (id, revision) VALUES (1, 1);

-- A composite commit proves more than manuscript bytes. Keep that handoff
-- separate from the manuscript stamp and discard it on a branch rewind.
CREATE TABLE scene_commit_handoff (
    scene_id TEXT PRIMARY KEY REFERENCES scene(id) ON DELETE CASCADE,
    operation_id TEXT NOT NULL,
    run_id TEXT NOT NULL REFERENCES authoring_run(id) ON DELETE CASCADE
);

CREATE TRIGGER authoring_scene_replacement_on_insert
AFTER INSERT ON authoring_scene_revision BEGIN
    UPDATE authoring_scene_replacement_clock SET revision = revision + 1 WHERE id = 1;
    UPDATE authoring_scene_revision
    SET replacement_revision = (SELECT revision FROM authoring_scene_replacement_clock WHERE id = 1)
    WHERE scene_id = NEW.scene_id;
    DELETE FROM scene_commit_handoff WHERE scene_id = NEW.scene_id;
END;

CREATE TRIGGER authoring_scene_replacement_on_write
AFTER UPDATE OF revision ON authoring_scene_revision BEGIN
    UPDATE authoring_scene_replacement_clock SET revision = revision + 1 WHERE id = 1;
    UPDATE authoring_scene_revision
    SET replacement_revision = (SELECT revision FROM authoring_scene_replacement_clock WHERE id = 1)
    WHERE scene_id = NEW.scene_id;
    DELETE FROM scene_commit_handoff WHERE scene_id = NEW.scene_id;
END;

CREATE TRIGGER scene_commit_handoff_on_stamp_removal
AFTER DELETE ON authoring_scene_revision BEGIN
    DELETE FROM scene_commit_handoff WHERE scene_id = OLD.scene_id;
END;

ALTER TABLE authoring_run_scene ADD COLUMN replacement_for_revision INTEGER
    CHECK (replacement_for_revision BETWEEN 0 AND 2147483647);
