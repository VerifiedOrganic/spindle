-- An Applied review recorded before structural placement did not place prose.
-- Only validated placement decisions opt in to this projection.
ALTER TABLE import_review_item ADD COLUMN structural_placement_accepted INTEGER NOT NULL DEFAULT 0
    CHECK (structural_placement_accepted IN (0, 1));
