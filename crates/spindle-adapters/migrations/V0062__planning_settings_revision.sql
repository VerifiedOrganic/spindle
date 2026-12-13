-- Fence planning overrides separately from usage and outcome updates.
ALTER TABLE planning_session ADD COLUMN settings_revision INTEGER NOT NULL DEFAULT 0
    CHECK (typeof(settings_revision) = 'integer' AND settings_revision >= 0);
