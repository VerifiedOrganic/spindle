-- Only explicit copies share an identity. There is no reliable way to infer
-- an edited excerpt's lineage from the pre-upgrade text or its digest.
ALTER TABLE voice_anchor ADD COLUMN origin_anchor_id TEXT
    CHECK (origin_anchor_id IS NULL OR origin_anchor_id <> id);

-- The origin is a stable label, independent of whether a parent checkpoint
-- currently contains that record.
CREATE UNIQUE INDEX idx_voice_anchor_origin
    ON voice_anchor(project_id, branch_id, origin_anchor_id)
    WHERE origin_anchor_id IS NOT NULL;
