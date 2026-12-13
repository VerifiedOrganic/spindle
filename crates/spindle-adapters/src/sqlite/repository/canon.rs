use super::*;
use spindle_core::canon::{
    AttributeNature, AttributeOperation, CANON_BACKFILL_MIGRATION_VERSION_V1, ClaimAssertion,
    ClaimEntity, ClaimScalar, ClaimV1, RecordCanonPolicyOutputV1,
};
use std::collections::{BTreeMap, HashMap, HashSet};

const FACT_REVISION_SEPARATOR: &str = ":canonical_fact:";

type FactPosition = (i32, i32, i32);
pub(super) type FactScenePositions = HashMap<String, FactPosition>;

pub(super) fn fact_scene_positions_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> Result<FactScenePositions> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, book_number, chapter_number, scene_order FROM scene WHERE project_id = ?1",
    )?;
    let rows = stmt.query_map([project_id], |row| {
        Ok((row.get(0)?, (row.get(1)?, row.get(2)?, row.get(3)?)))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn fact_position(fact: &CanonicalFact, positions: &FactScenePositions) -> FactPosition {
    let order = fact
        .source_scene_id
        .as_ref()
        .or(fact.scene_id.as_ref())
        .and_then(|id| positions.get(id))
        // A planned fact may later be bound to a scene in a different chapter.
        // Binding supplies provenance but does not move its declared placement.
        .filter(|(book, chapter, _)| (*book, *chapter) == (fact.book_number, fact.chapter_number))
        .map_or(i32::MIN, |(_, _, order)| *order);
    (fact.book_number, fact.chapter_number, order)
}

fn fact_rank<'a>(
    fact: &'a CanonicalFact,
    positions: &FactScenePositions,
) -> (FactPosition, chrono::DateTime<chrono::Utc>, &'a str) {
    // The immutable fact creation time orders revisions at the same scene.
    (fact_position(fact, positions), fact.created_at, &fact.id)
}

fn fact_bounds(
    fact: &CanonicalFact,
    positions: &FactScenePositions,
) -> (FactPosition, Option<FactPosition>) {
    let bound = |placement: &StoredStoryPlacement| placement_key(&placement.clone().into_core());
    let mut start = fact_position(fact, positions);
    if let Some(earliest) = fact.valid_from.as_ref().map(bound) {
        start = start.max(earliest);
    }
    (start, fact.valid_until.as_ref().map(bound))
}

fn fact_eligible_at(
    fact: &CanonicalFact,
    positions: &FactScenePositions,
    at: &StoryPlacement,
) -> bool {
    let cursor = placement_key(at);
    let (start, end) = fact_bounds(fact, positions);
    cursor >= start && end.is_none_or(|end| cursor <= end)
}

pub(crate) fn is_unbounded_evolving_fact(fact: &CanonicalFact) -> bool {
    fact.scope == "evolving" && fact.valid_from.is_none() && fact.valid_until.is_none()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FactProjection {
    Effective,
    CurrencyAudit,
}

pub(super) fn select_effective_facts(
    facts: Vec<CanonicalFact>,
    lineage: &[String],
    positions: &FactScenePositions,
    at: Option<&StoryPlacement>,
) -> Vec<CanonicalFact> {
    project_facts(facts, lineage, positions, at, FactProjection::Effective)
}

fn project_facts(
    mut facts: Vec<CanonicalFact>,
    lineage: &[String],
    positions: &FactScenePositions,
    at: Option<&StoryPlacement>,
    projection: FactProjection,
) -> Vec<CanonicalFact> {
    let depth_by_branch: HashMap<_, _> = lineage
        .iter()
        .enumerate()
        .map(|(depth, id)| (id.as_str(), depth))
        .collect();
    let compare_story_order = |a: &CanonicalFact, b: &CanonicalFact| {
        fact_rank(a, positions).cmp(&fact_rank(b, positions))
    };
    facts.retain(|fact| {
        fact.superseded_by.is_none()
            && depth_by_branch.contains_key(fact.branch_id.as_str())
            && at.is_none_or(|at| fact_eligible_at(fact, positions, at))
    });
    facts.sort_by(|a, b| {
        depth_by_branch[a.branch_id.as_str()]
            .cmp(&depth_by_branch[b.branch_id.as_str()])
            .then_with(|| compare_story_order(b, a))
    });

    let mut keys = BTreeMap::new();
    // The closest eligible branch owns each key. Its latest unbounded
    // evolving row wins, alongside other assertions and explicit windows.
    facts.retain(|fact| {
        let (table, subject, predicate) = crate::format::canonical_fact_identity(
            &fact.subject_table,
            fact.subject_id.as_deref(),
            &fact.predicate,
            Some(&fact.project_id),
        );
        let key = (
            table.to_owned(),
            subject.map(str::to_owned),
            predicate.to_owned(),
        );
        let (branch, latest_position, units) = keys
            .entry(key)
            .or_insert_with(|| (fact.branch_id.clone(), None, HashSet::new()));
        if *branch != fact.branch_id {
            return false;
        }
        if !is_unbounded_evolving_fact(fact) {
            return true;
        }
        let position = fact_position(fact, positions);
        match *latest_position {
            None => {
                *latest_position = Some(position);
                units.insert(fact.unit.as_deref().map(str::to_ascii_lowercase));
                true
            }
            Some(latest) => {
                // Prices given in multiple denominations in the same scene
                // express one amount. A later scene may change that amount.
                projection == FactProjection::CurrencyAudit
                    && latest == position
                    && units.insert(fact.unit.as_deref().map(str::to_ascii_lowercase))
            }
        }
    });
    facts.sort_by(compare_story_order);
    facts
}

fn load_unsuperseded_facts(
    conn: &rusqlite::Connection,
    project_id: &str,
    lineage: &[String],
) -> Result<Vec<CanonicalFact>> {
    let sql = format!(
        "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact
         WHERE project_id = ?1 AND branch_id = ?2 AND superseded_by IS NULL"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let mut facts = Vec::new();
    for branch in lineage {
        let rows = stmt.query_map(rusqlite::params![project_id, branch], |row| {
            CanonicalFact::try_from(row)
        })?;
        for row in rows {
            facts.push(row?);
        }
    }
    Ok(facts)
}

fn effective_facts_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    at: Option<&StoryPlacement>,
    projection: FactProjection,
) -> Result<Vec<CanonicalFact>> {
    let lineage = resolve_branch_lineage_in_conn(conn, Some(project_id), branch_id)?;
    let positions = fact_scene_positions_in_conn(conn, project_id)?;
    let facts = load_unsuperseded_facts(conn, project_id, &lineage)?;
    Ok(project_facts(facts, &lineage, &positions, at, projection))
}

// Story positions are discrete and use the full tuple ordering shared by
// briefing cursors. The boundary after a window's inclusive end may belong
// to the following chapter or book.
fn next_fact_position((book, chapter, scene): FactPosition) -> Option<FactPosition> {
    if let Some(scene) = scene.checked_add(1) {
        return Some((book, chapter, scene));
    }
    if let Some(chapter) = chapter.checked_add(1) {
        return Some((book, chapter, i32::MIN));
    }
    book.checked_add(1).map(|book| (book, i32::MIN, i32::MIN))
}

struct FactBoundary<'a> {
    at: FactPosition,
    depth: usize,
    starts: Option<&'a CanonicalFact>,
}

fn effective_evolution_history<'a>(
    facts: &'a [CanonicalFact],
    lineage: &[String],
    positions: &FactScenePositions,
) -> Vec<&'a CanonicalFact> {
    let depth: HashMap<_, _> = lineage
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let mut streams = HashMap::<_, Vec<FactBoundary<'_>>>::new();
    for fact in facts {
        let Some(&depth) = depth.get(fact.branch_id.as_str()) else {
            continue;
        };
        let (start, end) = fact_bounds(fact, positions);
        if end.is_some_and(|end| end < start) {
            continue;
        }
        let key = crate::format::canonical_fact_identity(
            &fact.subject_table,
            fact.subject_id.as_deref(),
            &fact.predicate,
            Some(&fact.project_id),
        );
        let boundaries = streams.entry(key).or_default();
        boundaries.push(FactBoundary {
            at: start,
            depth,
            starts: Some(fact),
        });
        if let Some(at) = end.and_then(next_fact_position) {
            boundaries.push(FactBoundary {
                at,
                depth,
                starts: None,
            });
        }
    }

    let mut history = Vec::new();
    for mut boundaries in streams.into_values() {
        boundaries.sort_unstable_by_key(|boundary| boundary.at);
        let mut active = BTreeMap::<usize, (usize, Option<&CanonicalFact>)>::new();
        let mut reported = HashSet::new();
        for changes in boundaries.chunk_by(|a, b| a.at == b.at) {
            // Apply the whole boundary before choosing a winner. A finite
            // window can expire exactly when the ancestor's next value starts.
            for change in changes {
                if let Some(fact) = change.starts {
                    let (count, evolution) = active.entry(change.depth).or_default();
                    *count += 1;
                    if is_unbounded_evolving_fact(fact)
                        && evolution.is_none_or(|prior| {
                            fact_rank(fact, positions) > fact_rank(prior, positions)
                        })
                    {
                        *evolution = Some(fact);
                    }
                } else {
                    let (count, _) = active
                        .get_mut(&change.depth)
                        .expect("a fact's expiry follows its start");
                    *count -= 1;
                    if *count == 0 {
                        active.remove(&change.depth);
                    }
                }
            }

            // All eligible assertions contribute branch coverage. Only the
            // nearest branch can contribute an unbounded evolution at this cursor.
            if let Some((_, (_, Some(fact)))) = active.first_key_value()
                && reported.insert(fact.id.as_str())
            {
                history.push(*fact);
            }
        }
    }
    history.sort_unstable_by(|a, b| fact_rank(a, positions).cmp(&fact_rank(b, positions)));
    history
}

impl CanonTransaction<'_> {
    pub(crate) fn effective_facts_at(
        &self,
        project_id: &str,
        branch_id: &str,
        at: &StoryPlacement,
    ) -> Result<Vec<CanonicalFact>> {
        effective_facts_in_conn(
            &self.tx,
            project_id,
            branch_id,
            Some(at),
            FactProjection::Effective,
        )
    }

    pub(crate) fn create_canonical_fact_with_correction(
        &self,
        params: CreateCanonicalFactParams,
        old: Option<&str>,
    ) -> Result<CanonicalFact> {
        let fact = self.create_canonical_fact(params)?;
        if let Some(old) = old {
            self.supersede_canonical_fact(&fact.branch_id, old, &fact.id)?;
            return self.get_canonical_fact(&fact.id);
        }
        Ok(fact)
    }

    pub(crate) fn append_canonical_fact_mirror_claims(
        &self,
        fact: &CanonicalFact,
        revision_id: &str,
        placement: &StoryPlacement,
        claims: &mut Vec<ClaimV1>,
        source_keys: &mut Vec<(String, String)>,
    ) -> Result<()> {
        let fallback_subject = format!("project:{}", fact.project_id);
        let subject_id = fact
            .subject_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(&fallback_subject);
        let mut push_snapshot =
            |row: &CanonicalFact, subject: &str, at: &StoryPlacement| -> Result<()> {
                let row_revision = format!("{revision_id}:{}", row.id);
                claims.push(legacy_snapshot_claim(
                    &fact.project_id,
                    &fact.branch_id,
                    &row_revision,
                    row.scene_id.as_deref(),
                    at,
                    subject,
                    format!("legacy.canonical_fact.{}", row.id),
                    row,
                    Some(0),
                    claims.len(),
                )?);
                source_keys.push(("canonical_fact".to_owned(), row.id.clone()));
                Ok(())
            };
        push_snapshot(fact, subject_id, placement)?;
        if let Some(old_id) = &fact.supersedes_fact_id {
            let old = self.get_canonical_fact(old_id)?;
            if old.branch_id == fact.branch_id {
                // The correction updates the original row's snapshot at its
                // own story position, including a retcon asserted earlier.
                let scene = old
                    .scene_id
                    .as_deref()
                    .map(|id| self.get_scene(id))
                    .transpose()?;
                let at = StoryPlacement {
                    book_number: old.book_number,
                    chapter_number: old.chapter_number,
                    scene_order: scene
                        .filter(|scene| {
                            (scene.book_number, scene.chapter_number)
                                == (old.book_number, old.chapter_number)
                        })
                        .map(|scene| scene.scene_order),
                    note: None,
                };
                push_snapshot(
                    &old,
                    old.subject_id.as_deref().unwrap_or(&fallback_subject),
                    &at,
                )?;
            }
        }

        let scalar = if let Some(number) = fact.value_number.filter(|number| number.is_finite()) {
            Some(ClaimScalar::Decimal {
                value: number.to_string(),
                unit: fact.unit.clone(),
            })
        } else if let Some(Value::Bool(value)) = &fact.value_json {
            Some(ClaimScalar::Boolean { value: *value })
        } else {
            fact.value_text
                .as_ref()
                .filter(|text| !text.trim().is_empty())
                .map(|value| ClaimScalar::Text {
                    value: value.clone(),
                })
        };
        let nature = match fact.scope.as_str() {
            "invariant" => AttributeNature::Invariant,
            "evolving" => AttributeNature::Evolving,
            "conditional" => AttributeNature::Conditional,
            _ => AttributeNature::Unknown,
        };
        if let Some(value) = scalar {
            let row_revision = format!("{revision_id}:{}", fact.id);
            claims.push(legacy_claim(
                &fact.project_id,
                &fact.branch_id,
                &row_revision,
                fact.scene_id.as_deref(),
                placement,
                ClaimEntity::Resolved {
                    id: subject_id.to_owned(),
                },
                ClaimAssertion::Attribute {
                    operation: AttributeOperation::Set,
                    key: fact.predicate.clone(),
                    value,
                    nature,
                },
                Some(0),
                claims.len(),
            ));
        }
        Ok(())
    }

    pub(crate) fn mark_canonical_fact_mirror_events(
        &self,
        output: &RecordCanonPolicyOutputV1,
    ) -> Result<()> {
        for event in output
            .decisions
            .iter()
            .flat_map(|decision| &decision.events)
        {
            // Policy may add a supersession suffix to the revision. The
            // original claim ID keeps the fact identity immediately before
            // its claim index, even when the author's predicate contains a
            // literal policy separator.
            let Some(row_id) = event.source_claim_ids.iter().find_map(|claim| {
                let (source, index) = claim.strip_prefix("legacy:")?.rsplit_once(':')?;
                index.parse::<usize>().ok()?;
                let (_, suffix) = source.rsplit_once(FACT_REVISION_SEPARATOR)?;
                Some(format!("canonical_fact:{suffix}"))
            }) else {
                continue;
            };
            self.tx.execute(
                "UPDATE canon_source_map
                 SET event_ids = json_insert(event_ids, '$[#]', ?1)
                 WHERE project_id = ?2 AND branch_id = ?3 AND source_table = 'canonical_fact'
                   AND legacy_primary_key = ?4 AND migration_version = ?5
                   AND NOT EXISTS (SELECT 1 FROM json_each(event_ids) WHERE value = ?1)",
                rusqlite::params![
                    event.event_id,
                    event.project_id,
                    event.branch_id,
                    row_id,
                    CANON_BACKFILL_MIGRATION_VERSION_V1,
                ],
            )?;
        }
        Ok(())
    }
}

pub(super) mod mining;

impl Repository {
    // ── Canon deltas (ADR 0001 — canon mining & ratification) ────────────────

    /// Stage a proposed canon delta (ADR 0001 D2). Validates:
    ///   * `delta_class` ∈ `CANON_DELTA_CLASSES` (unknown classes are rejected —
    ///     forward-compat additions ship via a new constant entry, never a
    ///     free-form label);
    ///   * `evidence` non-empty (trimmed) and ≤300 **chars** (char-safe, so a
    ///     multibyte quote is measured correctly);
    ///   * `confidence` ∈ {high, medium, low}.
    ///
    /// Records the decision seam nothing here — apply-dispatch to write tools is
    /// the service layer's job (see [`Repository::decide_canon_delta`]).
    pub async fn stage_canon_delta(
        &self,
        params: StageCanonDeltaParams,
    ) -> Result<crate::sqlite::records::StoredCanonDelta> {
        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let result = mining::insert_delta(&tx, params, None);
                if result.is_ok() {
                    tx.commit()?;
                }
                Ok(result)
            })
            .await?
    }

    /// Fetch one canon delta by id, or `None` if absent. Public read used by the
    /// service-layer apply dispatcher to pre-flight each decision (row exists,
    /// ownership, staged status) before any write.
    pub async fn read_canon_delta_public(
        &self,
        id: &str,
    ) -> Result<Option<crate::sqlite::records::StoredCanonDelta>> {
        self.read_canon_delta(id).await
    }

    /// Fetch one canon delta by id, or `None` if absent.
    pub(super) async fn read_canon_delta(
        &self,
        id: &str,
    ) -> Result<Option<crate::sqlite::records::StoredCanonDelta>> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {} FROM canon_delta WHERE id = ?1",
                    crate::sqlite::records::CANON_DELTA_COLUMNS
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| {
                    crate::sqlite::records::StoredCanonDelta::try_from(r)
                })
                .optional_inner()
            })
            .await
    }

    /// List canon deltas on a branch, optionally filtered by `status` and/or
    /// provenance `scene_id`. Deterministic order: `(created_at, id)`.
    pub async fn list_canon_deltas(
        &self,
        project_id: &str,
        branch_id: &str,
        status: Option<&str>,
        scene_id: Option<&str>,
    ) -> Result<Vec<crate::sqlite::records::StoredCanonDelta>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let status = status.map(str::to_string);
        let scene_id = scene_id.map(str::to_string);
        self.inner
            .pool
            .read(move |conn| {
                // Bind only the filters that are present. Params are pushed in
                // the same order the placeholders are appended.
                let mut clauses = String::from("project_id = ?1 AND branch_id = ?2");
                let mut binds: Vec<&dyn rusqlite::ToSql> = vec![&project_id, &branch_id];
                if let Some(status) = status.as_ref() {
                    clauses.push_str(&format!(" AND status = ?{}", binds.len() + 1));
                    binds.push(status);
                }
                if let Some(scene_id) = scene_id.as_ref() {
                    clauses.push_str(&format!(" AND scene_id = ?{}", binds.len() + 1));
                    binds.push(scene_id);
                }
                let sql = format!(
                    "SELECT {} FROM canon_delta WHERE {clauses} ORDER BY created_at, id",
                    crate::sqlite::records::CANON_DELTA_COLUMNS
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map(binds.as_slice(), |r| {
                        crate::sqlite::records::StoredCanonDelta::try_from(r)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    /// Record the operator's ratification of a staged canon delta (ADR 0001
    /// D3). Errors if the delta is not currently `staged` — decisions are final
    /// history, never revised. When `edited_payload` is `Some`, it replaces the
    /// stored payload (ratify-with-correction). Stamps `decided_at`/`decided_by`
    /// and sets `status` to `applied`/`rejected`.
    ///
    /// This records the decision **only**. Apply-dispatch to the class's write
    /// tool is the service layer's job — the repository decides, the service
    /// applies.
    pub async fn decide_canon_delta(
        &self,
        id: &str,
        decision: CanonDeltaDecision,
        decided_by: &str,
        edited_payload: Option<serde_json::Value>,
    ) -> Result<crate::sqlite::records::StoredCanonDelta> {
        let id_owned = id.to_string();
        let id_lookup = id_owned.clone();
        let decided_by = decided_by.to_string();
        let new_status = decision.status();
        let edited_payload_str = match edited_payload {
            Some(value) => Some(
                serde_json::to_string(&value).context("serializing edited canon delta payload")?,
            ),
            None => None,
        };
        self.inner
            .pool
            .write(move |conn| {
                let now = timestamp_to_micros(chrono::Utc::now());
                // Guard: only a `staged` row may be decided. The status
                // predicate in the UPDATE makes the transition atomic; a zero
                // rowcount means the row was absent or already terminal.
                let affected = if let Some(payload_str) = edited_payload_str {
                    conn.execute(
                        "UPDATE canon_delta \
                         SET status = ?1, payload = ?2, decided_at = ?3, decided_by = ?4, \
                             updated_at = ?3 \
                         WHERE id = ?5 AND status = 'staged'",
                        rusqlite::params![new_status, payload_str, now, decided_by, id_owned],
                    )?
                } else {
                    conn.execute(
                        "UPDATE canon_delta \
                         SET status = ?1, decided_at = ?2, decided_by = ?3, updated_at = ?2 \
                         WHERE id = ?4 AND status = 'staged'",
                        rusqlite::params![new_status, now, decided_by, id_owned],
                    )?
                };
                Ok(affected)
            })
            .await
            .and_then(|affected| {
                if affected == 0 {
                    Err(anyhow!(
                        "canon delta '{id_lookup}' is not staged (already decided or absent — \
                         decisions are final)"
                    ))
                } else {
                    Ok(())
                }
            })?;
        self.read_canon_delta(&id_lookup)
            .await?
            .ok_or_else(|| anyhow!("canon_delta '{id_lookup}' vanished after decide"))
    }

    /// Supersede the staged proposals for a scene on its project's active branch
    /// (ADR 0001 D3). The source must be visible on that branch. Decisions are
    /// retained as history. Returns the number of rows superseded.
    pub async fn supersede_scene_deltas(&self, scene_id: &str) -> Result<u64> {
        let scene = self.get_scene(scene_id).await?;
        let scope = self
            .capture_mining_scope(&scene.project_id, scene_id)
            .await?;
        let (count, _) = self.replace_pending_deltas(scope, Vec::new()).await?;
        Ok(count as u64)
    }

    /// Active (not superseded) canonical facts on a branch whose value text,
    /// JSON value, or aliases mention `needle` (case-insensitive LIKE). Used
    /// by the character-rename report; facts that reference a character by id
    /// are unaffected by renames and deliberately not scanned.
    pub async fn list_canonical_fact_ids_mentioning(
        &self,
        project_id: &str,
        branch_id: &str,
        needle: &str,
    ) -> Result<Vec<String>> {
        let needle_lower = needle.to_lowercase();
        let facts = self
            .list_active_canonical_facts_by_project_and_branch(project_id, branch_id)
            .await?;
        Ok(facts
            .into_iter()
            .filter(|f| {
                f.value_text
                    .as_deref()
                    .is_some_and(|v| v.to_lowercase().contains(&needle_lower))
                    || f.value_json
                        .as_ref()
                        .is_some_and(|v| v.to_string().to_lowercase().contains(&needle_lower))
                    || f.aliases
                        .iter()
                        .any(|a| a.to_lowercase().contains(&needle_lower))
            })
            .map(|f| f.id)
            .collect())
    }

    /// Knowledge facts on a branch whose text mentions `needle`
    /// (case-insensitive LIKE). Used by the character-rename report: secret
    /// circles and recorded knowledge embed character names in rendered fact
    /// prose that no index covers.
    pub async fn list_knowledge_fact_ids_mentioning(
        &self,
        project_id: &str,
        branch_id: &str,
        needle: &str,
    ) -> Result<Vec<String>> {
        let needle_lower = needle.to_lowercase();
        let facts = self
            .list_knowledge_facts_by_project_and_branch(project_id, branch_id)
            .await?;
        Ok(facts
            .into_iter()
            .filter(|f| f.fact.to_lowercase().contains(&needle_lower))
            .map(|f| f.id)
            .collect())
    }

    // =========================================================================
    // Canonical fact (continuity tracking)
    // =========================================================================

    pub async fn create_canonical_fact(
        &self,
        params: CreateCanonicalFactParams,
    ) -> Result<CanonicalFact> {
        let id = mint_id("canonical_fact");
        let id_out = id.clone();
        let aliases_json = serde_json::to_string(&params.aliases)?;
        let value_json_str = match params.value_json.as_ref() {
            Some(v) => Some(serde_json::to_string(v)?),
            None => None,
        };
        let valid_from_stored: Option<StoredStoryPlacement> = params.valid_from.map(Into::into);
        let valid_from_json = match valid_from_stored.as_ref() {
            Some(p) => Some(serde_json::to_string(p)?),
            None => None,
        };
        let valid_until_stored: Option<StoredStoryPlacement> = params.valid_until.map(Into::into);
        let valid_until_json = match valid_until_stored.as_ref() {
            Some(p) => Some(serde_json::to_string(p)?),
            None => None,
        };
        let now = timestamp_to_micros(chrono::Utc::now());
        let CreateCanonicalFactParams {
            project_id,
            branch_id,
            scene_id,
            book_number,
            chapter_number,
            subject_table,
            subject_id,
            predicate,
            value_kind,
            value_text,
            value_number,
            unit,
            scope,
            legacy_untyped,
            secret,
            concealment_note,
            ..
        } = params;
        let _ = legacy_untyped; // column dropped after v029; kept in params for caller parity.
        let secret_flag = if secret { 1 } else { 0 };

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO canonical_fact (id, project_id, branch_id, scene_id, \
                     source_scene_id, book_number, chapter_number, subject_table, subject_id, \
                     predicate, value_kind, value_number, value_text, value_json, unit, aliases, \
                     scope, valid_from, valid_until, superseded_by, created_at, updated_at, \
                     secret, concealment_note) \
                     VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
                             ?15, ?16, ?17, ?18, NULL, ?19, ?19, ?20, ?21)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &branch_id,
                        &scene_id,
                        book_number,
                        chapter_number,
                        &subject_table,
                        &subject_id,
                        &predicate,
                        &value_kind,
                        value_number,
                        &value_text,
                        &value_json_str,
                        &unit,
                        &aliases_json,
                        &scope,
                        &valid_from_json,
                        &valid_until_json,
                        now,
                        secret_flag,
                        &concealment_note,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_canonical_fact(&id_out).await
    }

    pub async fn get_canonical_fact(&self, id: &str) -> Result<CanonicalFact> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql =
                    format!("SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| CanonicalFact::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("canonical_fact not found"))
    }

    /// Attach a canonical fact to the scene that dramatises it (V0038).
    /// This is the "bind later" half of registering a planned-and-pending
    /// fact without a scene. The row must already exist; validation that the
    /// fact and scene share a project/branch and that the fact is live lives
    /// in the service layer.
    pub async fn bind_canonical_fact_to_scene(
        &self,
        canonical_fact_id: &str,
        scene_id: &str,
    ) -> Result<()> {
        let canonical_fact_id = canonical_fact_id.to_string();
        let scene_id = scene_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                let n = conn.execute(
                    "UPDATE canonical_fact SET scene_id = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![&scene_id, now, &canonical_fact_id],
                )?;
                if n == 0 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// Test-only seam: clear the `secret` flag on a canonical fact row. Used by
    /// the `decide_canon_deltas` mid-apply-failure test to make a
    /// `knowledge_learned` reveal's write fail *after* pre-flight validated the
    /// fact was secret — `record_knowledge` re-checks the flag at apply time and
    /// rejects a reveal linking to a now-non-secret fact. This proves the
    /// dispatcher stops honestly and does not silently roll back the earlier
    /// applies. A plain delete is unusable here: the circle row's
    /// `secret_of_fact_id` FK would block it. Not part of the production surface.
    #[cfg(test)]
    pub async fn clear_canonical_fact_secret_for_test(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        self.inner
            .pool
            .write(move |conn| {
                conn.execute("UPDATE canonical_fact SET secret = 0 WHERE id = ?1", [&id])?;
                Ok(())
            })
            .await
    }

    /// Canonical facts about a specific subject (table+id), ordered by
    /// position in the manuscript. Used by continuity-check flows that
    /// need every claim about an entity in narrative order.
    pub async fn list_canonical_facts_by_subject(
        &self,
        project_id: &str,
        branch_id: &str,
        subject_table: &str,
        subject_id: Option<&str>,
    ) -> Result<Vec<CanonicalFact>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let subject_table = subject_table.to_string();
        let subject_id = subject_id.map(|s| s.to_string());
        self.inner
            .pool
            .read(move |conn| {
                let chain = resolve_branch_lineage_in_conn(conn, Some(&project_id), &branch_id)?;
                let (sql, has_subject) = if subject_id.is_some() {
                    (
                        format!(
                            "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact \
                             WHERE project_id = ?1 AND branch_id = ?2 \
                               AND subject_table = ?3 AND subject_id = ?4 \
                             ORDER BY book_number, chapter_number"
                        ),
                        true,
                    )
                } else {
                    (
                        format!(
                            "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact \
                             WHERE project_id = ?1 AND branch_id = ?2 \
                               AND subject_table = ?3 \
                             ORDER BY book_number, chapter_number"
                        ),
                        false,
                    )
                };
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut overridden = std::collections::HashSet::new();
                let mut out = Vec::new();
                for candidate_branch_id in &chain {
                    let rows = if has_subject {
                        stmt.query_map(
                            rusqlite::params![
                                &project_id,
                                candidate_branch_id,
                                &subject_table,
                                subject_id.as_deref().unwrap()
                            ],
                            |r| CanonicalFact::try_from(r),
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                    } else {
                        stmt.query_map(
                            rusqlite::params![&project_id, candidate_branch_id, &subject_table],
                            |r| CanonicalFact::try_from(r),
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?
                    };
                    let mut branch_keys = Vec::new();
                    for row in rows {
                        let key = (
                            row.subject_table.clone(),
                            row.subject_id.clone().unwrap_or_default(),
                            row.predicate.clone(),
                        );
                        if !overridden.contains(&key) {
                            branch_keys.push(key);
                            out.push(row);
                        }
                    }
                    overridden.extend(branch_keys);
                }
                out.sort_by(|a, b| {
                    (a.book_number, a.chapter_number, &a.created_at).cmp(&(
                        b.book_number,
                        b.chapter_number,
                        &b.created_at,
                    ))
                });
                Ok(out)
            })
            .await
    }

    /// All canonical facts for a project's active branch, ordered by
    /// position in the manuscript.
    /// Active canonical facts on the project's active branch — convenience
    /// wrapper around the branch-scoped variant.
    pub async fn list_active_canonical_facts_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<CanonicalFact>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_active_canonical_facts_by_project_and_branch(project_id, &branch_id)
            .await
    }

    /// Effective branch facts at a story cursor, including inherited values.
    pub async fn effective_facts_at(
        &self,
        project_id: &str,
        branch_id: &str,
        at: &StoryPlacement,
    ) -> Result<Vec<CanonicalFact>> {
        self.read_effective_facts(project_id, branch_id, Some(at), FactProjection::Effective)
            .await
    }

    async fn read_effective_facts(
        &self,
        project_id: &str,
        branch_id: &str,
        at: Option<&StoryPlacement>,
        projection: FactProjection,
    ) -> Result<Vec<CanonicalFact>> {
        let project_id = project_id.to_owned();
        let branch_id = branch_id.to_owned();
        let at = at.cloned();
        self.inner
            .pool
            .read(move |conn| {
                let snapshot = conn.savepoint()?;
                Ok(effective_facts_in_conn(
                    &snapshot,
                    &project_id,
                    &branch_id,
                    at.as_ref(),
                    projection,
                ))
            })
            .await?
    }

    /// Project-wide canonical facts effective at the requested position.
    pub async fn list_canonical_facts_for_project_wide(
        &self,
        project_id: &str,
        branch_id: &str,
        placement: &StoryPlacement,
    ) -> Result<Vec<CanonicalFact>> {
        Ok(self
            .effective_facts_at(project_id, branch_id, placement)
            .await?
            .into_iter()
            .filter(|fact| fact.subject_table.trim() == "project")
            .collect())
    }

    /// Canonical facts effective for the requested subjects at a story cursor.
    /// The project-wide wrapper handles project subjects.
    pub async fn list_canonical_facts_for_subjects(
        &self,
        project_id: &str,
        branch_id: &str,
        subjects: &[spindle_core::subject::Subject],
        placement: &StoryPlacement,
    ) -> Result<Vec<CanonicalFact>> {
        let pairs: std::collections::HashSet<_> = subjects
            .iter()
            .filter_map(|subject| Some((subject.table().as_str(), subject.id()?)))
            .collect();
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        Ok(self
            .effective_facts_at(project_id, branch_id, placement)
            .await?
            .into_iter()
            .filter(|fact| {
                let table = fact.subject_table.trim();
                table != "project"
                    && fact
                        .subject_id
                        .as_deref()
                        .is_some_and(|id| pairs.contains(&(table, id.trim())))
            })
            .collect())
    }

    pub async fn list_canonical_facts_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<CanonicalFact>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_canonical_facts_by_project_and_branch(project_id, &branch_id)
            .await
    }

    /// Current canonical facts for a branch. The unbounded view keeps explicit
    /// validity windows available to validators that check the whole story.
    pub async fn list_active_canonical_facts_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<CanonicalFact>> {
        self.read_effective_facts(project_id, branch_id, None, FactProjection::Effective)
            .await
    }

    /// The current projection and the distinct values that were authoritative
    /// earlier on this branch. The latter are used by global invariant checks.
    pub(crate) async fn canonical_facts_for_continuity(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<(Vec<CanonicalFact>, Vec<CanonicalFact>)> {
        let project_id = project_id.to_owned();
        let branch_id = branch_id.to_owned();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    let snapshot = conn.savepoint()?;
                    let lineage =
                        resolve_branch_lineage_in_conn(&snapshot, Some(&project_id), &branch_id)?;
                    let positions = fact_scene_positions_in_conn(&snapshot, &project_id)?;
                    let facts = load_unsuperseded_facts(&snapshot, &project_id, &lineage)?;
                    let history = effective_evolution_history(&facts, &lineage, &positions);
                    let history = history.into_iter().cloned().collect();
                    let current = select_effective_facts(facts, &lineage, &positions, None);
                    Ok((current, history))
                })())
            })
            .await?
    }

    /// Secret-link redaction follows the original fact ID. Envelope candidates
    /// also respect the branch and the reader's story placement.
    pub(crate) async fn linked_secrets_at(
        &self,
        project_id: &str,
        branch_id: &str,
        at: &StoryPlacement,
        ids: HashSet<String>,
    ) -> Result<(HashSet<String>, Vec<CanonicalFact>)> {
        if ids.is_empty() {
            return Ok((HashSet::new(), Vec::new()));
        }
        let project_id = project_id.to_owned();
        let branch_id = branch_id.to_owned();
        let at = at.clone();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    let snapshot = conn.savepoint()?;
                    let lineage =
                        resolve_branch_lineage_in_conn(&snapshot, Some(&project_id), &branch_id)?;
                    let positions = fact_scene_positions_in_conn(&snapshot, &project_id)?;
                    let sql = format!(
                        "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact
                     WHERE project_id = ?1 AND id = ?2"
                    );
                    let mut stmt = snapshot.prepare_cached(&sql)?;
                    let mut withheld = HashSet::new();
                    let mut eligible = Vec::new();
                    for id in ids {
                        let fact = stmt
                            .query_row(rusqlite::params![&project_id, &id], |row| {
                                CanonicalFact::try_from(row)
                            })
                            .optional_inner()?;
                        let Some(fact) = fact.filter(|fact| lineage.contains(&fact.branch_id))
                        else {
                            withheld.insert(id);
                            continue;
                        };
                        if !fact.secret {
                            continue;
                        }
                        withheld.insert(id);
                        if fact.superseded_by.is_none() && fact_eligible_at(&fact, &positions, &at)
                        {
                            eligible.push(fact);
                        }
                    }
                    eligible.sort_by(|a, b| a.id.cmp(&b.id));
                    Ok((withheld, eligible))
                })())
            })
            .await?
    }

    pub(crate) async fn list_canonical_facts_for_currency_audit(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<CanonicalFact>> {
        self.read_effective_facts(project_id, branch_id, None, FactProjection::CurrencyAudit)
            .await
    }

    pub async fn set_canonical_fact_legacy_untyped(
        &self,
        fact_id: &str,
        _legacy_untyped: bool,
    ) -> Result<()> {
        // legacy_untyped column was dropped in v029. The SurrealDB API
        // accepted a bool but it's a no-op against the post-v029 schema.
        // Kept for caller-parity through the migration; remove after
        // services migrate to a no-flag API.
        let _ = fact_id;
        Ok(())
    }

    pub async fn supersede_canonical_fact(
        &self,
        old_fact_id: &str,
        new_fact_id: &str,
    ) -> Result<()> {
        let old_fact_id = old_fact_id.to_string();
        let new_fact_id = new_fact_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "UPDATE canonical_fact SET superseded_by = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![&new_fact_id, now, &old_fact_id],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn list_canonical_facts_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<CanonicalFact>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let chain = resolve_branch_lineage_in_conn(conn, Some(&project_id), &branch_id)?;
                let sql = format!(
                    "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY book_number, chapter_number"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut overridden = std::collections::HashSet::new();
                let mut out = Vec::new();
                for candidate_branch_id in &chain {
                    let rows = stmt
                        .query_map(rusqlite::params![&project_id, candidate_branch_id], |r| {
                            CanonicalFact::try_from(r)
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let mut branch_keys = Vec::new();
                    for row in rows {
                        let key = (
                            row.subject_table.clone(),
                            row.subject_id.clone().unwrap_or_default(),
                            row.predicate.clone(),
                        );
                        if !overridden.contains(&key) {
                            branch_keys.push(key);
                            out.push(row);
                        }
                    }
                    overridden.extend(branch_keys);
                }
                out.sort_by(|a, b| {
                    (a.book_number, a.chapter_number, &a.created_at).cmp(&(
                        b.book_number,
                        b.chapter_number,
                        &b.created_at,
                    ))
                });
                Ok(out)
            })
            .await
    }

    // =========================================================================
    // Knowledge facts + knows edges
    // =========================================================================

    pub async fn upsert_knowledge_fact(
        &self,
        params: UpsertKnowledgeFactParams,
    ) -> Result<KnowledgeFact> {
        let id = mint_id("knowledge_fact");
        let id_out = id.clone();
        let learned_at_stored: Option<StoredStoryPlacement> = params.learned_at.map(Into::into);
        let learned_at_json = match learned_at_stored.as_ref() {
            Some(p) => Some(serde_json::to_string(p)?),
            None => None,
        };
        let tags_json = serde_json::to_string(&params.tags)?;
        let now = timestamp_to_micros(chrono::Utc::now());
        let reader_visible = if params.reader_visible { 1 } else { 0 };
        let UpsertKnowledgeFactParams {
            project_id,
            branch_id,
            character_id,
            fact,
            normalized_fact,
            source_summary,
            confidence,
            source_import_session_id,
            secret_of_fact_id,
            ..
        } = params;

        self.inner
            .pool
            .write({
                let project_id = project_id.clone();
                let branch_id = branch_id.clone();
                let character_id = character_id.clone();
                let normalized_fact = normalized_fact.clone();
                move |conn| {
                    let tx = conn.savepoint()?;
                    tx.execute(
                        "DELETE FROM knowledge_fact \
                         WHERE project_id = ?1 AND branch_id = ?2 AND character_id = ?3 \
                           AND normalized_fact = ?4",
                        rusqlite::params![&project_id, &branch_id, &character_id, &normalized_fact],
                    )?;
                    tx.execute(
                        "INSERT INTO knowledge_fact (id, project_id, branch_id, character_id, \
                         fact, normalized_fact, source_summary, learned_at, confidence, tags, \
                         reader_visible, source_import_session_id, created_at, updated_at, \
                         secret_of_fact_id) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13, ?14)",
                        rusqlite::params![
                            &id,
                            &project_id,
                            &branch_id,
                            &character_id,
                            &fact,
                            &normalized_fact,
                            &source_summary,
                            &learned_at_json,
                            confidence,
                            &tags_json,
                            reader_visible,
                            &source_import_session_id,
                            now,
                            &secret_of_fact_id,
                        ],
                    )?;
                    tx.commit()?;
                    Ok(())
                }
            })
            .await?;
        self.get_knowledge_fact(&id_out).await
    }

    /// Secret-knowledge gating (design §2.1, declaration path): link a single
    /// holder into a secret fact's circle of trust.
    ///
    /// Upsert semantics chosen for the holder-row collision the design calls
    /// out: the unique index on `(project, branch, character, normalized_fact)`
    /// means a holder may already carry a knowledge row for the same rendered
    /// fact text. Rather than DELETE+re-INSERT (which would clobber a
    /// pre-existing `learned_at`, `tags`, or `reader_visible`), when a matching
    /// row exists we *UPDATE only its `secret_of_fact_id`* (and touch
    /// `updated_at`), preserving every other field. When no row exists we
    /// INSERT a fresh one with `learned_at = None` (known from the start) and
    /// `reader_visible = true` (dramatic-irony default per design §2.5).
    ///
    /// Returns the linked knowledge_fact.
    pub async fn link_secret_holder(
        &self,
        params: LinkSecretHolderParams,
    ) -> Result<KnowledgeFact> {
        let LinkSecretHolderParams {
            project_id,
            branch_id,
            character_id,
            fact_text,
            normalized_fact,
            source_summary,
            secret_of_fact_id,
        } = params;
        let now = timestamp_to_micros(chrono::Utc::now());
        let tags_json = serde_json::to_string::<Vec<String>>(&Vec::new())?;

        let linked_id = self
            .inner
            .pool
            .write(move |conn| {
                let existing_id: Option<String> = conn
                    .query_row(
                        "SELECT id FROM knowledge_fact \
                         WHERE project_id = ?1 AND branch_id = ?2 AND character_id = ?3 \
                           AND normalized_fact = ?4",
                        rusqlite::params![&project_id, &branch_id, &character_id, &normalized_fact],
                        |r| r.get::<_, String>(0),
                    )
                    .optional_inner()?;

                match existing_id {
                    Some(id) => {
                        // Collision: link the existing row without disturbing
                        // its learned_at / tags / reader_visible.
                        conn.execute(
                            "UPDATE knowledge_fact \
                             SET secret_of_fact_id = ?1, updated_at = ?2 WHERE id = ?3",
                            rusqlite::params![&secret_of_fact_id, now, &id],
                        )?;
                        Ok(id)
                    }
                    None => {
                        let id = mint_id_local("knowledge_fact");
                        conn.execute(
                            "INSERT INTO knowledge_fact (id, project_id, branch_id, character_id, \
                             fact, normalized_fact, source_summary, learned_at, confidence, tags, \
                             reader_visible, source_import_session_id, created_at, updated_at, \
                             secret_of_fact_id) \
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, 1, NULL, ?9, ?9, \
                                     ?10)",
                            rusqlite::params![
                                &id,
                                &project_id,
                                &branch_id,
                                &character_id,
                                &fact_text,
                                &normalized_fact,
                                &source_summary,
                                &tags_json,
                                now,
                                &secret_of_fact_id,
                            ],
                        )?;
                        Ok(id)
                    }
                }
            })
            .await?;
        self.get_knowledge_fact(&linked_id).await
    }

    /// Secret-knowledge gating (design §2.1): the derived circle of trust for a
    /// secret fact — every character with a knowledge_fact row linked to it,
    /// paired with the story index at which they entered the circle
    /// (`learned_at`; `None` = known from the start / always in the circle).
    /// Feeds the pure `resolve_secret_visibility` resolver.
    pub async fn secret_circle_members(
        &self,
        project_id: &str,
        branch_id: &str,
        fact_id: &str,
    ) -> Result<Vec<(String, Option<StoredStoryPlacement>)>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let fact_id = fact_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let chain = resolve_branch_lineage_in_conn(conn, Some(&project_id), &branch_id)?;
                let mut stmt = conn.prepare_cached(
                    "SELECT character_id, learned_at FROM knowledge_fact \
                     WHERE project_id = ?1 AND branch_id = ?2 AND secret_of_fact_id = ?3",
                )?;
                let mut seen = std::collections::HashSet::new();
                let mut out = Vec::new();
                for candidate_branch_id in &chain {
                    let rows = stmt
                        .query_map(
                            rusqlite::params![&project_id, candidate_branch_id, &fact_id],
                            |r| {
                                let character_id: String = r.get(0)?;
                                let learned_at: Option<StoredStoryPlacement> =
                                    crate::sqlite::row::opt_json(r, 1)?;
                                Ok((character_id, learned_at))
                            },
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    for (character_id, learned_at) in rows {
                        if seen.insert(character_id.clone()) {
                            out.push((character_id, learned_at));
                        }
                    }
                }
                Ok(out)
            })
            .await
    }

    pub async fn get_knowledge_fact(&self, id: &str) -> Result<KnowledgeFact> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql =
                    format!("SELECT {KNOWLEDGE_FACT_COLUMNS} FROM knowledge_fact WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| KnowledgeFact::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("knowledge_fact not found"))
    }

    pub async fn upsert_knows(&self, params: UpsertKnowsParams) -> Result<Knows> {
        let learned_at_stored: Option<StoredStoryPlacement> = params.learned_at.map(Into::into);
        let learned_at_json = match learned_at_stored.as_ref() {
            Some(p) => Some(serde_json::to_string(p)?),
            None => None,
        };
        let now = timestamp_to_micros(chrono::Utc::now());
        let reader_visible = if params.reader_visible { 1 } else { 0 };
        let UpsertKnowsParams {
            project_id,
            branch_id,
            character_id,
            knowledge_fact_id,
            source_summary,
            confidence,
            source_import_session_id,
            ..
        } = params;

        self.inner
            .pool
            .write({
                let project_id = project_id.clone();
                let branch_id = branch_id.clone();
                let character_id = character_id.clone();
                let knowledge_fact_id = knowledge_fact_id.clone();
                move |conn| {
                    conn.execute(
                        "INSERT INTO knows (in_id, out_id, project_id, branch_id, source_summary, \
                         learned_at, confidence, reader_visible, source_import_session_id, \
                         created_at, updated_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10) \
                         ON CONFLICT (branch_id, in_id, out_id) DO UPDATE SET \
                             source_summary = excluded.source_summary, \
                             learned_at = excluded.learned_at, \
                             confidence = excluded.confidence, \
                             reader_visible = excluded.reader_visible, \
                             source_import_session_id = excluded.source_import_session_id, \
                             updated_at = excluded.updated_at",
                        rusqlite::params![
                            &character_id,
                            &knowledge_fact_id,
                            &project_id,
                            &branch_id,
                            &source_summary,
                            &learned_at_json,
                            confidence,
                            reader_visible,
                            &source_import_session_id,
                            now,
                        ],
                    )?;
                    Ok(())
                }
            })
            .await?;
        self.get_knows(&branch_id, &character_id, &knowledge_fact_id)
            .await
    }

    pub async fn get_knows(
        &self,
        branch_id: &str,
        character_id: &str,
        knowledge_fact_id: &str,
    ) -> Result<Knows> {
        let branch_id = branch_id.to_string();
        let character_id = character_id.to_string();
        let knowledge_fact_id = knowledge_fact_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {KNOWS_COLUMNS} FROM knows \
                     WHERE branch_id = ?1 AND in_id = ?2 AND out_id = ?3"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row(
                    rusqlite::params![&branch_id, &character_id, &knowledge_fact_id],
                    |r| Knows::try_from(r),
                )
                .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("knows edge not found"))
    }

    /// List every knowledge_fact row attached to a project, across
    /// branches. Mirrors the existing `_by_project_and_branch` variant; the
    /// import-hydration pass uses the broader view when seeding canon.
    pub async fn list_knowledge_facts_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<KnowledgeFact>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {KNOWLEDGE_FACT_COLUMNS} FROM knowledge_fact \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| KnowledgeFact::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    // =========================================================================
    // Future knowledge
    // =========================================================================

    pub async fn create_future_knowledge(
        &self,
        input: &CreateFutureKnowledgeInput,
    ) -> Result<FutureKnowledge> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_future_knowledge_on_branch(&branch_id, input)
            .await
    }

    pub(crate) async fn create_future_knowledge_on_branch(
        &self,
        branch_id: &str,
        input: &CreateFutureKnowledgeInput,
    ) -> Result<FutureKnowledge> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("future_knowledge");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let character_id = input.character_id.clone();
        let summary = input.knowledge_summary.clone();
        let source = input.source.clone();
        let learned_at: StoredStoryPlacement = input.learned_at.clone().into();
        let learned_at_json = serde_json::to_string(&learned_at)?;
        let expires_at_stored: Option<StoredStoryPlacement> =
            input.expires_at.clone().map(Into::into);
        let expires_json = match expires_at_stored.as_ref() {
            Some(p) => Some(serde_json::to_string(p)?),
            None => None,
        };
        let notes_json = serde_json::to_string(&input.notes)?;
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO future_knowledge (id, project_id, branch_id, character_id, \
                     knowledge_summary, source, learned_at, expires_at, notes, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10)",
                    rusqlite::params![
                        &id, &project_id, &branch_id, &character_id, &summary, &source,
                        &learned_at_json, &expires_json, &notes_json, now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_future_knowledge(&id_out).await
    }

    pub async fn get_future_knowledge(&self, id: &str) -> Result<FutureKnowledge> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {FUTURE_KNOWLEDGE_COLUMNS} FROM future_knowledge WHERE id = ?1"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| FutureKnowledge::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("future_knowledge not found"))
    }

    pub async fn list_future_knowledge_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<FutureKnowledge>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_future_knowledge_by_project_and_branch(project_id, &branch_id)
            .await
    }

    /// Explicit-branch variant for the Phase-4 retcon scanner, which resolves
    /// along the branch parent chain up to `main`.
    pub async fn list_future_knowledge_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<FutureKnowledge>> {
        list_branch_scoped(
            &self.inner.pool,
            FUTURE_KNOWLEDGE_COLUMNS,
            "future_knowledge",
            "character_id, created_at",
            project_id,
            branch_id,
            |r| FutureKnowledge::try_from(r),
            |f| (f.character_id.clone(), f.knowledge_summary.clone()),
        )
        .await
    }

    /// List every knowledge_fact row on a branch (inheriting from ancestor
    /// branches along `parent_branch_id`), ordered by created_at.
    pub async fn list_knowledge_facts_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<KnowledgeFact>> {
        let mut facts = list_branch_scoped(
            &self.inner.pool,
            KNOWLEDGE_FACT_COLUMNS,
            "knowledge_fact",
            "created_at",
            project_id,
            branch_id,
            |r| KnowledgeFact::try_from(r),
            |f| (f.character_id.clone(), f.normalized_fact.clone()),
        )
        .await?;
        facts.sort_by_key(|a| a.created_at);
        Ok(facts)
    }

    pub async fn list_all_future_knowledge(
        &self,
        project_id: &str,
    ) -> Result<Vec<FutureKnowledge>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {FUTURE_KNOWLEDGE_COLUMNS} FROM future_knowledge \
                     WHERE project_id = ?1 ORDER BY character_id, created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| FutureKnowledge::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_canonical_facts(&self, project_id: &str) -> Result<Vec<CanonicalFact>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {CANONICAL_FACT_COLUMNS} FROM canonical_fact \
                     WHERE project_id = ?1 \
                     ORDER BY branch_id, book_number, chapter_number, created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| CanonicalFact::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_knows(&self, project_id: &str) -> Result<Vec<Knows>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {KNOWS_COLUMNS} FROM knows \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| Knows::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
}
