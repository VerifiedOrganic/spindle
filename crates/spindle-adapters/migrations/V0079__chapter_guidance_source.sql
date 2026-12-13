-- Existing outlines have no reliable authoring-time rating. A replay of
-- their unchanged text keeps that source unknown.
ALTER TABLE chapter_outline ADD COLUMN guidance_source_rating TEXT
    CHECK (guidance_source_rating IN ('General', 'Teen', 'Mature', 'Explicit'));
