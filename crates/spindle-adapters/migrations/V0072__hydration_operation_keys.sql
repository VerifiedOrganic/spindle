-- Keep the binding when a destination is deleted so its key cannot create
-- a replacement. The operation belongs to its import session.
CREATE TABLE import_hydration_operation (
    session_id     TEXT NOT NULL REFERENCES import_session(id) ON DELETE CASCADE,
    operation_key  TEXT NOT NULL,
    request_digest TEXT NOT NULL,
    project_id     TEXT NOT NULL,
    branch_id      TEXT NOT NULL,
    PRIMARY KEY (session_id, operation_key)
);
