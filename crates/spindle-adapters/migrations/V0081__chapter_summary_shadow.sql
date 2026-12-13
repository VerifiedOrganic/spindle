-- Replacing a reviewed child chapter invalidates its summary, not the
-- author's decision to supersede the parent. A shadow owns the slot until
-- the next local summary and must never carry story text or arc evidence.
ALTER TABLE chapter_summary ADD COLUMN suppresses_inherited INTEGER
    CHECK (suppresses_inherited IS NULL OR (
        suppresses_inherited = 1 AND reviewed_prose_digest IS NULL
        AND summary = '' AND key_events = '[]' AND character_changes = '[]'
        AND relationship_shifts = '[]' AND arc_advances = '[]' AND promise_events = '[]'
    ));
