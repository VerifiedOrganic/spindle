-- One committed extraction per session, pass and source slice, including
-- zero-mention results. Existing output may be partial, so never infer rows.
CREATE TABLE import_segment_completion (
    session_id         TEXT    NOT NULL REFERENCES import_session(id) ON DELETE CASCADE,
    pass_name          TEXT    NOT NULL,
    segment_id         TEXT    NOT NULL REFERENCES import_segment(id) ON DELETE CASCADE,
    source_document_id TEXT    NOT NULL REFERENCES import_source_document(id) ON DELETE CASCADE,
    source_sha256      TEXT    NOT NULL,
    start_offset       INTEGER NOT NULL CHECK (start_offset >= 0),
    end_offset         INTEGER NOT NULL CHECK (end_offset >= start_offset),
    completed_at       INTEGER NOT NULL,
    PRIMARY KEY (session_id, pass_name, segment_id)
) STRICT;

-- Both progress and resume use the same definition of a current completion.
CREATE VIEW current_import_extraction AS
SELECT c.session_id, c.segment_id
FROM import_segment_completion c
JOIN import_segment s ON s.id = c.segment_id AND s.session_id = c.session_id
JOIN import_source_document d ON d.id = s.source_document_id AND d.session_id = c.session_id
WHERE c.pass_name = 'entity_extraction' AND s.segment_type = 'scene'
  AND c.source_document_id = d.id AND c.source_sha256 = d.normalized_sha256
  AND c.start_offset = s.start_offset AND c.end_offset = s.end_offset;
