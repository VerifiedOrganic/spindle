use super::*;

impl SqliteSpindleService {
    // =========================================================================
    // Plain narrative-entity create tools (faction/religion/economy/term/
    // plot_line/conflict/theme/motif/narrative_promise/world_rule)
    // =========================================================================
    //
    // These all follow the SurrealDB service shape: validate project, call
    // the branch-scoped repository writer, refresh
    // the search embedding when the entity has searchable text. Each output
    // is a single-id record.

    pub async fn create_faction(&self, input: CreateFactionInput) -> Result<CreateFactionOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_faction_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_faction_on_branch(
        &self,
        branch_id: &str,
        input: CreateFactionInput,
    ) -> Result<CreateFactionOutput> {
        let faction = self
            .repository
            .create_faction_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &faction.project_id,
            &faction.branch_id,
            &faction.id,
            "faction",
            &faction.name,
            &faction.summary,
        )
        .await?;
        Ok(CreateFactionOutput {
            faction_id: faction.id,
        })
    }

    pub async fn create_religion(
        &self,
        input: CreateReligionInput,
    ) -> Result<CreateReligionOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_religion_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_religion_on_branch(
        &self,
        branch_id: &str,
        input: CreateReligionInput,
    ) -> Result<CreateReligionOutput> {
        let religion = self
            .repository
            .create_religion_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &religion.project_id,
            &religion.branch_id,
            &religion.id,
            "religion",
            &religion.name,
            &religion.summary,
        )
        .await?;
        Ok(CreateReligionOutput {
            religion_id: religion.id,
        })
    }

    pub async fn create_economy(&self, input: CreateEconomyInput) -> Result<CreateEconomyOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_economy_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_economy_on_branch(
        &self,
        branch_id: &str,
        input: CreateEconomyInput,
    ) -> Result<CreateEconomyOutput> {
        let economy = self
            .repository
            .create_economy_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &economy.project_id,
            &economy.branch_id,
            &economy.id,
            "economy",
            &economy.name,
            &economy.summary,
        )
        .await?;
        Ok(CreateEconomyOutput {
            economy_id: economy.id,
        })
    }

    pub async fn create_term(&self, input: CreateTermInput) -> Result<CreateTermOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_term_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_term_on_branch(
        &self,
        branch_id: &str,
        input: CreateTermInput,
    ) -> Result<CreateTermOutput> {
        let term = self
            .repository
            .create_term_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &term.project_id,
            &term.branch_id,
            &term.id,
            "term",
            &term.term_text,
            &term.definition,
        )
        .await?;
        Ok(CreateTermOutput { term_id: term.id })
    }

    pub async fn create_plot_line(
        &self,
        input: CreatePlotLineInput,
    ) -> Result<CreatePlotLineOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_plot_line_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_plot_line_on_branch(
        &self,
        branch_id: &str,
        input: CreatePlotLineInput,
    ) -> Result<CreatePlotLineOutput> {
        let plot = self
            .repository
            .create_plot_line_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &plot.project_id,
            &plot.branch_id,
            &plot.id,
            "plot_line",
            &plot.name,
            &plot.summary,
        )
        .await?;
        Ok(CreatePlotLineOutput {
            plot_line_id: plot.id,
        })
    }

    pub async fn create_conflict(
        &self,
        input: CreateConflictInput,
    ) -> Result<CreateConflictOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_conflict_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_conflict_on_branch(
        &self,
        branch_id: &str,
        input: CreateConflictInput,
    ) -> Result<CreateConflictOutput> {
        let conflict = self
            .repository
            .create_conflict_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &conflict.project_id,
            &conflict.branch_id,
            &conflict.id,
            "conflict",
            &conflict.name,
            &conflict.stakes,
        )
        .await?;
        Ok(CreateConflictOutput {
            conflict_id: conflict.id,
        })
    }

    pub async fn create_theme(&self, input: CreateThemeInput) -> Result<CreateThemeOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_theme_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_theme_on_branch(
        &self,
        branch_id: &str,
        input: CreateThemeInput,
    ) -> Result<CreateThemeOutput> {
        let theme = self
            .repository
            .create_theme_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &theme.project_id,
            &theme.branch_id,
            &theme.id,
            "theme",
            &theme.theme_statement,
            &theme.thesis_antithesis,
        )
        .await?;
        Ok(CreateThemeOutput { theme_id: theme.id })
    }

    pub async fn create_motif(&self, input: CreateMotifInput) -> Result<CreateMotifOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_motif_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_motif_on_branch(
        &self,
        branch_id: &str,
        input: CreateMotifInput,
    ) -> Result<CreateMotifOutput> {
        let motif = self
            .repository
            .create_motif_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &motif.project_id,
            &motif.branch_id,
            &motif.id,
            "motif",
            &motif.name,
            &motif.description,
        )
        .await?;
        Ok(CreateMotifOutput { motif_id: motif.id })
    }

    pub async fn create_narrative_promise(
        &self,
        input: CreateNarrativePromiseInput,
    ) -> Result<CreateNarrativePromiseOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_narrative_promise_on_branch(&branch_id, input)
            .await
    }

    pub(super) async fn create_narrative_promise_on_branch(
        &self,
        branch_id: &str,
        input: CreateNarrativePromiseInput,
    ) -> Result<CreateNarrativePromiseOutput> {
        let promise = self
            .repository
            .create_narrative_promise_on_branch(branch_id, &input)
            .await?;
        self.refresh_entity_index(
            &promise.project_id,
            &promise.branch_id,
            &promise.id,
            "narrative_promise",
            &promise.promise_type,
            &promise.description,
        )
        .await?;
        Ok(CreateNarrativePromiseOutput {
            narrative_promise_id: promise.id,
        })
    }

    pub async fn create_world_rule(
        &self,
        input: CreateWorldRuleInput,
    ) -> Result<CreateWorldRuleOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.create_world_rule_on_branch(&branch_id, input).await
    }

    pub(super) async fn create_world_rule_on_branch(
        &self,
        branch_id: &str,
        input: CreateWorldRuleInput,
    ) -> Result<CreateWorldRuleOutput> {
        let rule = self
            .repository
            .create_world_rule_on_branch(branch_id, &input)
            .await?;
        let mut cache_ids = vec![PhaseFourCacheId::WorldRuleSemanticDrift];
        if rule.rule_type.eq_ignore_ascii_case("style") {
            cache_ids.push(PhaseFourCacheId::StyleCompliance);
        }
        self.resolve_phase_four_caches(&rule.project_id, &rule.branch_id, &cache_ids)
            .await?;
        self.refresh_entity_index(
            &rule.project_id,
            &rule.branch_id,
            &rule.id,
            "world_rule",
            &rule.rule_name,
            &rule.description,
        )
        .await?;
        Ok(CreateWorldRuleOutput {
            world_rule_id: rule.id,
        })
    }

    /// Persist a chapter summary, replacing any previous one at the same
    /// (project, branch, book#, chapter#) tuple.
    pub async fn save_summary(&self, input: SaveSummaryInput) -> Result<SaveSummaryOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        self.save_summary_on_branch(&branch_id, input).await
    }

    pub(super) async fn save_summary_on_branch(
        &self,
        branch_id: &str,
        input: SaveSummaryInput,
    ) -> Result<SaveSummaryOutput> {
        let summary = self
            .repository
            .save_summary_on_branch(branch_id, &input)
            .await?;
        // Recompute realized arc pacing for the affected book so the previously
        // inert pacing_budget_audit reflects actual chapter throughput.
        self.repository
            .recompute_pacing_for_book(&input.project_id, branch_id, input.book_number)
            .await?;
        Ok(SaveSummaryOutput {
            chapter_summary_id: summary.id,
        })
    }

    // =========================================================================
    // Batch creates
    // =========================================================================

    /// Shared helper for the create_* methods above: builds a SearchDocument
    /// from the entity's text fields and upserts it into the search index.
    pub(super) async fn refresh_entity_index(
        &self,
        project_id: &str,
        branch_id: &str,
        entity_id: &str,
        entity_table: &str,
        title: &str,
        excerpt: &str,
    ) -> Result<()> {
        let document = SearchDocument::from_entity(entity_table, title, excerpt, &[]);
        self.repository
            .refresh_search_embedding_for_entity(project_id, branch_id, entity_id, &document)
            .await
    }
}
