-- Legacy rows retain their source scene identity without acquiring a rating
-- from whichever revision happens to be active at migration time.
ALTER TABLE character_state ADD COLUMN drafting_source TEXT
    CHECK (drafting_source IS NULL OR json_valid(drafting_source));
ALTER TABLE character_state ADD COLUMN authored_fields TEXT
    CHECK (authored_fields IS NULL OR json_valid(authored_fields));
ALTER TABLE character_voice_profile ADD COLUMN drafting_source TEXT
    CHECK (drafting_source IS NULL OR json_valid(drafting_source));
ALTER TABLE voice_anchor ADD COLUMN drafting_source TEXT
    CHECK (drafting_source IS NULL OR json_valid(drafting_source));

UPDATE character_state
SET drafting_source = json_object('scene_id', scene_id)
WHERE scene_id IS NOT NULL;
UPDATE character_voice_profile
SET drafting_source = json_object('scene_id', established_in_scene_id)
WHERE established_in_scene_id IS NOT NULL;
UPDATE voice_anchor
SET drafting_source = json_object('scene_id', scene_id)
WHERE scene_id IS NOT NULL;
