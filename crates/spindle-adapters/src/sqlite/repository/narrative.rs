use super::canon_backfill::{PROMISE_SNAPSHOT_ORDER, promise_snapshot_position};
use super::canon_policy::{
    PromiseMirrorCorrection, legacy_claim, legacy_snapshot_claim,
    mirror_legacy_claims_with_promise_predecessor,
};
use super::*;
use crate::sqlite::records::canonical_promise_status;
use chrono::SubsecRound;
use spindle_core::canon::*;
use spindle_core::models::PromiseStatusEvent;

pub(super) fn visit_narrative_promises_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    visit: impl FnMut(ScopedNarrativePromise, bool),
) -> rusqlite::Result<()> {
    let sql = format!(
        "SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise
         WHERE project_id = ?1 AND branch_id = ?2 ORDER BY created_at"
    );
    let lineage = resolve_branch_lineage_in_conn(conn, Some(project_id), branch_id)?;
    visit_branch_scoped_in_conn(
        conn,
        &sql,
        project_id,
        branch_id,
        |row| scope_promise_history(conn, &lineage, NarrativePromise::try_from(row)?),
        |scoped| {
            (
                scoped.promise.promise_type.clone(),
                scoped.promise.description.clone(),
            )
        },
        visit,
    )
}

#[derive(serde::Serialize)]
pub(crate) struct ScopedNarrativePromise {
    pub(crate) promise: NarrativePromise,
    /// The earliest unresolved legacy event without enough evidence to name its branch.
    pub(crate) unknown_legacy_scope_from: Option<i64>,
}

impl ScopedNarrativePromise {
    /// A missing legacy source is insufficient to reestablish the initial status.
    /// A visible dated decision can still establish status at the cursor.
    pub(crate) fn status_at(&self, cursor: i64) -> Option<&str> {
        self.status_evidence_at(cursor).map(|(status, _)| status)
    }

    /// The dated event establishing the effective status, if any. The
    /// initial plant can be known without a later journal entry.
    pub(crate) fn status_evidence_at(&self, cursor: i64) -> Option<(&str, Option<&str>)> {
        let (status, event) = self.promise.recorded_status_at(cursor);
        match event {
            Some(event) if event.at.is_none() => None,
            None if self
                .unknown_legacy_scope_from
                .is_some_and(|from| from <= cursor) =>
            {
                None
            }
            _ => status.map(|status| (status, event.map(|decision| decision.id.as_str()))),
        }
    }
}

/// Resolve the authoring branch even for journal entries predating explicit scope.
pub(super) fn promise_event_branch(
    conn: &rusqlite::Connection,
    promise: &NarrativePromise,
    event: &PromiseStatusEvent,
) -> rusqlite::Result<Option<String>> {
    journal_author(
        conn,
        &promise.project_id,
        &promise.branch_id,
        &promise.id,
        event,
    )
}

/// Use the same ownership evidence for visibility, backfill and rewind.
/// A 0.4.5 decision can outlive its source scene during independent rewinds.
pub(super) fn journal_author(
    conn: &rusqlite::Connection,
    project_id: &str,
    owner: &str,
    promise_id: &str,
    event: &PromiseStatusEvent,
) -> rusqlite::Result<Option<String>> {
    if let Some(branch) = &event.source_branch_id {
        return Ok(Some(branch.clone()));
    }
    let Some(scene) = &event.source_scene_id else {
        return Ok(Some(owner.to_owned()));
    };
    if let Some(branch) = conn
        .prepare_cached("SELECT branch_id FROM scene WHERE id = ?1 AND project_id = ?2")?
        .query_row([scene, project_id], |row| row.get(0))
        .optional_inner()?
    {
        return Ok(Some(branch));
    }

    // A source map can establish who wrote this exact event. It cannot
    // establish that a payoff's prose exists, or authorize a changed entry.
    let key = format!("{promise_id}:journal-event:{}", event.id);
    let mut stmt = conn.prepare_cached(
        "SELECT mapping.branch_id, mapping.raw_snapshot
         FROM canon_source_map AS mapping
         WHERE mapping.project_id = ?1 AND mapping.source_table = 'narrative_promise'
           AND mapping.legacy_primary_key = ?2 AND mapping.status = 'mapped'
           AND EXISTS (
               SELECT 1 FROM json_each(mapping.event_ids) AS linked
               JOIN canon_event AS proof ON proof.id = linked.value
               WHERE proof.project_id = mapping.project_id AND proof.branch_id = mapping.branch_id
                 AND proof.decision_id = mapping.decision_id AND proof.subject_id = ?3
                 AND proof.predicate = 'promise'
           )",
    )?;
    let mut rows = stmt.query([project_id, &key, promise_id])?;
    let Ok(expected) = serde_json::to_value(event) else {
        return Ok(None);
    };
    let mut author = None;
    while let Some(row) = rows.next()? {
        let raw: String = row.get(1)?;
        let Ok((_, mapped)) = serde_json::from_str::<(u32, PromiseStatusEvent)>(&raw) else {
            continue;
        };
        let Ok(original) = serde_json::to_value(&mapped) else {
            continue;
        };
        if expected != original {
            continue;
        }
        let branch: String = row.get(0)?;
        if author.as_ref().is_some_and(|prior| prior != &branch) {
            return Ok(None);
        }
        author = Some(branch);
    }
    Ok(author)
}

pub(super) fn promise_event_origin(id: &str) -> &str {
    id.split_once("@promoted:").map_or(id, |(origin, _)| origin)
}

/// Return the branch view of an audit journal shared by an inherited promise.
pub(super) fn scope_promise_history(
    conn: &rusqlite::Connection,
    lineage: &[String],
    mut promise: NarrativePromise,
) -> rusqlite::Result<ScopedNarrativePromise> {
    let initial = promise.initial_status().to_owned();
    let mut visible = Vec::with_capacity(promise.status_history.len());
    let mut unresolved = Vec::new();
    let mut originals = std::collections::HashMap::new();
    for event in std::mem::take(&mut promise.status_history) {
        let Some(branch) = promise_event_branch(conn, &promise, &event)? else {
            unresolved.push(event);
            continue;
        };
        if let Some(depth) = lineage.iter().position(|id| *id == branch) {
            let origin = promise_event_origin(&event.id).to_owned();
            let best = originals
                .entry(origin)
                .or_insert_with(|| (depth, event.id.clone()));
            if depth < best.0 {
                *best = (depth, event.id.clone());
            }
            visible.push(event);
        }
    }
    visible.retain(|event| originals[promise_event_origin(&event.id)].1 == event.id);
    for event in &mut visible {
        if let Some(prior) = event.replaces_event_id.as_mut()
            && let Some((_, visible_id)) = originals.get(promise_event_origin(prior))
        {
            prior.clone_from(visible_id);
        }
    }
    let unknown_legacy_scope_from = if unresolved.is_empty() {
        None
    } else {
        use crate::format::{SCENE_RADIX, story_index};
        let replaced: std::collections::HashSet<_> = visible
            .iter()
            .filter_map(|event| event.replaces_event_id.as_deref())
            .collect();
        unresolved
            .iter()
            .filter(|event| !replaced.contains(event.id.as_str()))
            .map(|event| {
                event.at.as_ref().map_or(i64::MIN, |at| {
                    story_index(
                        at.book_number,
                        at.chapter_number,
                        at.scene_order.unwrap_or((SCENE_RADIX - 1) as i32),
                    )
                })
            })
            .min()
    };
    if let Some(first) = visible.first_mut() {
        first.previous_status.clone_from(&initial);
    }
    promise.status_history = visible;
    promise.status = promise
        .recorded_status_at(i64::MAX)
        .0
        .map_or(initial, str::to_owned);
    Ok(ScopedNarrativePromise {
        promise,
        unknown_legacy_scope_from,
    })
}

pub(super) fn mirror_promise_status_in_tx(
    tx: &rusqlite::Connection,
    journal: &NarrativePromise,
    scoped: &NarrativePromise,
    event: &PromiseStatusEvent,
    scene_id: Option<&str>,
    correction: PromiseMirrorCorrection,
) -> Result<Option<RecordCanonPolicyOutputV1>> {
    if !super::canon_cutover::canon_cutover_mode_in_conn(tx, &journal.project_id)?.mirrors_writes()
    {
        return Ok(None);
    }
    let branch_id = event
        .source_branch_id
        .as_deref()
        .context("promise journal authoring branch missing")?;
    let status = canonical_promise_status(&event.status);
    let operation = match status.trim().to_ascii_lowercase().as_str() {
        "plant" | "planted" => PromiseOperation::Plant,
        "paid_off" => PromiseOperation::Payoff,
        "abandoned" => PromiseOperation::Abandon,
        _ => PromiseOperation::Reinforce,
    };
    let revision_id = format!("legacy:{}", event.id);
    let mut placement = event.at.clone().unwrap_or(StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: None,
        note: None,
    });
    // Only the canon placement uses the chapter-end slot. The snapshot still
    // contains the author's original journal placement, including undated entries.
    if let Some(position) = super::canon_backfill::promise_journal_position(event) {
        placement.scene_order = Some(position.scene_order);
    }
    let order =
        super::canon_backfill::promise_journal_mirror_order(tx, journal, branch_id, &event.id)?;
    let claim = legacy_claim(
        &scoped.project_id,
        branch_id,
        &revision_id,
        scene_id,
        &placement,
        resolved_entity(&scoped.id),
        ClaimAssertion::Promise {
            operation,
            thread: resolved_entity(&scoped.id),
        },
        Some(order),
        1,
    );
    let snapshot_placement =
        promise_snapshot_position(scoped).map_or(placement, CanonPositionV1::to_placement);
    let snapshot = legacy_snapshot_claim(
        &scoped.project_id,
        branch_id,
        &revision_id,
        scene_id,
        &snapshot_placement,
        &scoped.id,
        "legacy.narrative_promise".to_string(),
        scoped,
        Some(PROMISE_SNAPSHOT_ORDER),
        0,
    )?;
    mirror_legacy_claims_with_promise_predecessor(
        tx,
        &scoped.project_id,
        branch_id,
        &revision_id,
        scene_id,
        vec![snapshot, claim],
        correction,
    )
}

impl Repository {
    pub async fn create_plot_line(&self, input: &CreatePlotLineInput) -> Result<PlotLine> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_plot_line_on_branch(&branch_id, input).await
    }

    pub(crate) async fn create_plot_line_on_branch(
        &self,
        branch_id: &str,
        input: &CreatePlotLineInput,
    ) -> Result<PlotLine> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("plot_line");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let name = input.name.clone();
        let normalized = normalize_name(&input.name);
        let plot_type = input.plot_type.clone();
        let summary = input.summary.clone();
        let status = input
            .status
            .clone()
            .unwrap_or_else(|| "planted".to_string());
        let convergence_points: Vec<StoredStoryPlacement> = input
            .convergence_points
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let convergence_json =
            serde_json::to_string(&convergence_points).context("serializing convergence_points")?;
        let connected_conflict_json = serde_json::to_string(&input.connected_conflict_ids)
            .context("serializing connected_conflict_ids")?;
        let connected_theme_json = serde_json::to_string(&input.connected_theme_ids)
            .context("serializing connected_theme_ids")?;
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO plot_line (id, project_id, branch_id, name, normalized_name, \
                     plot_type, summary, status, convergence_points, notes, archived_at, \
                     created_at, updated_at, connected_conflict_ids, connected_theme_ids) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL, NULL, ?10, ?10, ?11, ?12)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &branch_id,
                        &name,
                        &normalized,
                        &plot_type,
                        &summary,
                        &status,
                        &convergence_json,
                        now,
                        &connected_conflict_json,
                        &connected_theme_json,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_plot_line(&id_out).await
    }

    pub async fn get_plot_line(&self, id: &str) -> Result<PlotLine> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {PLOT_LINE_COLUMNS} FROM plot_line WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| PlotLine::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("plot_line not found"))
    }

    pub async fn create_conflict(&self, input: &CreateConflictInput) -> Result<Conflict> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_conflict_on_branch(&branch_id, input).await
    }

    pub(crate) async fn create_conflict_on_branch(
        &self,
        branch_id: &str,
        input: &CreateConflictInput,
    ) -> Result<Conflict> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("conflict");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let name = input.name.clone();
        let normalized = normalize_name(&input.name);
        let conflict_type = input.conflict_type.clone();
        let stakes = input.stakes.clone();
        let escalation_stages_json = serde_json::to_string(&input.escalation_stages)
            .context("serializing escalation_stages")?;
        let try_fail_cycles: Vec<StoredTryFailCycleStep> = input
            .try_fail_cycles
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let try_fail_json =
            serde_json::to_string(&try_fail_cycles).context("serializing try_fail_cycles")?;
        let stated_consequences: Vec<StoredStatedConsequence> = input
            .stated_consequences
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let consequences_json = serde_json::to_string(&stated_consequences)
            .context("serializing stated_consequences")?;
        let expected_total_cycles = input.expected_total_cycles;
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO conflict (id, project_id, branch_id, name, normalized_name, \
                     conflict_type, stakes, escalation_stages, expected_total_cycles, \
                     try_fail_cycles, stated_consequences, resolution_summary, notes, \
                     archived_at, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, NULL, NULL, NULL, ?12, ?12)",
                    rusqlite::params![
                        &id, &project_id, &branch_id, &name, &normalized,
                        &conflict_type, &stakes, &escalation_stages_json,
                        expected_total_cycles, &try_fail_json, &consequences_json, now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_conflict(&id_out).await
    }

    pub async fn get_conflict(&self, id: &str) -> Result<Conflict> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {CONFLICT_COLUMNS} FROM conflict WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| Conflict::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("conflict not found"))
    }

    pub async fn create_theme(&self, input: &CreateThemeInput) -> Result<Theme> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_theme_on_branch(&branch_id, input).await
    }

    pub(crate) async fn create_theme_on_branch(
        &self,
        branch_id: &str,
        input: &CreateThemeInput,
    ) -> Result<Theme> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("theme");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let theme_statement = input.theme_statement.clone();
        let thesis_antithesis = input.thesis_antithesis.clone();
        let introduction_point: Option<StoredStoryPlacement> =
            input.introduction_point.clone().map(Into::into);
        let resolution_point: Option<StoredStoryPlacement> =
            input.resolution_point.clone().map(Into::into);
        let introduction_json = match introduction_point.as_ref() {
            Some(p) => Some(serde_json::to_string(p).context("serializing introduction_point")?),
            None => None,
        };
        let resolution_json = match resolution_point.as_ref() {
            Some(p) => Some(serde_json::to_string(p).context("serializing resolution_point")?),
            None => None,
        };
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO theme (id, project_id, branch_id, theme_statement, \
                     thesis_antithesis, introduction_point, resolution_point, notes, \
                     archived_at, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, NULL, ?8, ?8)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &branch_id,
                        &theme_statement,
                        &thesis_antithesis,
                        &introduction_json,
                        &resolution_json,
                        now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_theme(&id_out).await
    }

    pub async fn get_theme(&self, id: &str) -> Result<Theme> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {THEME_COLUMNS} FROM theme WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| Theme::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("theme not found"))
    }

    pub async fn create_motif(&self, input: &CreateMotifInput) -> Result<Motif> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_motif_on_branch(&branch_id, input).await
    }

    pub(crate) async fn create_motif_on_branch(
        &self,
        branch_id: &str,
        input: &CreateMotifInput,
    ) -> Result<Motif> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("motif");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let name = input.name.clone();
        let normalized = normalize_name(&input.name);
        let description = input.description.clone();
        let max_uses_per_chapter = input.max_uses_per_chapter;
        let connected_theme_json = serde_json::to_string(&input.connected_theme_ids)
            .context("serializing connected_theme_ids")?;
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO motif (id, project_id, branch_id, name, normalized_name, \
                     description, max_uses_per_chapter, connected_theme_ids, notes, \
                     archived_at, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, NULL, NULL, ?9, ?9)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &branch_id,
                        &name,
                        &normalized,
                        &description,
                        max_uses_per_chapter,
                        &connected_theme_json,
                        now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_motif(&id_out).await
    }

    pub async fn get_motif(&self, id: &str) -> Result<Motif> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {MOTIF_COLUMNS} FROM motif WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| Motif::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("motif not found"))
    }

    pub async fn create_narrative_promise(
        &self,
        input: &CreateNarrativePromiseInput,
    ) -> Result<NarrativePromise> {
        let branch_id = self.active_branch_id(&input.project_id).await?;
        self.create_narrative_promise_on_branch(&branch_id, input)
            .await
    }

    pub(crate) async fn create_narrative_promise_on_branch(
        &self,
        branch_id: &str,
        input: &CreateNarrativePromiseInput,
    ) -> Result<NarrativePromise> {
        let branch_id = branch_id.to_owned();
        let id = mint_id("narrative_promise");
        let id_out = id.clone();
        let project_id = input.project_id.clone();
        let promise_type = input.promise_type.clone();
        let description = input.description.clone();
        let planted_at: StoredStoryPlacement = input.planted_at.clone().into();
        let planted_json = serde_json::to_string(&planted_at).context("serializing planted_at")?;
        let planned_payoff: Option<StoredStoryPlacement> =
            input.planned_payoff.clone().map(Into::into);
        let payoff_json = match planned_payoff.as_ref() {
            Some(p) => Some(serde_json::to_string(p).context("serializing planned_payoff")?),
            None => None,
        };
        let notes_json = serde_json::to_string(&input.notes).context("serializing notes")?;
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO narrative_promise (id, project_id, branch_id, promise_type, \
                     description, status, planted_at, planned_payoff, notes, archived_at, \
                     created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, 'planted', ?6, ?7, ?8, NULL, ?9, ?9)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &branch_id,
                        &promise_type,
                        &description,
                        &planted_json,
                        &payoff_json,
                        &notes_json,
                        now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_narrative_promise(&id_out).await
    }

    pub async fn get_narrative_promise(&self, id: &str) -> Result<NarrativePromise> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise WHERE id = ?1"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| NarrativePromise::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("narrative_promise not found"))
    }

    pub async fn list_plot_lines_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<PlotLine>> {
        list_branch_scoped(
            &self.inner.pool,
            PLOT_LINE_COLUMNS,
            "plot_line",
            "normalized_name",
            project_id,
            branch_id,
            |r| PlotLine::try_from(r),
            |p| p.normalized_name.clone(),
        )
        .await
    }

    pub async fn list_conflicts_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<Conflict>> {
        list_branch_scoped(
            &self.inner.pool,
            CONFLICT_COLUMNS,
            "conflict",
            "normalized_name",
            project_id,
            branch_id,
            |r| Conflict::try_from(r),
            |c| c.normalized_name.clone(),
        )
        .await
    }

    pub async fn list_themes_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<Theme>> {
        list_branch_scoped(
            &self.inner.pool,
            THEME_COLUMNS,
            "theme",
            "created_at",
            project_id,
            branch_id,
            |r| Theme::try_from(r),
            |t| t.theme_statement.clone(),
        )
        .await
    }

    pub async fn list_motifs_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<Motif>> {
        list_branch_scoped(
            &self.inner.pool,
            MOTIF_COLUMNS,
            "motif",
            "normalized_name",
            project_id,
            branch_id,
            |r| Motif::try_from(r),
            |m| m.normalized_name.clone(),
        )
        .await
    }

    pub async fn update_promise_status(
        &self,
        input: &spindle_core::models::UpdatePromiseStatusInput,
    ) -> Result<()> {
        self.update_promise_status_and_read(input).await.map(drop)
    }

    pub(crate) async fn update_promise_status_and_read(
        &self,
        input: &spindle_core::models::UpdatePromiseStatusInput,
    ) -> Result<String> {
        self.update_promise_status_with_source(input, None).await
    }

    pub(crate) async fn update_promise_status_for_mined_scene(
        &self,
        input: &spindle_core::models::UpdatePromiseStatusInput,
        branch_id: &str,
    ) -> Result<()> {
        self.update_promise_status_with_source(input, Some(branch_id))
            .await
            .map(drop)
    }

    async fn update_promise_status_with_source(
        &self,
        input: &spindle_core::models::UpdatePromiseStatusInput,
        mined_branch_id: Option<&str>,
    ) -> Result<String> {
        use crate::format::{CHAPTER_RADIX, SCENE_RADIX, story_index, story_index_from_placement};
        anyhow::ensure!(
            !input.status.trim().is_empty(),
            "promise status must not be empty"
        );
        let input = input.clone();
        let mined_branch_id = mined_branch_id.map(str::to_owned);
        self.inner
            .pool
            .write(move |conn| {
                Ok((|| -> Result<String> {
                    let tx = conn.savepoint()?;
                    let mut promise = tx.query_row(
                        &format!("SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise WHERE id = ?1"),
                        [&input.narrative_promise_id], |row| NarrativePromise::try_from(row))?;
                    let mut at = input.at;
                    let mut source_scene_id = input.source_scene_id.clone();
                    let status = canonical_promise_status(&input.status).to_owned();
                    let source_branch_id = if let Some(scene_id) = &input.source_scene_id {
                        let scene = if let Some(branch_id) = &mined_branch_id {
                            let scope = super::canon::mining::MiningScope::load(&tx, &promise.project_id, scene_id)?;
                            anyhow::ensure!(scope.branch_id == *branch_id && promise.branch_id == *branch_id,
                                "promise evidence must be visible on the proposal's branch");
                            scope.scene
                        } else {
                            let scene = tx.query_row(&format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1"),
                                [scene_id], |row| Scene::try_from(row))?;
                            anyhow::ensure!(scene.project_id == promise.project_id,
                                "promise evidence must belong to the same project and branch");
                            scene
                        };
                        if let Some(at) = &at {
                            anyhow::ensure!(at.book_number == scene.book_number && at.chapter_number == scene.chapter_number
                                && at.scene_order.is_none_or(|order| order == scene.scene_order),
                                "promise placement must match its evidence scene");
                        }
                        at = Some(StoryPlacement { book_number: scene.book_number, chapter_number: scene.chapter_number,
                            scene_order: Some(scene.scene_order), note: at.and_then(|p| p.note) });
                        if let Some(branch_id) = mined_branch_id {
                            branch_id
                        } else {
                            resolve_effective_scene_branch_in_conn(&tx, &promise.project_id, &scene.branch_id)?
                        }
                    } else {
                        let branch_id = resolve_effective_scene_branch_in_conn(
                            &tx, &promise.project_id, &promise.branch_id,
                        )?;
                        if status == "paid_off"
                            && let Some(at) = &at
                            && let Some(order) = at.scene_order
                        {
                            source_scene_id = tx
                                .query_row(
                                    "SELECT id FROM scene WHERE project_id = ?1 AND branch_id = ?2
                                     AND book_number = ?3 AND chapter_number = ?4 AND scene_order = ?5",
                                    rusqlite::params![promise.project_id, branch_id, at.book_number, at.chapter_number, order],
                                    |row| row.get(0),
                                )
                                .optional_inner()?;
                        }
                        branch_id
                    };
                    let lineage = resolve_branch_lineage_in_conn(&tx, Some(&promise.project_id), &source_branch_id)?;
                    anyhow::ensure!(lineage.contains(&promise.branch_id),
                        "promise evidence must belong to the same project and branch");
                    let mut scoped = scope_promise_history(&tx, &lineage, promise.clone())?.promise;
                    if let Some(at) = &at {
                        anyhow::ensure!(at.book_number > 0 && (0..CHAPTER_RADIX as i32).contains(&at.chapter_number)
                            && at.scene_order.is_none_or(|s| (0..SCENE_RADIX as i32).contains(&s)),
                            "promise placement is out of range");
                        anyhow::ensure!(story_index(at.book_number, at.chapter_number, at.scene_order.unwrap_or((SCENE_RADIX - 1) as i32))
                            >= story_index_from_placement(&promise.planted_at), "promise event cannot precede its planting");
                    }
                    if let Some(id) = &input.replaces_event_id {
                        anyhow::ensure!(scoped.status_history.iter().any(|e| &e.id == id)
                            && !scoped.status_history.iter().any(|e| e.replaces_event_id.as_ref() == Some(id)),
                            "replacement must name a current event of this promise");
                    }
                    let source_scene_revision = source_scene_id
                        .as_deref()
                        .map(|id| {
                            let (scene, draft_revision) = super::scenes::read_draft_source_in_conn(&tx, id)?;
                            if status == "paid_off" {
                                super::scenes::record_payoff_prose_receipt(&tx, &scene)
                            } else {
                                Ok(draft_revision)
                            }
                        })
                        .transpose()?;
                    let now = chrono::Utc::now();
                    let event = PromiseStatusEvent {
                        id: mint_id("promise_event"), previous_status: scoped.status.clone(),
                        status: status.clone(), at: at.clone(), source_scene_id: source_scene_id.clone(),
                        source_branch_id: Some(source_branch_id.clone()), source_scene_revision,
                        note: input.note, replaces_event_id: input.replaces_event_id, recorded_at: now.to_rfc3339(),
                    };
                    scoped.status_history.push(event.clone());
                    scoped.status = scoped.recorded_status_at(i64::MAX).0.unwrap_or(&status).to_owned();
                    promise.status_history.push(event.clone());

                    let wrote_on_owner = source_branch_id == promise.branch_id;
                    if wrote_on_owner {
                        scoped.updated_at = now.trunc_subsecs(6);
                        tx.execute(
                            "UPDATE narrative_promise SET status = ?1, status_history = ?2, updated_at = ?3 WHERE id = ?4",
                            rusqlite::params![scoped.status, serde_json::to_string(&promise.status_history)?, timestamp_to_micros(scoped.updated_at), &promise.id],
                        )?;
                    } else {
                        tx.execute(
                            "UPDATE narrative_promise SET status_history = ?1 WHERE id = ?2",
                            rusqlite::params![serde_json::to_string(&promise.status_history)?, &promise.id],
                        )?;
                    }
                    mirror_promise_status_in_tx(&tx, &promise, &scoped, &event, source_scene_id.as_deref(), PromiseMirrorCorrection::InferFromScene)?;
                    tx.commit()?;
                    Ok(scoped.status)
                })())
            })
            .await?
    }

    pub async fn list_plot_lines_by_project(&self, project_id: &str) -> Result<Vec<PlotLine>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_plot_lines_by_project_and_branch(project_id, &branch_id)
            .await
    }

    pub async fn list_conflicts_by_project(&self, project_id: &str) -> Result<Vec<Conflict>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_conflicts_by_project_and_branch(project_id, &branch_id)
            .await
    }

    pub async fn list_themes_by_project(&self, project_id: &str) -> Result<Vec<Theme>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_themes_by_project_and_branch(project_id, &branch_id)
            .await
    }

    pub async fn list_motifs_by_project(&self, project_id: &str) -> Result<Vec<Motif>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_motifs_by_project_and_branch(project_id, &branch_id)
            .await
    }

    pub async fn list_narrative_promises_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<NarrativePromise>> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.list_narrative_promises_by_project_and_branch(project_id, &branch_id)
            .await
    }

    pub async fn list_narrative_promises_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<NarrativePromise>> {
        Ok(self
            .list_narrative_promise_history_by_branch(project_id, branch_id)
            .await?
            .into_iter()
            .map(|scoped| scoped.promise)
            .collect())
    }

    pub(crate) async fn list_narrative_promise_history_by_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<ScopedNarrativePromise>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let mut promises = Vec::new();
                visit_narrative_promises_in_conn(
                    conn,
                    &project_id,
                    &branch_id,
                    |promise, effective| {
                        if effective {
                            promises.push(promise);
                        }
                    },
                )?;
                Ok(promises)
            })
            .await
    }

    pub async fn list_all_plot_lines(&self, project_id: &str) -> Result<Vec<PlotLine>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {PLOT_LINE_COLUMNS} FROM plot_line \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| PlotLine::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_conflicts(&self, project_id: &str) -> Result<Vec<Conflict>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {CONFLICT_COLUMNS} FROM conflict \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| Conflict::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_themes(&self, project_id: &str) -> Result<Vec<Theme>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {THEME_COLUMNS} FROM theme \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| Theme::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_motifs(&self, project_id: &str) -> Result<Vec<Motif>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {MOTIF_COLUMNS} FROM motif \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| Motif::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_narrative_promises(
        &self,
        project_id: &str,
    ) -> Result<Vec<NarrativePromise>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| NarrativePromise::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
}
