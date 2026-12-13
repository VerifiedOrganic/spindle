use super::*;
use spindle_core::models::DraftSaveReceipt;

fn replayed_draft_output(
    receipt: DraftSaveReceipt,
    request_digest: &str,
) -> Result<SaveSceneDraftOutput> {
    anyhow::ensure!(
        receipt.request_digest == request_digest,
        "save operation ID was already accepted with different draft input"
    );
    Ok(receipt.output)
}

struct DraftSaveAdvisories {
    tone_deviation: bool,
    style_warnings: Vec<String>,
    retcon_findings: Vec<spindle_core::models::RetconFinding>,
    anti_slop: Option<spindle_core::style::antislop::AntiSlopReport>,
}

fn accepted_draft_output(
    scene: &crate::sqlite::records::Scene,
    created: bool,
    advisories: DraftSaveAdvisories,
    displaced_arc_ids: &[String],
) -> SaveSceneDraftOutput {
    let mut output = SaveSceneDraftOutput {
        scene_id: scene.id.clone(),
        status: if created { "saved" } else { "updated" }.to_owned(),
        draft_origin: scene
            .draft_origin
            .clone()
            .unwrap_or_else(|| "agent".to_owned()),
        content_rating_valid: true,
        chars_added: scene.full_text.len(),
        temporal_findings: scan_temporal_findings(&scene.id, &scene.full_text, None),
        tone_deviation: advisories.tone_deviation,
        style_warnings: advisories.style_warnings,
        retcon_findings: advisories.retcon_findings,
        anti_slop: advisories.anti_slop,
        ..SaveSceneDraftOutput::default()
    };
    output
        .pacing_warnings
        .extend(SqliteSpindleService::draft_displacement_warning(
            displaced_arc_ids,
        ));
    output
}

impl SqliteSpindleService {
    pub fn draft_displacement_warning(displaced_arc_ids: &[String]) -> Option<String> {
        (!displaced_arc_ids.is_empty()).then(|| format!(
            "Recheck the chapter's recorded advances after this edit. Reconfirm any that still apply in the new summary ({})",
            displaced_arc_ids.join(", ")
        ))
    }

    /// Rebuild advisories over an accepted host write for its publication.
    pub async fn recovered_host_draft_output(
        &self,
        scene: &crate::sqlite::records::Scene,
        receipt: &spindle_core::models::HostDraftWriteReceipt,
    ) -> SaveSceneDraftOutput {
        let config = load_project_anti_slop_config();
        let advisories = self
            .draft_save_advisories(scene, scene.tone.as_deref(), &config)
            .await;
        accepted_draft_output(
            scene,
            receipt.created,
            advisories,
            &receipt.displaced_arc_ids,
        )
    }

    /// Save scene draft — the minimal MVP version. Returns the scene id and
    /// status. The full SurrealDB-side service runs many validators here
    /// (pacing, agency, tone deviation, world rule scan, etc.); those land
    /// in subsequent Phase 6 commits. For now the validation-derived fields
    /// default to "no warnings" so the MCP path is structurally correct.
    /// Assemble the project [`StyleDirective`](spindle_core::style::StyleDirective)
    /// — the single source of truth for genre-voice enforcement — from the
    /// reader contract, `style`-typed world rules, and narrator voice. Used by
    /// the save gate, the `style_compliance` validator, and the review's Target
    /// Reader persona.
    pub async fn style_directive_for(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<spindle_core::style::StyleDirective> {
        let project = self.repository.get_project(project_id).await?;
        let style_rules: Vec<spindle_core::style::StyleRule> = self
            .repository
            .list_world_rules_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .filter(|rule| rule.rule_type.eq_ignore_ascii_case("style"))
            .map(|rule| spindle_core::style::StyleRule {
                rule_name: rule.rule_name,
                description: rule.description,
            })
            .collect();
        Ok(spindle_core::style::StyleDirective::assemble(
            project.genre,
            project.project_type,
            project.reader_contract.promise,
            project.reader_contract.style_notes,
            project.reader_contract.boundaries,
            style_rules,
            project.narrator_voice.map(|stored| stored.into_core()),
        ))
    }

    /// Style-learning capture policy (evolution §3.9). Decides whether this
    /// operator re-save is a style signal and, if so, stages/replaces the
    /// candidate. Called only for operator (non-agent) UPDATE saves.
    ///
    /// Capture iff ALL hold:
    ///   * the project has `style_learning` enabled;
    ///   * the prose changed (byte compare after trim);
    ///   * EITHER the prior version has AGENT provenance (`draft_origin` starts
    ///     with `agent:`) — the fresh agent→operator edit — OR a pending
    ///     candidate already exists for this scene (a subsequent operator edit
    ///     of an already-captured pair, which replaces it).
    ///
    /// Draft-route receipts at any rating stamp `agent:<id>`, and host AI
    /// prose is stamped `assistant:host`. The draft transaction stamps changed
    /// human prose as `operator`, so a subsequent edit replaces the pair.
    ///
    /// Degenerate guard: a scene whose agent draft OR operator edit exceeds
    /// [`STYLE_EDIT_MAX_CHARS`] skips capture with a `tracing::warn` (the pair
    /// would bloat the refresh corpus; scenes this large are not a clean style
    /// signal).
    pub(super) async fn maybe_capture_style_edit(
        &self,
        branch_id: &str,
        prior: &crate::sqlite::records::Scene,
        scene: &crate::sqlite::records::Scene,
        input: &SaveSceneDraftInput,
    ) -> Result<()> {
        if !self
            .repository
            .project_style_learning_enabled_public(&input.project_id)
            .await?
        {
            return Ok(());
        }
        // Prose must have actually changed (trim-equal is not an edit).
        if prior.full_text.trim() == scene.full_text.trim() {
            return Ok(());
        }

        let prior_is_agent = prior
            .draft_origin
            .as_deref()
            .is_some_and(|o| o.starts_with("agent:") || o == "assistant:host");
        let pending_exists = !self
            .repository
            .list_style_edit_candidates(&input.project_id, branch_id, Some("pending"))
            .await?
            .into_iter()
            .filter(|c| c.scene_id == scene.id)
            .collect::<Vec<_>>()
            .is_empty();

        // Agent→operator (fresh) or operator→operator (replace an existing pair).
        // A pure operator-over-operator save with no prior agent draft and no
        // pending candidate is NOT a style signal.
        if !prior_is_agent && !pending_exists {
            return Ok(());
        }

        // Degenerate guard: skip capture for pathologically large scenes.
        if prior.full_text.chars().count() > STYLE_EDIT_MAX_CHARS
            || scene.full_text.chars().count() > STYLE_EDIT_MAX_CHARS
        {
            tracing::warn!(
                scene_id = %scene.id,
                "style-edit capture skipped: scene exceeds {STYLE_EDIT_MAX_CHARS} chars"
            );
            return Ok(());
        }

        let captured = self
            .repository
            .capture_style_edit_candidate(crate::sqlite::repository::CaptureStyleEditParams {
                project_id: input.project_id.clone(),
                branch_id: branch_id.to_string(),
                scene_id: scene.id.clone(),
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: scene.scene_order,
                // The agent draft (contrast) is the PRIOR prose. On a replace,
                // capture_style_edit_candidate preserves the original agent_draft
                // and only updates operator_edit.
                agent_draft: prior.full_text.clone(),
                operator_edit: scene.full_text.clone(),
                content_rating: scene.content_rating.trim().to_ascii_lowercase(),
            })
            .await?;
        if let Some(pack) = load_anti_slop_pack() {
            let learned = spindle_core::style::antislop::learn_suppressions_from_edit(
                &pack,
                &captured.agent_draft,
                &captured.operator_edit,
            );
            if !learned.is_empty()
                && let Err(error) = self
                    .repository
                    .upsert_anti_slop_suppressions(
                        &input.project_id,
                        branch_id,
                        &learned,
                        "style_edit",
                    )
                    .await
            {
                tracing::warn!(
                    scene_id = %scene.id,
                    error = %error,
                    "anti-slop suppression learn failed"
                );
            }
        }

        Ok(())
    }

    /// Best-effort content rating of the scene a caller is assembling context
    /// for, used by the cross-rating elision in `get_scene_context`.
    ///
    /// Two sources, in order of authority:
    ///   1. The drafted scene row, when it already exists (a re-draft/revision).
    ///   2. The chapter plan's per-scene `content_rating` — the only source for
    ///      a scene that has not been drafted yet, which is the normal state
    ///      when an agent asks for drafting context.
    ///
    /// `None` means "cannot establish", which callers must treat as
    /// not-cleared rather than as permission.
    pub(super) async fn resolve_target_scene_rating(
        &self,
        project_id: &str,
        branch_id: &str,
        effective_scenes: &[crate::sqlite::records::Scene],
        position: (i32, i32, i32),
    ) -> Result<Option<String>> {
        let (book_number, chapter_number, scene_order) = position;
        if let Some(rating) = effective_scenes
            .iter()
            .find(|scene| (scene.book_number, scene.chapter_number, scene.scene_order) == position)
            .map(|scene| scene.content_rating.trim())
            .filter(|rating| !rating.is_empty())
        {
            return Ok(Some(rating.to_ascii_lowercase()));
        }

        let planned = self
            .repository
            .list_chapter_plans_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .find(|plan| plan.book_number == book_number && plan.chapter_number == chapter_number)
            .and_then(|plan| {
                plan.scenes
                    .into_iter()
                    .find(|scene| scene.scene_order == scene_order)
            })
            .and_then(|scene| scene.content_rating)
            .map(|rating| rating.as_str().to_ascii_lowercase());
        Ok(planned)
    }

    pub async fn save_scene_draft(
        &self,
        input: SaveSceneDraftInput,
    ) -> Result<SaveSceneDraftOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.save_draft_on_branch(&branch_id, input).await
    }

    pub(in crate::sqlite) async fn save_draft_on_branch(
        &self,
        branch_id: &str,
        input: SaveSceneDraftInput,
    ) -> Result<SaveSceneDraftOutput> {
        // Keep advisory preparation out of the supervisor's caller future.
        Box::pin(self.save_draft_on_branch_with_seam(branch_id, input, || async {})).await
    }

    pub async fn save_scene_draft_with_seam<H, Fut>(
        &self,
        input: SaveSceneDraftInput,
        before_scene_write: H,
    ) -> Result<SaveSceneDraftOutput>
    where
        H: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        Box::pin(self.save_draft_on_branch_with_seam(&branch_id, input, before_scene_write)).await
    }

    async fn save_draft_on_branch_with_seam<H, Fut>(
        &self,
        branch_id: &str,
        input: SaveSceneDraftInput,
        before_scene_write: H,
    ) -> Result<SaveSceneDraftOutput>
    where
        H: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        // A lost response is recoverable after the save changes its own
        // source fingerprint, and after the generation grant expires.
        let request_digest = if let Some(operation) = &input.save_operation {
            anyhow::ensure!(
                !operation.id.is_empty()
                    && operation.id.len() <= 192
                    && operation
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
                "invalid draft save operation ID"
            );
            let digest = input.save_operation_digest()?;
            if let Some(receipt) = self
                .repository
                .draft_save_receipt(&input.project_id, &operation.branch_id, &operation.id)
                .await?
            {
                return replayed_draft_output(receipt, &digest);
            }
            anyhow::ensure!(
                operation.branch_id == branch_id,
                "active branch changed; reload the revision source"
            );
            Some(digest)
        } else {
            None
        };
        // Resolve placement before looking up or claiming a receipt. `chapter_id` is
        // documented as sufficient: derive the numeric placement from the
        // existing chapter. Naming neither is a validation error — silently
        // defaulting to book/chapter 0 here is what let a failed save burn an
        // explicit receipt on a `book 0, chapter 0` claim in the live run.
        // `save_input` carries the resolved placement everywhere downstream
        // (persist, receipt claim key, prior-scene lookup). The caller's
        // prose is authoritative at every rating; no field is ever rewritten
        // from a receipt (see the explicit branch below).
        let mut save_input = input.clone();
        if let Some(chapter_id) = input.chapter_id.as_deref() {
            let chapter = self.repository.get_chapter(chapter_id).await?;
            if chapter.project_id != input.project_id {
                anyhow::bail!("chapter does not belong to the requested project");
            }
            if input.book_number > 0 && input.book_number != chapter.book_number {
                anyhow::bail!(
                    "chapter_id {} does not match book_number {}",
                    chapter_id,
                    input.book_number
                );
            }
            if input.chapter_number > 0 && input.chapter_number != chapter.chapter_number {
                anyhow::bail!(
                    "chapter_id {} does not match chapter_number {}",
                    chapter_id,
                    input.chapter_number
                );
            }
            save_input.book_number = chapter.book_number;
            save_input.chapter_number = chapter.chapter_number;
        } else if input.book_number <= 0 || input.chapter_number <= 0 {
            anyhow::bail!(
                "save_scene_draft requires chapter_id or both book_number and chapter_number"
            );
        }
        // The explicit-path receipt claim, deferred to the scene's own save
        // transaction below (receipt id, scene key). `None` for every
        // non-explicit save.
        let mut receipt_claim: Option<(String, String)> = None;
        // Provenance vocabulary (see the `draft_origin` field on
        // `crate::sqlite::records::Scene` for the canonical definition):
        //   * `agent:<agent-id>` — the run's draft agent authored this prose.
        //     Stamped for EVERY agent-origin save regardless of rating: the
        //     agent-draft seam always passes a valid `draft`-route
        //     `generation_id`. At every rating (explicit and non-explicit alike)
        //     the caller's `full_text` is authoritative and is what persists; the
        //     receipt is provenance only (rating clearance + agent identity). See
        //     the explicit-branch comment below for why the receipt output is
        //     never substituted for the prose. This uniform stamp is what unlocks
        //     style-edit capture for the non-explicit agent-draft majority (a
        //     NULL origin was never recognized as an agent draft).
        //   * `assistant:host` — the host AI composed or revised the prose.
        //   * `operator` — the writer stamps this when a human save changes the
        //     scene's prose. Metadata-only updates retain the existing origin.
        // The capture predicate keys on `starts_with("agent:")`, so both explicit
        // and non-explicit agent stamps trip it uniformly.
        let mut draft_origin = (input.authorship
            == spindle_core::models::DraftAuthorship::Assistant)
            .then(|| "assistant:host".to_string());
        let mut originating_generation_id = None;
        if matches!(
            input.content_rating,
            spindle_core::models::ContentRating::Explicit
        ) {
            if input
                .generation_id
                .as_deref()
                .is_some_and(|id| !id.trim().is_empty())
            {
                // The receipt is PROVENANCE ONLY: it proves the save was
                // authorized by a cleared, explicit-capable draft-route
                // generation and identifies the producing agent. It is NOT the
                // source of prose. The caller's `full_text` is authoritative and
                // is what gets persisted.
                //
                // Data-loss regression (bugs 1 + 6b): the original code rewrote
                // `save_input.full_text = receipt.output_text` to "guarantee the
                // persisted explicit prose is byte-for-byte what the cleared
                // agent generated" (introduced in e6f6395). In production the
                // receipt is `prior_output + continuation` (see
                // register_generation_receipt) and carries agent narration +
                // truncated turn fragments, so it is NOT clean prose — the
                // rewrite silently stored receipt stubs (e.g. `{"ok":I'll
                // bootstrap Spindle…`) while reporting `status: saved`, throwing
                // away the real 15KB prose.
                //
                // Policy (v1): NO content-equality requirement against the
                // receipt. Because the companion adapter bug means receipts
                // routinely contain narration, an equality check would
                // false-reject every legitimate save. So the receipt validates
                // clearance + provenance only; `full_text` is left untouched.
                // If a future adapter fix makes receipt.output_text a faithful
                // copy of the prose, a mismatch check may be reintroduced — but
                // it MUST reject loudly (a structured error naming the mismatch),
                // never silently substitute the receipt.
                let receipt = self
                    .verified_explicit_save_receipt(input.generation_id.as_deref())
                    .await?;
                // One clearance authorizes ONE scene (migration V0034). The
                // claim is bound INSIDE the scene's save transaction below, so
                // it commits if and only if the save commits — a save that
                // fails (bad placement, constraint violation, claim conflict)
                // leaves the receipt unbound and reusable. The old standalone
                // claim ran before validation and burned the receipt on
                // `book 0, chapter 0` when the save then failed. Key the claim
                // on the RESOLVED placement, and reject a receipt already
                // spent on a different scene atomically with the write, so a
                // rejected replay still leaves no partial write behind.
                //
                // Without the claim, a single trip through the explicit-capable
                // agent blanket-authorized explicit saves across every other
                // scene — each stamped `agent:<id>` as though that agent had
                // written it. In a mixed-rating chapter that quietly undoes
                // per-scene routing: the one legitimately-cleared scene's
                // receipt gets spent on its General neighbours.
                let scene_key = explicit_receipt_scene_key(&save_input);
                // Pre-flight a receipt already spent on ANOTHER scene so the
                // rejection lands with the operator-facing message BEFORE any
                // write is attempted. This read is UX only — the binding
                // itself is enforced inside the save transaction below, where
                // a racing writer can never double-spend the receipt.
                match self.repository.get_generation_receipt(&receipt.id).await? {
                    Some(stored) => {
                        if let Some(claimed_key) = stored.claimed_scene_key.as_deref()
                            && claimed_key != scene_key
                        {
                            anyhow::bail!(
                                "generation_id {:?} already authorized a different scene ({}); \
                                 each explicit save needs its own receipt — call continue_generation \
                                 with route \"draft\" and rating \"explicit\" for this scene",
                                receipt.id,
                                crate::sqlite::repository::describe_receipt_scene_key(claimed_key)
                            );
                        }
                    }
                    None => anyhow::bail!(
                        "generation_id {:?} was not found or has expired",
                        receipt.id
                    ),
                }
                originating_generation_id = Some(receipt.id.clone());
                receipt_claim = Some((receipt.id.clone(), scene_key));
                draft_origin = Some(format!("agent:{}", receipt.agent_id));
            } else {
                Self::validate_explicit_draft_without_receipt(&input.full_text)?;
            }
        } else if input
            .generation_id
            .as_deref()
            .is_some_and(|id| !id.trim().is_empty())
        {
            // Non-explicit agent draft: a valid `draft`-route receipt at any
            // rating identifies the agent-draft seam. Stamp agent provenance so
            // an operator re-save is recognized as a style-contrast pair. The
            // client-supplied prose is authoritative here (only explicit prose is
            // server-held), so `full_text` is left untouched.
            let receipt = self
                .verified_revisable_draft_receipt(input.generation_id.as_deref())
                .await?;
            if let Some(receipt) = receipt {
                originating_generation_id = Some(receipt.id);
                draft_origin = Some(format!("agent:{}", receipt.agent_id));
            }
        }

        self.repository
            .validate_draft_handoff(branch_id, &save_input)
            .await?;

        before_scene_write().await;

        let is_agent_save = draft_origin.is_some();
        let branch_for_write = branch_id.to_string();
        let keyed = request_digest.is_some();
        // Sample both scanner settings before the keyed save reserves the writer.
        let anti_slop_config = keyed.then(load_project_anti_slop_config);
        let persist = || {
            self.repository.with_transaction(move |tx| {
                if let (Some(operation), Some(digest)) =
                    (&save_input.save_operation, &request_digest)
                {
                    if let Some(receipt) =
                        tx.replay_draft_save(&save_input.project_id, operation)?
                    {
                        return Ok(Err(replayed_draft_output(receipt, digest)?));
                    }
                    let active: Option<String> = tx.raw_tx().query_row(
                        "SELECT COALESCE(active_branch_id, (SELECT id FROM bible_branch
                             WHERE project_id = project.id AND name = 'main'))
                         FROM project WHERE id = ?1",
                        [&save_input.project_id],
                        |row| row.get(0),
                    )?;
                    anyhow::ensure!(
                        active.as_deref() == Some(branch_for_write.as_str()),
                        "active branch changed; reload the revision source"
                    );
                    let source = tx
                        .find_scene_by_natural_key_in_tx(
                            &save_input.project_id,
                            &branch_for_write,
                            save_input.book_number,
                            save_input.chapter_number,
                            save_input.scene_order,
                        )?
                        .context("revision source no longer exists; reload the manuscript scene")?;
                    anyhow::ensure!(
                        tx.draft_source_revision(&source)? == operation.source_revision,
                        "revision source changed before saving; reload the current scene and retry"
                    );
                    tx.check_revision_grant(&save_input, &branch_for_write)?;
                }
                tx.validate_draft_research_query_pack(
                    save_input.research_query_pack_input.as_deref(),
                )?;
                let written = tx.persist_draft_in_tx(
                    &branch_for_write,
                    &save_input,
                    receipt_claim
                        .as_ref()
                        .map(|(id, key)| (id.as_str(), key.as_str())),
                    draft_origin.as_deref(),
                )?;
                let scene = &written.scene;
                if let Some(id) = originating_generation_id.as_deref() {
                    tx.attribute_draft_generation(
                        id,
                        scene,
                        &explicit_receipt_scene_key(&save_input),
                        None,
                    )?;
                }
                for entry in &save_input.knowledge_learned {
                    Self::record_knowledge_in_tx(
                        tx,
                        &branch_for_write,
                        RecordKnowledgeInput {
                            project_id: save_input.project_id.clone(),
                            branch_id: None,
                            character_id: entry.character_id.clone(),
                            fact: entry.fact.clone(),
                            source_summary: entry.source_summary.clone().unwrap_or_default(),
                            // The reveal cursor uses the saved scene's placement, including flashbacks.
                            learned_at: Some(StoryPlacement {
                                book_number: scene.book_number,
                                chapter_number: scene.chapter_number,
                                scene_order: Some(scene.scene_order),
                                note: None,
                            }),
                            confidence: None,
                            tags: Vec::new(),
                            reader_visible: entry.reader_visible.unwrap_or(true),
                            secret_of_fact_id: entry.secret_of_fact_id.clone(),
                        },
                    )?;
                }
                tx.record_draft_research_usage(scene, &save_input)?;
                let receipt_source = request_digest
                    .map(|digest| {
                        Ok::<_, anyhow::Error>((digest, tx.draft_source_revision(scene)?))
                    })
                    .transpose()?;
                Ok(Ok((written, save_input, receipt_source)))
            })
        };
        let commit = || {
            Box::pin(async move {
                let (written, save_input, receipt_source) = match persist().await? {
                    Ok(written) => written,
                    Err(replayed) => return Ok(Err(replayed)),
                };
                let acknowledgment = match receipt_source {
                    Some((request_digest, source_revision_after)) => {
                        // The application transaction pins these reads to the writer.
                        // In particular, retcon checks see the knowledge just recorded
                        // at this scene, including its normalized branch overrides.
                        let config = anti_slop_config
                            .as_ref()
                            .context("keyed draft has no anti-slop configuration")?;
                        let advisories = Box::pin(self.draft_save_advisories(
                            &written.scene,
                            save_input.tone.as_deref(),
                            config,
                        ))
                        .await;
                        let receipt = DraftSaveReceipt {
                            request_digest,
                            source_revision_after,
                            output: accepted_draft_output(
                                &written.scene,
                                written.created,
                                advisories,
                                &written.displaced_arc_ids,
                            ),
                        };
                        let operation = save_input
                            .save_operation
                            .clone()
                            .context("keyed draft has no operation")?;
                        let project_id = save_input.project_id.clone();
                        Some(
                            self.repository
                                .with_transaction(move |tx| {
                                    tx.record_draft_save(&project_id, &operation, &receipt)?;
                                    Ok(receipt.output)
                                })
                                .await?,
                        )
                    }
                    None => None,
                };
                Ok::<_, anyhow::Error>(Ok((written, save_input, acknowledgment)))
            })
        };
        let draft = if keyed {
            Box::pin(self.repository.pool().application_transaction(true, commit)).await?
        } else {
            commit().await?
        };
        let (written, save_input, acknowledgment) = match draft {
            Ok(accepted) => accepted,
            Err(replayed) => return Ok(replayed),
        };

        let scene = written.scene;
        self.refresh_committed_draft_derived_state(&scene).await;

        // Style-learning capture (evolution §3.9). Only an OPERATOR re-save over
        // an AGENT draft (or a subsequent operator edit of an already-captured
        // pair) is a style signal. Best-effort — a capture failure must never
        // fail the save.
        if !is_agent_save
            && !written.created
            && let Some(prior) = written.prior.as_ref()
            && let Err(e) = self
                .maybe_capture_style_edit(branch_id, prior, &scene, &save_input)
                .await
        {
            tracing::warn!(scene_id = %scene.id, error = %e, "style-edit capture failed");
        }

        if let Some(output) = acknowledgment {
            return Ok(output);
        }
        let config = load_project_anti_slop_config();
        let advisories =
            Box::pin(self.draft_save_advisories(&scene, save_input.tone.as_deref(), &config)).await;
        Ok(accepted_draft_output(
            &scene,
            written.created,
            advisories,
            &written.displaced_arc_ids,
        ))
    }

    async fn draft_save_advisories(
        &self,
        scene: &crate::sqlite::records::Scene,
        declared_tone: Option<&str>,
        anti_slop_config: &crate::agent_config::AntiSlopProjectConfig,
    ) -> DraftSaveAdvisories {
        // Genre-voice gate: scan the saved prose + declared tone against the
        // project style contract. Best-effort — a missing/empty contract just
        // yields no warnings, and an assembly error must not fail the save.
        // The contemplative-ending check is left to check_consistency, which
        // has the chapter context to know whether this is the last scene.
        let project_id = &scene.project_id;
        let branch_id = &scene.branch_id;
        let style_directive = self
            .style_directive_for(project_id, branch_id)
            .await
            .unwrap_or_default();
        let style_hits = style_directive.scan(&spindle_core::style::StyleScanInput {
            prose: &scene.full_text,
            declared_tone,
            is_chapter_end: false,
            content_rating: Some(scene.content_rating.as_str()),
        });
        let tone_deviation = style_hits
            .iter()
            .any(|hit| hit.severity == spindle_core::style::StyleDriftSeverity::Warning);
        let style_warnings: Vec<String> = style_hits.into_iter().map(|hit| hit.message).collect();

        // Fiction anti-slop: attach the scan as advisory. Soft and hard hits
        // never fail this write. Hard over-limit fail-closes only when the
        // verify/revise loop is on (scene-scoped `anti_slop` check).
        // Phase 5: roll chapter-scoped quotas from earlier scenes and apply
        // learned suppressions. Experimental structural stays off unless
        // configured.
        let chapter_prior = chapter_counters_before(
            &self.repository,
            project_id,
            branch_id,
            scene.book_number,
            scene.chapter_number,
            scene.scene_order,
            Some(&scene.id),
        )
        .await;
        let suppressions = load_suppression_store(&self.repository, project_id, branch_id).await;
        let anti_slop = scan_scene_anti_slop_with(
            &scene.full_text,
            anti_slop_config,
            Some(&chapter_prior),
            Some(&suppressions),
        );

        let retcon_findings = match self.scan_retcon_findings(project_id, scene).await {
            Ok(findings) => findings,
            Err(error) => {
                tracing::warn!(scene_id = %scene.id, error = %error, "draft advisory retcon scan failed");
                Vec::new()
            }
        };

        DraftSaveAdvisories {
            tone_deviation,
            style_warnings,
            retcon_findings,
            anti_slop,
        }
    }

    pub(in crate::sqlite) fn validate_explicit_draft_without_receipt(
        full_text: &str,
    ) -> Result<()> {
        anyhow::ensure!(
            !crate::sqlite::import_service::contains_explicit_sexual_prose(full_text),
            "generation_id is required when saving explicit sexual prose; call continue_generation with route \"draft\" and rating \"explicit\", then pass the returned generation_id"
        );
        Ok(())
    }

    /// Refresh reconstructible evidence and memory after the draft commits.
    pub(in crate::sqlite) async fn refresh_committed_draft_derived_state(
        &self,
        scene: &crate::sqlite::records::Scene,
    ) {
        self.publish_accepted_scene_revision(scene).await;

        // Mark the scene summary and every ancestor stale and queue recompute.
        if let Err(error) = self
            .invalidate_layered_memory_for_scene(
                &scene.project_id,
                &scene.branch_id,
                &scene.id,
                "scene_edit",
            )
            .await
        {
            tracing::warn!(error = %error, "layered memory invalidation failed");
        }
    }

    /// Publish the immutable accepted scene text for evidence-bound canon claims.
    pub(super) async fn publish_accepted_scene_revision(
        &self,
        scene: &crate::sqlite::records::Scene,
    ) {
        // Cutover evidence metadata: preserve the accepted revision bytes/hash
        // so evidence-bound claims can be verified later. Best-effort and only
        // active during dual-write/shadow-read/canon-read.
        if !scene.full_text.trim().is_empty() {
            let revision_id = format!(
                "scene-revision:{}:{}",
                scene.id,
                spindle_core::canon::exact_text_sha256(&scene.full_text)
            );
            if let Err(error) = self
                .repository
                .record_canon_scene_revision(
                    &scene.project_id,
                    &scene.branch_id,
                    &scene.id,
                    &revision_id,
                    &scene.full_text,
                )
                .await
            {
                tracing::warn!(error = %error, "canon scene revision source map failed");
            }
        }
    }
}
