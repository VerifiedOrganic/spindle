-- A committed row authorizes one external dispatch. Until settled, the
-- provider may have received the request even if the process went away.
CREATE TABLE planning_wire_call (
 id TEXT PRIMARY KEY NOT NULL,
 attempt_id TEXT NOT NULL REFERENCES planning_generation_attempt(id) ON DELETE CASCADE,
 claim_token TEXT NOT NULL,
 delivery TEXT NOT NULL CHECK(delivery IN ('unsent','possibly_sent','responded')),
 reserved_input_tokens INTEGER NOT NULL,
 reserved_output_tokens INTEGER NOT NULL,
 reserved_cost_usd REAL,
 settled_at INTEGER
);
CREATE INDEX idx_planning_wire_call_attempt ON planning_wire_call(attempt_id);
CREATE UNIQUE INDEX idx_planning_wire_call_pending ON planning_wire_call(attempt_id) WHERE settled_at IS NULL;

-- Older sessions used reserved_cost_usd for both paid and interrupted calls.
-- Preserve the whole balance as a conservative allowance for historical work.
UPDATE planning_session
SET data=json_set(
 json_remove(data, '$.usage.reserved_cost_usd'),
 '$.usage.conservative_cost_usd', json_extract(data, '$.usage.reserved_cost_usd')
)
WHERE json_type(data, '$.usage.reserved_cost_usd') IN ('integer', 'real');

-- Preserve the identity of interrupted legacy attempts. Their usage lives in
-- the session aggregate, so these rows do not create per-wire charges.
ALTER TABLE planning_generation_attempt ADD COLUMN legacy_interrupted INTEGER NOT NULL DEFAULT 0
 CHECK (legacy_interrupted IN (0, 1));
UPDATE planning_generation_attempt
SET legacy_interrupted=1
WHERE outcome='in_progress' AND retry_key IS NOT NULL;
