use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use anyhow::{Context, Result};
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, ReadResourceRequestParams, ResourceContents},
    service::RunningService,
    transport::{
        ConfigureCommandExt, StreamableHttpClientTransport, TokioChildProcess,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use spindle_core::models::{
    AgentRoutingConfigOutput, AnnotateSceneBeatsInput, AnnotateSceneBeatsOutput, BranchSummary,
    CheckConsistencyInput, CheckConsistencyOutput, CommitSceneChangesInput,
    CommitSceneChangesOutput, ContentRating, ContextFormat, ContinueGenerationInput,
    ContinueGenerationOutput, CreateSavePointInput, CreateSavePointOutput, GetChapterBriefingInput,
    GetChapterBriefingOutput, GetSceneContextInput, HardConstraint, ListAgentsOutput,
    ModelRouteSummary, RunDualPersonaReviewInput, RunDualPersonaReviewOutput, SaveSceneDraftInput,
    SaveSceneDraftOutput, SaveSummaryInput, SaveSummaryOutput, SceneContextBudgetMeta,
    SceneContextNovelLayer, SceneContextSceneLayer, TestAgentInput, TestAgentOutput,
};

use crate::plan::{
    ChapterPlanSnapshot, ChapterSnapshot, PersistedScene, PlannedSceneSnapshot, ProjectSnapshot,
};
use crate::state::HarnessState;
use spindle_core::models::AuthoringDraftPlan;

#[derive(Debug, Clone)]
pub enum TransportConfig {
    Child {
        data_dir: Option<PathBuf>,
        config_path: Option<PathBuf>,
    },
    Http {
        url: String,
    },
}

/// Recovery guidance for a client with direct model dispatch turned off.
pub const CLI_MODEL_STEP_UNAVAILABLE: &str = "this step needs a model call, which the standalone \
spindle-harness CLI cannot make: spindle-mcp serves the operator-only test_agent tool only to its \
own authoring supervisor. Draft, revise, and summarize through a supervisor run \
(authoring_start_run, then authoring_execute_next); see the \"What the CLI can run\" section of \
docs/spindle-harness-usage.md";

type DraftWriteFuture = Pin<Box<dyn Future<Output = Result<SaveSceneDraftOutput>> + Send>>;
type AuthoringDraftWriter =
    dyn Fn(SaveSceneDraftInput, String, String) -> DraftWriteFuture + Send + Sync;

type DraftBriefingFuture =
    Pin<Box<dyn Future<Output = Result<(GetChapterBriefingOutput, AuthoringDraftPlan)>> + Send>>;
type DraftBriefingReader = dyn Fn(GetChapterBriefingInput) -> DraftBriefingFuture + Send + Sync;

struct AuthoringDraftContext {
    plan: AuthoringDraftPlan,
    briefing: Box<DraftBriefingReader>,
}

pub struct McpHarnessClient {
    client: RunningService<RoleClient, ()>,
    model_dispatch: bool,
    authoring_draft_writer: Option<Box<AuthoringDraftWriter>>,
    authoring_plan_revision: Option<i64>,
    authoring_draft_context: Option<AuthoringDraftContext>,
}

/// Fail with [`CLI_MODEL_STEP_UNAVAILABLE`] when model dispatch is off.
pub fn ensure_model_dispatch(allowed: bool) -> Result<()> {
    if allowed {
        Ok(())
    } else {
        anyhow::bail!(CLI_MODEL_STEP_UNAVAILABLE)
    }
}

impl McpHarnessClient {
    pub async fn connect(config: &TransportConfig) -> Result<Self> {
        let client = match config {
            TransportConfig::Child {
                data_dir,
                config_path,
            } => {
                let workspace_root = workspace_root();
                let manifest_path = workspace_root.join("Cargo.toml");
                let transport = TokioChildProcess::new(
                    tokio::process::Command::new("cargo").configure(|command| {
                        command.args([
                            "run",
                            "-q",
                            "--manifest-path",
                            &manifest_path.to_string_lossy(),
                            "-p",
                            "spindle-mcp",
                        ]);
                        if let Some(data_dir) = data_dir {
                            command.env("SPINDLE_DATA_DIR", data_dir);
                        }
                        if let Some(config_path) = config_path {
                            command.env("SPINDLE_CONFIG", config_path);
                        }
                    }),
                )?;
                ().serve(transport)
                    .await
                    .context("failed to connect to child spindle-mcp process")?
            }
            TransportConfig::Http { url } => {
                let transport = StreamableHttpClientTransport::from_config(
                    StreamableHttpClientTransportConfig::with_uri(url.clone()),
                );
                ().serve(transport)
                    .await
                    .with_context(|| format!("failed to connect to spindle-mcp at {url}"))?
            }
        };

        Ok(Self {
            client,
            model_dispatch: true,
            authoring_draft_writer: None,
            authoring_plan_revision: None,
            authoring_draft_context: None,
        })
    }

    /// The in-process supervisor supplies a writer bound to its selected run.
    pub fn with_authoring_draft_writer<W, F>(mut self, writer: W) -> Self
    where
        W: Fn(SaveSceneDraftInput, String, String) -> F + Send + Sync + 'static,
        F: Future<Output = Result<SaveSceneDraftOutput>> + Send + 'static,
    {
        self.authoring_draft_writer = Some(Box::new(move |input, revision, path| {
            Box::pin(writer(input, revision, path))
        }));
        self
    }

    pub(crate) fn binds_authoring_drafts(&self) -> bool {
        self.authoring_draft_writer.is_some()
    }

    /// Use the supervisor's plan snapshot for the draft's artifact identity.
    pub fn with_authoring_plan_revision(mut self, revision: Option<i64>) -> Self {
        self.authoring_plan_revision = revision;
        self
    }

    pub(crate) fn authoring_plan_revision(&self) -> Option<i64> {
        self.authoring_plan_revision
    }

    pub fn with_authoring_draft_plan<B, F>(mut self, plan: AuthoringDraftPlan, briefing: B) -> Self
    where
        B: Fn(GetChapterBriefingInput) -> F + Send + Sync + 'static,
        F: Future<Output = Result<(GetChapterBriefingOutput, AuthoringDraftPlan)>> + Send + 'static,
    {
        self.authoring_draft_context = Some(AuthoringDraftContext {
            plan,
            briefing: Box::new(move |input| Box::pin(briefing(input))),
        });
        self
    }

    pub(crate) fn authoring_draft_plan(&self) -> Option<&AuthoringDraftPlan> {
        self.authoring_draft_context
            .as_ref()
            .map(|context| &context.plan)
    }

    pub(crate) async fn save_selected_draft(
        &self,
        input: SaveSceneDraftInput,
        revision: Option<&str>,
        artifact_path: &str,
    ) -> Result<SaveSceneDraftOutput> {
        match self.authoring_draft_writer.as_ref() {
            Some(writer) => {
                writer(
                    input,
                    revision
                        .context("authoring draft has no manuscript revision")?
                        .to_owned(),
                    artifact_path.to_owned(),
                )
                .await
            }
            None => self.save_scene_draft(&input).await,
        }
    }

    /// Refuse initial, continuation and revision calls before sending them.
    ///
    /// `spindle-mcp` denies the operator-only `test_agent` tool to every
    /// external client and serves it only to its own authoring supervisor,
    /// which connects with a server-issued internal token. The standalone
    /// CLI therefore turns dispatch off, so a model step fails with
    /// [`CLI_MODEL_STEP_UNAVAILABLE`] instead of `unknown tool: test_agent`.
    /// Completed packages and deterministic summaries still work. Mine and
    /// Replan use the server's own tool profile and routing rules.
    pub fn without_model_dispatch(mut self) -> Self {
        self.model_dispatch = false;
        self
    }

    pub async fn project_snapshot(&self, state: &HarnessState) -> Result<ProjectSnapshot> {
        let branches: Vec<BranchSummary> = self
            .read_json_resource(format!("bible://projects/{}/branches", state.project_id))
            .await?;
        let active_branch = branches
            .into_iter()
            .find(|branch| branch.is_active)
            .context("project has no active branch in branches resource")?;

        let summaries: Vec<ChapterSummaryResource> = self
            .read_json_resource(format!(
                "bible://projects/{}/chapter-summaries",
                state.project_id
            ))
            .await?;
        let summarized_chapters = summaries
            .into_iter()
            .filter(|summary| summary.book_number == state.book_number)
            .map(|summary| summary.chapter_number)
            .collect();

        let mut chapters = std::collections::BTreeMap::new();
        for chapter in &state.chapters {
            let resource: ChapterScenesResource = self
                .read_json_resource(format!(
                    "bible://projects/{}/chapters/{}/{}/scenes",
                    state.project_id, state.book_number, chapter.chapter_number
                ))
                .await
                .with_context(|| {
                    format!(
                        "failed to read scenes resource for chapter {}",
                        chapter.chapter_number
                    )
                })?;

            let first_scene = chapter
                .scenes
                .first()
                .context("chapter manifest must contain at least one scene")?;
            let briefing: GetChapterBriefingOutput = self
                .call_tool(
                    "get_chapter_briefing",
                    &GetChapterBriefingInput {
                        project_id: state.project_id.clone(),
                        book_number: state.book_number,
                        chapter_number: chapter.chapter_number,
                        scene_order: Some(first_scene.scene_order),
                        character_ids: first_scene.character_ids.clone(),
                        location_id: Some(first_scene.location_id.clone()),
                        format: Some(ContextFormat::Markdown),
                        budget_tokens: Some(12_000),
                        recent_chapter_limit: Some(1),
                        token_budget: Some(12_000),
                    },
                )
                .await
                .with_context(|| {
                    format!(
                        "failed to fetch chapter briefing for chapter {}",
                        chapter.chapter_number
                    )
                })?;

            let scenes = resource
                .scenes
                .into_iter()
                .map(|scene| {
                    (
                        scene.scene_order,
                        PersistedScene {
                            scene_id: scene.id,
                            scene_order: scene.scene_order,
                            ..Default::default()
                        },
                    )
                })
                .collect();

            let mut chapter_plan = None;
            if let Some(plan) = briefing.chapter_plan {
                let mut planned_scenes = Vec::new();
                for scene in plan.scenes {
                    let harness_scene = chapter
                        .scenes
                        .iter()
                        .find(|s| s.scene_order == scene.scene_order);
                    let scene_location = harness_scene.map(|s| s.location_id.clone());

                    let research_tags = scene.research_tags.clone();
                    let explicit_query = scene.explicit_query.clone();

                    let pack = self
                        .call_tool::<_, spindle_core::models::ResearchPackForSceneOutput>(
                            "research_pack_for_scene",
                            &spindle_core::models::ResearchPackForSceneInput {
                                project_id: state.project_id.clone(),
                                branch_id: Some(state.active_branch_id.clone()),
                                scene_summary: Some(scene.summary.clone()),
                                scene_location,
                                character_ids: scene.character_ids.clone(),
                                tags: research_tags.clone(),
                                explicit_query: explicit_query.clone(),
                                limit: Some(10),
                            },
                        )
                        .await
                        .unwrap_or(spindle_core::models::ResearchPackForSceneOutput {
                            sources: vec![],
                            notes: vec![],
                            claims: vec![],
                        });

                    let research_pack_empty =
                        pack.sources.is_empty() && pack.notes.is_empty() && pack.claims.is_empty();

                    let research_tags_matched = research_pack_tags_match(&research_tags, &pack);

                    let (_, content_rating) =
                        spindle_core::models::planned_scene_location_and_rating(
                            scene.location_id.as_deref(),
                            scene.content_rating.as_ref(),
                            &scene.summary,
                            &scene.purpose,
                        );
                    planned_scenes.push(PlannedSceneSnapshot {
                        scene_order: scene.scene_order,
                        character_ids: scene.character_ids,
                        content_rating,
                        research_required: scene.research_required,
                        research_tags: scene.research_tags,
                        explicit_query,
                        research_pack_empty,
                        research_tags_matched,
                    });
                }

                chapter_plan = Some(ChapterPlanSnapshot {
                    plan_id: None,
                    synopsis: plan.synopsis,
                    pov_character_id: plan.pov_character_id,
                    scenes: planned_scenes,
                });
            }

            chapters.insert(
                chapter.chapter_number,
                ChapterSnapshot {
                    chapter_id: resource.chapter_id,
                    scenes,
                    chapter_plan,
                    draft_plan: None,
                },
            );
        }

        Ok(ProjectSnapshot {
            active_branch_id: active_branch.branch_id,
            active_branch_name: active_branch.name,
            chapters,
            summarized_chapters,
            author_reviews: Default::default(),
        })
    }

    pub async fn get_chapter_briefing(
        &self,
        input: &GetChapterBriefingInput,
    ) -> Result<GetChapterBriefingOutput> {
        if let Some(context) = &self.authoring_draft_context {
            let (briefing, observed_plan) = (context.briefing)(input.clone()).await?;
            anyhow::ensure!(
                observed_plan == context.plan,
                "authoring chapter plan changed while preparing the draft prompt"
            );
            return Ok(briefing);
        }
        self.call_tool("get_chapter_briefing", input).await
    }

    pub async fn get_scene_context(
        &self,
        input: &GetSceneContextInput,
    ) -> Result<SceneContextEnvelope> {
        self.call_tool("get_scene_context", input).await
    }

    pub async fn save_scene_draft(
        &self,
        input: &SaveSceneDraftInput,
    ) -> Result<SaveSceneDraftOutput> {
        self.call_tool("save_scene_draft", input).await
    }

    pub async fn commit_scene_changes(
        &self,
        input: &CommitSceneChangesInput,
    ) -> Result<CommitSceneChangesOutput> {
        self.call_tool("commit_scene_changes", input).await
    }

    pub async fn annotate_scene_beats(
        &self,
        input: &AnnotateSceneBeatsInput,
    ) -> Result<AnnotateSceneBeatsOutput> {
        self.call_tool("annotate_scene_beats", input).await
    }

    pub async fn mine_scene_canon(
        &self,
        input: &spindle_core::models::MineSceneCanonInput,
    ) -> Result<spindle_core::models::MineSceneCanonOutput> {
        self.call_tool("mine_scene_canon", input).await
    }

    pub async fn replan_chapter(
        &self,
        input: &spindle_core::models::ReplanChapterInput,
    ) -> Result<spindle_core::models::ReplanChapterOutput> {
        self.call_tool("replan_chapter", input).await
    }

    pub async fn save_summary(&self, input: &SaveSummaryInput) -> Result<SaveSummaryOutput> {
        self.call_tool("save_summary", input).await
    }

    /// True when the chapter_summary row with `chapter_summary_id` still exists
    /// for (book, chapter) on the project's active branch. Used by the
    /// save-summary step's stale-artifact guard (defect item 2): a summary
    /// artifact's save_summary_output is idempotency proof only while the row
    /// it references is really persisted.
    pub async fn chapter_summary_row_exists(
        &self,
        project_id: &str,
        book_number: i32,
        chapter_number: i32,
        chapter_summary_id: &str,
    ) -> Result<bool> {
        let summaries: Vec<ChapterSummaryRowResource> = self
            .read_json_resource(format!("bible://projects/{project_id}/chapter-summaries"))
            .await?;
        Ok(summaries.iter().any(|summary| {
            summary.book_number == book_number
                && summary.chapter_number == chapter_number
                && summary.id == chapter_summary_id
        }))
    }

    pub async fn check_consistency(
        &self,
        input: &CheckConsistencyInput,
    ) -> Result<CheckConsistencyOutput> {
        self.call_tool("check_consistency", input).await
    }

    pub async fn run_dual_persona_review(
        &self,
        input: &RunDualPersonaReviewInput,
    ) -> Result<RunDualPersonaReviewOutput> {
        self.call_tool("run_dual_persona_review", input).await
    }

    pub async fn create_save_point(
        &self,
        input: &CreateSavePointInput,
    ) -> Result<CreateSavePointOutput> {
        self.call_tool("create_save_point", input).await
    }

    pub(crate) async fn create_checkpoint_save_point(
        &self,
        request: &spindle_core::models::CreateSavePointRequest,
    ) -> Result<spindle_core::models::CreateSavePointResponse> {
        self.call_tool("create_save_point", request).await
    }

    pub async fn test_agent(&self, input: &TestAgentInput) -> Result<TestAgentOutput> {
        self.call_tool("test_agent", input).await
    }

    pub async fn continue_generation(
        &self,
        input: &ContinueGenerationInput,
    ) -> Result<ContinueGenerationOutput> {
        self.call_tool("continue_generation", input).await
    }

    pub async fn research_pack_for_scene(
        &self,
        input: &spindle_core::models::ResearchPackForSceneInput,
    ) -> Result<spindle_core::models::ResearchPackForSceneOutput> {
        self.call_tool("research_pack_for_scene", input).await
    }

    pub async fn read_text_resource(&self, uri: String) -> Result<String> {
        let result = self
            .client
            .peer()
            .read_resource(ReadResourceRequestParams::new(uri.clone()))
            .await
            .with_context(|| format!("resource read failed: {uri}"))?;
        let text = first_resource_text(&result.contents)
            .with_context(|| format!("resource returned no text payload: {uri}"))?;
        Ok(text.to_string())
    }

    pub async fn resolve_draft_route(
        &self,
        rating: Option<ContentRating>,
    ) -> Result<DraftRouteBinding> {
        self.resolve_draft_route_details(rating)
            .await
            .map(|(binding, _)| binding)
    }

    async fn resolve_draft_route_details(
        &self,
        rating: Option<ContentRating>,
    ) -> Result<(DraftRouteBinding, ModelRouteSummary)> {
        let routes: Vec<ModelRouteSummary> = self
            .read_json_resource("bible://system/model-routes".to_string())
            .await?;
        let routing: AgentRoutingConfigOutput = self
            .read_json_resource("bible://config/routing".to_string())
            .await?;
        let agents: ListAgentsOutput = self
            .read_json_resource("bible://config/agents".to_string())
            .await?;

        let (binding, route) =
            select_route_binding_for("draft", &routes, &routing, &agents, rating)?;
        Ok((binding, route.clone()))
    }

    pub(crate) async fn draft_dispatch_snapshot(
        &self,
        rating: &ContentRating,
    ) -> Result<spindle_core::models::DraftDispatchSnapshot> {
        self.read_json_resource(format!("bible://system/draft-dispatch/{}", rating.as_str()))
            .await
            .context("could not confirm the active draft dispatch configuration")
    }

    pub(crate) async fn resolve_revision_route(
        &self,
        rating: &ContentRating,
    ) -> Result<(
        DraftRouteBinding,
        spindle_core::models::DraftDispatchSnapshot,
    )> {
        let (binding, route) = self
            .resolve_draft_route_details(Some(rating.clone()))
            .await?;
        let snapshot = self.draft_dispatch_snapshot(rating).await?;
        anyhow::ensure!(
            snapshot.agent_id == binding.agent_id && snapshot.adapter_kind == route.adapter_kind,
            "draft dispatch configuration changed during route resolution; retry the revision"
        );
        Ok((binding, snapshot))
    }

    pub async fn resolve_extraction_route(
        &self,
        rating: Option<ContentRating>,
    ) -> Result<DraftRouteBinding> {
        let routes: Vec<ModelRouteSummary> = self
            .read_json_resource("bible://system/model-routes".to_string())
            .await?;
        let routing: AgentRoutingConfigOutput = self
            .read_json_resource("bible://config/routing".to_string())
            .await?;
        let agents: ListAgentsOutput = self
            .read_json_resource("bible://config/agents".to_string())
            .await?;

        select_extraction_route_binding(&routes, &routing, &agents, rating)
    }

    pub async fn list_all_tools(&self) -> Result<Vec<rmcp::model::Tool>> {
        self.client
            .peer()
            .list_all_tools()
            .await
            .context("list tools failed")
    }

    pub async fn call_tool<I, O>(&self, name: &str, input: &I) -> Result<O>
    where
        I: Serialize,
        O: DeserializeOwned,
    {
        // Both the typed methods and direct callers enter here. Check before
        // serializing a prompt or constructing a request, including on resume.
        if matches!(
            name,
            "test_agent" | "continue_generation" | "revise_generation"
        ) {
            ensure_model_dispatch(self.model_dispatch)?;
        }
        let result = self
            .client
            .peer()
            .call_tool(
                CallToolRequestParams::new(name.to_string())
                    .with_arguments(rmcp::model::object(serde_json::to_value(input)?)),
            )
            .await
            .with_context(|| format!("tool call failed: {name}"))?;
        parse_call_tool_result(name, &result)
    }

    pub async fn read_json_resource<T>(&self, uri: String) -> Result<T>
    where
        T: DeserializeOwned,
    {
        let result = self
            .client
            .peer()
            .read_resource(ReadResourceRequestParams::new(uri.clone()))
            .await
            .with_context(|| format!("resource read failed: {uri}"))?;
        let text = first_resource_text(&result.contents)
            .with_context(|| format!("resource returned no text payload: {uri}"))?;
        serde_json::from_str(text)
            .with_context(|| format!("resource payload was not valid JSON: {uri}"))
    }
}

fn select_route_binding_for<'a>(
    route_name: &str,
    routes: &'a [ModelRouteSummary],
    routing: &AgentRoutingConfigOutput,
    agents: &ListAgentsOutput,
    rating: Option<ContentRating>,
) -> Result<(DraftRouteBinding, &'a ModelRouteSummary)> {
    let requested_rating = rating.map(|rating| rating.as_str().to_string());
    let matched_rule = requested_rating
        .as_deref()
        .and_then(|rating| {
            routing.rules.iter().find(|rule| {
                rule.route_name == route_name && rule.rating.as_deref() == Some(rating)
            })
        })
        .or_else(|| {
            routing
                .rules
                .iter()
                .find(|rule| rule.route_name == route_name && rule.rating.is_none())
        })
        .with_context(|| format!("missing routing rule for route '{route_name}'"))?;

    let route = routes
        .iter()
        .find(|route| {
            route.route_name == route_name
                && route.rating.as_deref() == matched_rule.rating.as_deref()
        })
        .or_else(|| {
            routes
                .iter()
                .find(|route| route.route_name == route_name && route.rating.is_none())
        })
        .with_context(|| format!("missing model route named '{route_name}'"))?;
    if route.adapter_kind == "local" {
        anyhow::bail!(
            "{route_name} route resolves to local adapter {}; configure a real model before running the harness",
            route.model_name
        );
    }

    let agent = agents
        .agents
        .iter()
        .find(|agent| agent.id == matched_rule.agent_id)
        .with_context(|| {
            format!(
                "routing rule for {route_name} references unknown agent {}",
                matched_rule.agent_id
            )
        })?;
    if agent.status != spindle_core::models::AgentConfigStatus::Active {
        anyhow::bail!(
            "{route_name} agent {} is not active ({:?})",
            agent.id,
            agent.status
        );
    }
    if let Some(rating) = requested_rating.as_deref() {
        let covered = agent
            .ratings
            .iter()
            .any(|declared| declared.trim().eq_ignore_ascii_case(rating));
        if !covered {
            anyhow::bail!(
                "route `{route_name}` resolved to agent `{}`, which is not cleared for rating `{}`",
                agent.id,
                rating
            );
        }
    }
    let binding = DraftRouteBinding {
        route_name: route.route_name.clone(),
        agent_id: agent.id.clone(),
        rating: matched_rule.rating.clone().or(requested_rating),
        caller_should_send_brief: route.caller_should_send_brief,
    };
    Ok((binding, route))
}

#[cfg(test)]
fn select_draft_route_binding(
    routes: &[ModelRouteSummary],
    routing: &AgentRoutingConfigOutput,
    agents: &ListAgentsOutput,
    rating: Option<ContentRating>,
) -> Result<DraftRouteBinding> {
    select_route_binding_for("draft", routes, routing, agents, rating).map(|(binding, _)| binding)
}

fn select_extraction_route_binding(
    routes: &[ModelRouteSummary],
    routing: &AgentRoutingConfigOutput,
    agents: &ListAgentsOutput,
    rating: Option<ContentRating>,
) -> Result<DraftRouteBinding> {
    let mut reasons = Vec::new();
    for candidate in ["extract", "mine", "draft"] {
        match select_route_binding_for(candidate, routes, routing, agents, rating.clone()) {
            Ok((binding, _)) => return Ok(binding),
            Err(err) => reasons.push(format!("{candidate}: {err}")),
        }
    }
    let rating_label = rating
        .as_ref()
        .map(ContentRating::as_str)
        .unwrap_or("unspecified");
    anyhow::bail!(
        "no extraction route ([extract, mine, draft]) is cleared for rating `{rating_label}`: {}",
        reasons.join("; ")
    )
}

fn parse_call_tool_result<T>(tool_name: &str, result: &rmcp::model::CallToolResult) -> Result<T>
where
    T: DeserializeOwned,
{
    let first_text = result
        .content
        .iter()
        .find_map(|content| content.as_text().map(|text| text.text.as_str()))
        .context("tool returned no text content")?;
    if let Some(error) = first_text.strip_prefix("Error: ") {
        anyhow::bail!("tool {tool_name} returned error: {error}");
    }
    serde_json::from_str(first_text)
        .with_context(|| format!("tool {tool_name} returned non-JSON payload: {first_text:?}"))
}

fn first_resource_text(contents: &[ResourceContents]) -> Option<&str> {
    contents.iter().find_map(|content| match content {
        ResourceContents::TextResourceContents { text, .. } => Some(text.as_str()),
        _ => None,
    })
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("crate is nested under workspace root")
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SceneContextEnvelope {
    #[serde(default)]
    pub hard_constraints: Vec<HardConstraint>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub standards: String,
    pub novel: SceneContextNovelLayer,
    pub scene: SceneContextSceneLayer,
    pub budget: SceneContextBudgetMeta,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_shelf_digest: Option<spindle_core::style::antislop::CompactShelfDigest>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voice_samples: Vec<spindle_core::style::antislop::VoiceSample>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scene_negatives: Vec<spindle_core::style::antislop::SceneNegative>,
}

#[derive(Debug, Clone)]
pub struct DraftRouteBinding {
    pub route_name: String,
    pub agent_id: String,
    pub rating: Option<String>,
    pub caller_should_send_brief: bool,
}

#[derive(Debug, serde::Deserialize)]
struct ChapterScenesResource {
    #[allow(dead_code)]
    active_branch_id: String,
    #[allow(dead_code)]
    book_number: i32,
    #[allow(dead_code)]
    chapter_number: i32,
    chapter_id: String,
    #[allow(dead_code)]
    title: String,
    scenes: Vec<ChapterSceneResource>,
}

#[derive(Debug, serde::Deserialize)]
struct ChapterSceneResource {
    id: String,
    scene_order: i32,
}

#[derive(Debug, serde::Deserialize)]
struct ChapterSummaryResource {
    book_number: i32,
    chapter_number: i32,
}

#[derive(serde::Deserialize)]
struct ChapterSummaryRowResource {
    id: String,
    book_number: i32,
    chapter_number: i32,
}

/// True when the pack contains a tag related to any scene research tag.
///
/// Scene research tags are free text and may be multi-word. Matching uses the
/// same term normalization as research search, so `supply lines` clears a
/// pack containing `supply-lines`, and a multi-word tag clears when any of its
/// terms appears in the pack.
fn research_pack_tags_match(
    research_tags: &[String],
    pack: &spindle_core::models::ResearchPackForSceneOutput,
) -> bool {
    if research_tags.is_empty() {
        return true;
    }
    let available: Vec<String> = pack
        .sources
        .iter()
        .flat_map(|source| source.tags.iter().cloned())
        .chain(pack.notes.iter().flat_map(|note| note.tags.iter().cloned()))
        .chain(
            pack.claims
                .iter()
                .flat_map(|claim| claim.tags.iter().cloned()),
        )
        .collect();
    spindle_core::research_match::research_tags_overlap(research_tags, &available)
}

#[cfg(test)]
pub(crate) mod test_transport {
    use super::McpHarnessClient;
    use rmcp::{
        ErrorData, RoleServer, ServerHandler, ServiceExt,
        model::{
            CallToolRequestParams, CallToolResult, Content, InitializeResult, ServerCapabilities,
        },
        service::RequestContext,
    };
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    pub(crate) struct Recorder {
        calls: Arc<Mutex<Vec<CallToolRequestParams>>>,
        continuation: &'static str,
        rejected_tool: Option<&'static str>,
    }

    impl Recorder {
        pub(crate) fn with_continuation(output: &'static str) -> Self {
            Self {
                continuation: output,
                ..Self::default()
            }
        }

        pub(crate) fn rejecting(tool: &'static str) -> Self {
            Self {
                rejected_tool: Some(tool),
                ..Self::default()
            }
        }

        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap()
                .iter()
                .map(|request| request.name.to_string())
                .collect()
        }

        pub(crate) fn arguments(&self, index: usize) -> rmcp::model::JsonObject {
            self.calls.lock().unwrap()[index].arguments.clone().unwrap()
        }
    }

    impl ServerHandler for Recorder {
        fn get_info(&self) -> InitializeResult {
            InitializeResult::new(ServerCapabilities::builder().enable_tools().build())
        }

        async fn call_tool(
            &self,
            request: CallToolRequestParams,
            _context: RequestContext<RoleServer>,
        ) -> std::result::Result<CallToolResult, ErrorData> {
            self.calls.lock().unwrap().push(request.clone());
            if self.rejected_tool == Some(request.name.as_ref()) {
                return Ok(CallToolResult::error(vec![Content::text(
                    "Error: provider ended the completion before returning complete prose",
                )]));
            }
            let output = match request.name.as_ref() {
                "continue_generation" => {
                    serde_json::json!({"output":self.continuation,"truncated":false})
                }
                "mine_scene_canon" => {
                    serde_json::json!({"discarded_count":0,"superseded_count":0,"status":"staged"})
                }
                "replan_chapter" => {
                    serde_json::json!({"discarded_count":0,"superseded_count":0,"status":"no_targets"})
                }
                _ => serde_json::json!({"ok":true}),
            };
            Ok(CallToolResult::structured(output))
        }
    }

    pub(crate) async fn client(recorder: &Recorder) -> McpHarnessClient {
        let (client_io, server_io) = tokio::io::duplex(65536);
        let server = recorder.clone();
        tokio::spawn(async move {
            server
                .serve(server_io)
                .await
                .unwrap()
                .waiting()
                .await
                .unwrap();
        });
        McpHarnessClient {
            client: ().serve(client_io).await.unwrap(),
            model_dispatch: true,
            authoring_draft_writer: None,
            authoring_plan_revision: None,
            authoring_draft_context: None,
        }
    }
}

#[cfg(test)]
pub(crate) use tests::drafts::DraftFixture;

#[cfg(test)]
mod tests {
    use super::*;
    use spindle_core::models::{
        AgentConfigStatus, AgentHealthSummary, AgentRoutingRuleSummary, AgentSummary, ResearchNote,
        ResearchPackForSceneOutput,
    };

    fn route(name: &str, model: &str, rating: Option<&str>) -> ModelRouteSummary {
        ModelRouteSummary {
            route_name: name.to_string(),
            adapter_kind: "http".to_string(),
            model_name: model.to_string(),
            purpose: "drafting".to_string(),
            rating: rating.map(ToString::to_string),
            caller_should_send_brief: false,
        }
    }

    fn rule(agent_id: &str, rating: Option<&str>) -> AgentRoutingRuleSummary {
        rule_for_route("draft", agent_id, rating)
    }

    fn rule_for_route(
        route_name: &str,
        agent_id: &str,
        rating: Option<&str>,
    ) -> AgentRoutingRuleSummary {
        AgentRoutingRuleSummary {
            route_name: route_name.to_string(),
            agent_id: agent_id.to_string(),
            fallback_agent_id: None,
            purpose: Some("drafting".to_string()),
            system_prompt: None,
            max_tokens: None,
            temperature: None,
            stop: Vec::new(),
            rating: rating.map(ToString::to_string),
            reasoning_effort: None,
            adapter_kind: "http".to_string(),
            caller_should_send_brief: false,
        }
    }

    fn agent(id: &str) -> AgentSummary {
        agent_with_ratings(id, &["general", "teen", "mature", "explicit"])
    }

    fn agent_with_ratings(id: &str, ratings: &[&str]) -> AgentSummary {
        AgentSummary {
            id: id.to_string(),
            name: id.to_string(),
            provider: "test".to_string(),
            endpoint: "http://localhost".to_string(),
            model: id.to_string(),
            max_context: None,
            ratings: ratings.iter().map(|r| (*r).to_string()).collect(),
            quality_tier: None,
            capabilities: Vec::new(),
            notes: None,
            status: AgentConfigStatus::Active,
            health: AgentHealthSummary {
                checked: false,
                reachable: true,
                status_code: None,
                message: None,
            },
            route_names: vec!["draft".to_string()],
        }
    }

    #[test]
    fn select_draft_route_binding_prefers_explicit_override() {
        let routes = vec![
            route("draft", "default-model", None),
            route("draft", "explicit-model", Some("explicit")),
        ];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![
                rule("default-draft", None),
                rule("explicit-draft", Some("explicit")),
            ],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![
                agent_with_ratings("default-draft", &["general", "teen", "mature"]),
                agent_with_ratings("explicit-draft", &["explicit"]),
            ],
            config_error: None,
        };

        let binding =
            select_draft_route_binding(&routes, &routing, &agents, Some(ContentRating::Explicit))
                .unwrap();

        assert_eq!(binding.agent_id, "explicit-draft");
        assert_eq!(binding.rating.as_deref(), Some("explicit"));
    }

    #[test]
    fn select_draft_route_binding_falls_back_to_default_for_unmatched_rating() {
        let routes = vec![route("draft", "default-model", None)];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![rule("default-draft", None)],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![agent_with_ratings(
                "default-draft",
                &["general", "teen", "mature"],
            )],
            config_error: None,
        };

        let binding =
            select_draft_route_binding(&routes, &routing, &agents, Some(ContentRating::Mature))
                .unwrap();

        assert_eq!(binding.agent_id, "default-draft");
        assert_eq!(binding.rating.as_deref(), Some("mature"));
    }

    #[test]
    fn select_draft_route_binding_rejects_uncleared_default_fallback() {
        let routes = vec![route("draft", "default-model", None)];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![rule("default-draft", None)],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![agent_with_ratings(
                "default-draft",
                &["general", "teen", "mature"],
            )],
            config_error: None,
        };

        let err =
            select_draft_route_binding(&routes, &routing, &agents, Some(ContentRating::Explicit))
                .expect_err("uncleared default draft agent must be rejected for explicit rating");
        assert!(
            err.to_string().contains(
                "resolved to agent `default-draft`, which is not cleared for rating `explicit`"
            ),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn select_draft_route_binding_allows_shared_draft_research_agent() {
        let routes = vec![
            route("draft", "shared-model", None),
            route("research", "shared-model", None),
        ];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![
                rule_for_route("draft", "grok-local", None),
                rule_for_route("research", "grok-local", None),
            ],
        };
        let mut shared_agent = agent("grok-local");
        shared_agent.route_names = vec!["draft".to_string(), "research".to_string()];
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![shared_agent],
            config_error: None,
        };

        let binding = select_draft_route_binding(&routes, &routing, &agents, None).unwrap();

        assert_eq!(binding.agent_id, "grok-local");
        assert_eq!(binding.route_name, "draft");
        assert_eq!(binding.rating, None);
    }

    fn research_note_with_tags(tags: &[&str]) -> ResearchNote {
        ResearchNote {
            id: format!("research_note:{}", tags.join("-")),
            project_id: "project:test".to_string(),
            source_id: None,
            branch_id: None,
            note: "A captured note.".to_string(),
            quote: None,
            locator: None,
            tags: tags.iter().map(|tag| (*tag).to_string()).collect(),
            created_at: 0,
            updated_at: 0,
        }
    }

    fn pack_with_note_tags(tags: &[&[&str]]) -> ResearchPackForSceneOutput {
        ResearchPackForSceneOutput {
            sources: Vec::new(),
            notes: tags
                .iter()
                .map(|note_tags| research_note_with_tags(note_tags))
                .collect(),
            claims: Vec::new(),
        }
    }

    #[test]
    fn research_gate_clears_when_multi_word_scene_tags_partially_match_pack_tags() {
        let research_tags = vec![
            "army camp".to_string(),
            "winter quarters".to_string(),
            "camp guards".to_string(),
            "supply lines".to_string(),
        ];
        let pack = pack_with_note_tags(&[&["supply-lines"], &["camp"], &["army"]]);

        assert!(research_pack_tags_match(&research_tags, &pack));
    }

    #[test]
    fn research_gate_stays_blocked_without_related_pack_tags() {
        let pack = pack_with_note_tags(&[&["camp"], &["army"]]);

        assert!(!research_pack_tags_match(
            &["winter quarters".to_string()],
            &pack
        ));
    }

    #[test]
    fn research_gate_without_research_tags_never_blocks() {
        let pack = pack_with_note_tags(&[]);

        assert!(research_pack_tags_match(&[], &pack));
    }

    #[test]
    fn select_extraction_route_binding_prefers_extract_when_cleared() {
        let routes = vec![
            route("extract", "extract-model", None),
            route("mine", "mine-model", None),
            route("draft", "draft-model", None),
        ];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![
                rule_for_route("extract", "extractor", None),
                rule_for_route("mine", "miner", None),
                rule_for_route("draft", "drafter", None),
            ],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![agent("extractor"), agent("miner"), agent("drafter")],
            config_error: None,
        };

        let binding = select_extraction_route_binding(
            &routes,
            &routing,
            &agents,
            Some(ContentRating::General),
        )
        .unwrap();

        assert_eq!(binding.route_name, "extract");
        assert_eq!(binding.agent_id, "extractor");
    }

    #[test]
    fn select_extraction_route_binding_skips_uncleared_extract_to_explicit_mine() {
        let routes = vec![
            route("extract", "general-extract", None),
            route("mine", "explicit-mine", Some("explicit")),
            route("draft", "explicit-draft", Some("explicit")),
        ];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![
                rule_for_route("extract", "safe-only", None),
                rule_for_route("mine", "venice-mine", Some("explicit")),
                rule_for_route("draft", "venice-draft", Some("explicit")),
            ],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![
                agent_with_ratings("safe-only", &["general", "teen", "mature"]),
                agent_with_ratings("venice-mine", &["general", "explicit"]),
                agent_with_ratings("venice-draft", &["explicit"]),
            ],
            config_error: None,
        };

        let binding = select_extraction_route_binding(
            &routes,
            &routing,
            &agents,
            Some(ContentRating::Explicit),
        )
        .unwrap();

        assert_eq!(binding.route_name, "mine");
        assert_eq!(binding.agent_id, "venice-mine");
        assert_eq!(binding.rating.as_deref(), Some("explicit"));
    }

    #[test]
    fn select_extraction_route_binding_fails_closed_when_none_cleared_for_explicit() {
        let routes = vec![
            route("extract", "general-extract", None),
            route("mine", "general-mine", None),
            route("draft", "general-draft", None),
        ];
        let routing = AgentRoutingConfigOutput {
            source_path: None,
            health_checks_enabled: false,
            rules: vec![
                rule_for_route("extract", "safe-agent", None),
                rule_for_route("mine", "safe-agent", None),
                rule_for_route("draft", "safe-agent", None),
            ],
        };
        let agents = ListAgentsOutput {
            source_path: None,
            health_checks_enabled: false,
            agents: vec![agent_with_ratings(
                "safe-agent",
                &["general", "teen", "mature"],
            )],
            config_error: None,
        };

        let err = select_extraction_route_binding(
            &routes,
            &routing,
            &agents,
            Some(ContentRating::Explicit),
        )
        .expect_err("explicit extraction must fail closed when no route is cleared");
        assert!(err.to_string().contains("explicit"), "err: {err:#}");
    }

    #[test]
    fn model_dispatch_guard_refuses_only_when_turned_off() {
        assert!(ensure_model_dispatch(true).is_ok());
        let err = ensure_model_dispatch(false).expect_err("CLI clients must refuse test_agent");
        let message = err.to_string();
        assert!(
            message.contains("authoring_start_run"),
            "message: {message}"
        );
        assert!(message.contains("test_agent"), "message: {message}");
        // The chapter-summary step falls back to a deterministic summary only
        // on rating-clearance errors; this refusal must not look like one.
        let lowered = message.to_ascii_lowercase();
        assert!(!lowered.contains("not cleared for rating"));
        assert!(!lowered.contains("no model route resolves for `draft`"));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cli_dispatch_guard_blocks_continuation_before_transport() {
        let recorder = test_transport::Recorder::with_continuation(" and the bell rang");
        let client = test_transport::client(&recorder).await;
        let continuation: ContinueGenerationInput = serde_json::from_value(serde_json::json!({
            "route": "draft",
            "rating": "general",
            "original_prompt": "Write a sentence",
            "prior_output": "She counted the steps"
        }))
        .unwrap();

        assert_eq!(
            client
                .continue_generation(&continuation)
                .await
                .unwrap()
                .output,
            " and the bell rang"
        );
        let client = client.without_model_dispatch();
        let blocked = client.continue_generation(&continuation).await;
        assert_eq!(
            recorder.calls(),
            ["continue_generation"],
            "the CLI-mode client started a second model dispatch"
        );
        assert_eq!(
            blocked
                .expect_err("CLI-mode continuation should be refused")
                .to_string(),
            CLI_MODEL_STEP_UNAVAILABLE
        );
        client.client.cancel().await.unwrap();
    }

    pub(crate) mod drafts;
}
