-- Store continuation links separately from the hash of the assembled prose.
-- Parents may expire as grants before their descendants expire.
ALTER TABLE generation_receipt ADD COLUMN parent_generation_id TEXT;
ALTER TABLE generation_receipt ADD COLUMN parent_is_revision INTEGER NOT NULL DEFAULT 0
    CHECK (parent_is_revision IN (0, 1));
ALTER TABLE generation_receipt ADD COLUMN run_id TEXT;
ALTER TABLE generation_receipt ADD COLUMN scene_id TEXT;
ALTER TABLE generation_receipt ADD COLUMN non_draft_template TEXT;

CREATE INDEX generation_receipt_parent
    ON generation_receipt(parent_generation_id) WHERE parent_generation_id IS NOT NULL;
CREATE INDEX generation_receipt_route_output
    ON generation_receipt(route, output_sha256);

-- Keep an admitted operation's source through a provider call without
-- renewing the source grant. Expired leases are collected after abandonment.
CREATE TABLE generation_dispatch_hold (
    id TEXT PRIMARY KEY NOT NULL,
    parent_generation_id TEXT NOT NULL REFERENCES generation_receipt(id) ON DELETE CASCADE,
    lease_expires_at INTEGER NOT NULL
);
CREATE INDEX generation_dispatch_hold_parent
    ON generation_dispatch_hold(parent_generation_id);
CREATE INDEX generation_dispatch_hold_lease
    ON generation_dispatch_hold(lease_expires_at);

-- The old writer appended its own successful call at the end of the array.
-- A later receipt could repeat that final ID when its own usage was unavailable,
-- so use the first matching receipt, provided its creation time is unambiguous.
-- Earlier entries came from a global hash lookup. Keep one only when its
-- separate producer, scope, prompt packet, and unique proper prefix agree.
-- This updates receipt associations only. The usage ledger remains intact.
WITH final_calls AS (
    SELECT receipt.id, receipt.route, receipt.agent_id, receipt.rating,
           receipt.output_sha256, receipt.created_at, call.id AS call_id,
           call.project_id, call.run_id, call.scene_id, call.context_packet_hash,
           call.prompt_template_id,
           row_number() OVER (PARTITION BY call.id ORDER BY receipt.created_at) AS call_rank,
           count(*) OVER (PARTITION BY call.id, receipt.created_at) AS creation_matches
    FROM generation_receipt AS receipt
    JOIN model_call AS call
      ON call.id = CASE WHEN json_valid(receipt.model_call_ids)
                        THEN json_extract(receipt.model_call_ids, '$[#-1]') END
     AND call.route = receipt.route
     AND json_extract(call.payload, '$.model_name') = receipt.agent_id
     AND json_extract(call.payload, '$.outcome') IN ('truncated', 'succeeded')
     AND call.recorded_at <= receipt.created_at
     AND (receipt.project_id IS NULL OR receipt.project_id = call.project_id)
),
producers AS MATERIALIZED (
    SELECT *,
           lag(created_at) OVER exact_output AS previous_match_at,
           lead(created_at) OVER exact_output AS next_match_at
    FROM final_calls
    WHERE call_rank = 1 AND creation_matches = 1
    WINDOW exact_output AS (
        PARTITION BY route, agent_id, rating, project_id, run_id, scene_id,
                     prompt_template_id, context_packet_hash, output_sha256
        ORDER BY created_at
    )
),
migrated AS MATERIALIZED (
    SELECT receipt.id, COALESCE(receipt.project_id, producer.project_id) AS project_id,
           producer.run_id, producer.scene_id,
           CASE WHEN producer.prompt_template_id IN (
               'harness.scene_extract_decoupled', 'harness.chapter_summary'
           ) THEN producer.prompt_template_id END AS non_draft_template,
           (
               SELECT json_group_array(call_id)
               FROM (
                   SELECT candidate.call_id
                   FROM json_each(CASE WHEN json_valid(receipt.model_call_ids)
                                       THEN receipt.model_call_ids ELSE '[]' END) AS entry
                   JOIN producers AS candidate ON candidate.call_id = entry.value
                   JOIN generation_receipt AS origin ON origin.id = candidate.id
                   WHERE producer.id = candidate.id OR (
                       candidate.created_at < producer.created_at
                       AND candidate.route = producer.route
                       AND candidate.agent_id = producer.agent_id
                       AND candidate.rating IS producer.rating
                       AND candidate.project_id IS producer.project_id
                       AND candidate.run_id IS producer.run_id
                       AND candidate.scene_id IS producer.scene_id
                       AND candidate.prompt_template_id IS producer.prompt_template_id
                       AND candidate.context_packet_hash = producer.context_packet_hash
                       AND candidate.previous_match_at IS NULL
                       -- A later receipt cannot explain a historical association.
                       -- Equal timestamps cannot establish order and stay ambiguous.
                       AND (candidate.next_match_at IS NULL
                            OR candidate.next_match_at > producer.created_at)
                       AND length(origin.output_text) BETWEEN 1 AND length(receipt.output_text) - 1
                       AND substr(receipt.output_text, 1, length(origin.output_text)) = origin.output_text
                   )
                   GROUP BY candidate.call_id
                   ORDER BY max(entry.key)
               )
           ) AS model_call_ids
    FROM generation_receipt AS receipt
    LEFT JOIN producers AS producer ON producer.id = receipt.id
)
UPDATE generation_receipt AS receipt
SET project_id = migrated.project_id,
    run_id = migrated.run_id,
    scene_id = migrated.scene_id,
    non_draft_template = migrated.non_draft_template,
    model_call_ids = migrated.model_call_ids
FROM migrated
WHERE receipt.id = migrated.id;
