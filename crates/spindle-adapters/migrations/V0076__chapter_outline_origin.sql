-- NULL preserves the unknown origin of records written by older releases.
ALTER TABLE chapter_outline ADD COLUMN origin TEXT
    CHECK (origin IN ('authored', 'derived'));
