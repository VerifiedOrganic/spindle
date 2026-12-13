use anyhow::Context;
use rmcp::model::{
    AnnotateAble, ListResourceTemplatesResult, ListResourcesResult, RawResource,
    RawResourceTemplate, ReadResourceResult, Resource, ResourceContents,
};
use spindle_adapters::sqlite::SqliteSpindleService as SpindleService;
use spindle_adapters::{get_reference, get_skill, list_references, list_skills};

use crate::json_utils::flatten_record_ids;

#[derive(Clone)]
pub struct ResourceRouter {
    service: SpindleService,
}

impl ResourceRouter {
    pub fn new(service: SpindleService) -> Self {
        Self { service }
    }

    pub async fn list_resources(&self) -> anyhow::Result<ListResourcesResult> {
        let mut resources: Vec<Resource> = list_skills()
            .iter()
            .map(|skill| {
                RawResource::new(
                    format!("bible://skills/{}", skill.name),
                    skill.name.to_string(),
                )
                .with_description(format!("Embedded skill: {}", skill.name))
                .with_mime_type("text/markdown")
                .no_annotation()
            })
            .collect();

        resources.extend(list_references().iter().map(|reference| {
            RawResource::new(
                format!("bible://references/{}", reference.name),
                reference.name.to_string(),
            )
            .with_description(format!("Craft reference: {}", reference.name))
            .with_mime_type("text/markdown")
            .no_annotation()
        }));

        resources.push(RawResource::new("bible://contracts/tools/v1", "full response contracts v1")
            .with_description("Optional full JSON Schemas for large tool results; does not enable tools or load project data.")
            .with_mime_type("application/json").no_annotation());

        resources.push(
            RawResource::new("bible://system/model-routes", "model routes")
                .with_description("Configured model routes. Resource-only read; use configure_agents tool to reload from config.")
                .with_mime_type("application/json")
                .no_annotation(),
        );
        resources.push(
            RawResource::new("bible://config/agents", "agent config")
                .with_description(
                    "Configured model agents without secrets. Tool equivalent: list_agents.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
        );
        resources.push(
            RawResource::new("bible://config/routing", "route config")
                .with_description("Configured model route assignments. Resource-only read.")
                .with_mime_type("application/json")
                .no_annotation(),
        );

        resources.push(
            RawResource::new("bible://projects", "all projects")
                .with_description(
                    "List all projects. Tool equivalent: list_projects. Resource provides \
                     cached project list for stable browsing; tool is preferred for dynamic \
                     operations.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
        );

        for project_id in self.service.list_project_ids().await? {
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/books"),
                    format!("project {project_id} books"),
                )
                .with_description("Books with chapter/scene counts. Tool equivalent: list_book_chapters returns chapters for a specific book. Use create_book to add books.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/chapters"),
                    format!("project {project_id} chapters"),
                )
                .with_description("Chapters with nested ordered scene spines. Resource-only read; use create_chapter tool to add chapters.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/characters"),
                    format!("project {project_id} characters"),
                )
                .with_description("Character entity list. Resource-only read; use create_character or update_entity tools to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/locations"),
                    format!("project {project_id} locations"),
                )
                .with_description("Location entity list. Resource-only read; use create_location or update_entity tools to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/world-rules"),
                    format!("project {project_id} world rules"),
                )
                .with_description(
                    "World rule list. Resource-only read; use create_world_rule tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/factions"),
                    format!("project {project_id} factions"),
                )
                .with_description(
                    "Faction entity list. Resource-only read; use create_faction tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/plot-lines"),
                    format!("project {project_id} plot lines"),
                )
                .with_description(
                    "Plot line list. Resource-only read; use create_plot_line tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/conflicts"),
                    format!("project {project_id} conflicts"),
                )
                .with_description(
                    "Paginated conflict list (first page by default). Use the conflicts resource template for page navigation, or create_conflict to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/themes"),
                    format!("project {project_id} themes"),
                )
                .with_description("Theme list. Resource-only read; use create_theme tool to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/motifs"),
                    format!("project {project_id} motifs"),
                )
                .with_description("Motif list. Resource-only read; use create_motif tool to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/narrative-promises"),
                    format!("project {project_id} narrative promises"),
                )
                .with_description("Narrative promise list. Resource-only read; use create_narrative_promise or update_promise_status tools to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/pacing/overview"),
                    format!("project {project_id} pacing overview"),
                )
                .with_description("Pacing overview with arc progress and constraints. Resource-only read; use create_pacing_config or set_arc_pacing_constraints tools to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/chapter-summaries"),
                    format!("project {project_id} chapter summaries"),
                )
                .with_description(
                    "Saved chapter summaries. Resource-only read; use save_summary tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/research-log"),
                    format!("project {project_id} research log"),
                )
                .with_description("Paginated research log entries. Use the research-log resource template for page navigation, or the research_query tool for new queries.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/research"),
                    format!("project {project_id} research"),
                )
                .with_description("Concise list of all sources, notes, and claims in the project-local research library.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/research/tags"),
                    format!("project {project_id} research tags"),
                )
                .with_description("All unique tags used in the project-local research library.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/research/usage"),
                    format!("project {project_id} research usage"),
                )
                .with_description(
                    "Durable research usage records for drafted scenes in this project.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/reader-contract"),
                    format!("project {project_id} reader contract"),
                )
                .with_description("The active-branch reader contract. Resource-only read.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/branches"),
                    format!("project {project_id} branches"),
                )
                .with_description("Branch list for the project. Resource-only read; write operations are create_branch and switch_branch tools.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/continuity/health"),
                    format!("project {project_id} continuity health"),
                )
                .with_description("Continuity health summary for the active branch, including validator cache state, branch lineage, orphaned temporal interventions, and duplicate canonical fact keys.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/future-knowledge"),
                    format!("project {project_id} future knowledge"),
                )
                .with_description("Paginated future knowledge records (first page by default). Use the future-knowledge resource template for page navigation, or create_future_knowledge to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/timeline-events"),
                    format!("project {project_id} timeline events"),
                )
                .with_description("Paginated timeline event list (first page by default). Use the timeline-events resource template for page navigation, or create_timeline_event to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/timeline-graph/mermaid"),
                    format!("project {project_id} timeline graph"),
                )
                .with_description("Markdown Mermaid graph of project branches, save points, timeline events, and temporal interventions.")
                .with_mime_type("text/markdown")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/temporal-interventions"),
                    format!("project {project_id} temporal interventions"),
                )
                .with_description("Paginated temporal intervention list (first page by default). Use the temporal-interventions resource template for page navigation, or create_temporal_intervention to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/system-overlays"),
                    format!("project {project_id} system overlays"),
                )
                .with_description("System overlay list. Resource-only read; use create_system_overlay tool to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/dual-persona-reviews"),
                    format!("project {project_id} dual persona reviews"),
                )
                .with_description("Paginated dual persona review list (first page by default). Use the dual-persona-reviews resource template for page navigation, or run_dual_persona_review to create reviews.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/relationships"),
                    format!("project {project_id} relationships"),
                )
                .with_description("Paginated relationship list for the active branch (first page by default). Use the relationships resource template for page navigation, or create_relationship/update_relationship to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/character-arcs"),
                    format!("project {project_id} character arcs"),
                )
                .with_description("Character arc list with pacing. Resource-only read; use create_character_arc tool to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/religions"),
                    format!("project {project_id} religions"),
                )
                .with_description(
                    "Religion entity list. Resource-only read; use create_religion tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/economies"),
                    format!("project {project_id} economies"),
                )
                .with_description(
                    "Economy entity list. Resource-only read; use create_economy tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );
            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/terms"),
                    format!("project {project_id} terms"),
                )
                .with_description(
                    "Glossary term list. Resource-only read; use create_term tool to write.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );

            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/style-profiles"),
                    format!("project {project_id} derived style profiles"),
                )
                .with_description("Style profile summaries list derived from user-provided Markdown. Resource-only read; use create_style_profile_from_markdown tool to write.")
                .with_mime_type("application/json")
                .no_annotation(),
            );

            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/style-profile-applications"),
                    format!("project {project_id} applied style profile history"),
                )
                .with_description(
                    "List the history of applied style profiles and their rollback status.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );

            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/style-revision-patch-audits"),
                    format!("project {project_id} style revision patch audit history"),
                )
                .with_description(
                    "List the history of applied style revision patches and their rollback status.",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            );

            resources.push(
                RawResource::new(
                    format!("bible://projects/{project_id}/imports"),
                    format!("project {project_id} import sessions"),
                )
                .with_description("Import session summaries. Resource-only read; use import_manuscript tool to create sessions and import_status tool for dynamic queries.")
                .with_mime_type("application/json")
                .no_annotation(),
            );

            let imports = self
                .service
                .read_project_resource(&project_id, "imports")
                .await?;
            let sessions: Vec<spindle_core::models::ImportSessionSummary> =
                serde_json::from_value(imports).unwrap_or_default();
            for session in sessions {
                let session_id = session.session_id;
                resources.push(
                    RawResource::new(
                        format!("bible://projects/{project_id}/imports/{session_id}"),
                        format!("import {session_id} summary"),
                    )
                    .with_description(format!(
                        "Import session {session_id} summary. Tool equivalent: import_status."
                    ))
                    .with_mime_type("application/json")
                    .no_annotation(),
                );
                for (suffix, label) in [
                    ("summary", "summary"),
                    ("structure", "structure"),
                    ("entity-extraction", "entity extraction"),
                    ("entity-consolidation", "entity consolidation"),
                    ("characters", "characters"),
                    ("world", "world"),
                    ("narrative", "narrative"),
                    ("resume-snapshot", "resume snapshot"),
                    ("review-items", "review items"),
                    ("hydration-report", "hydration report"),
                ] {
                    resources.push(
                        RawResource::new(
                            format!("bible://projects/{project_id}/imports/{session_id}/{suffix}"),
                            format!("import {session_id} {label}"),
                        )
                        .with_description(format!(
                            "Import session {session_id} {label} resource. Read-only detail view for the manuscript import pipeline."
                        ))
                        .with_mime_type("application/json")
                        .no_annotation(),
                    );
                }
            }
        }

        Ok(ListResourcesResult::with_all_items(resources))
    }

    pub fn list_resource_templates(&self) -> ListResourceTemplatesResult {
        ListResourceTemplatesResult::with_all_items(vec![
            RawResourceTemplate::new("bible://contracts/tools/v1/{name}", "full response schema v1")
                .with_description("Full JSON Schema for an explicitly referenced result type. Names are listed in bible://contracts/tools/v1.")
                .with_mime_type("application/schema+json").no_annotation(),
            RawResourceTemplate::new("bible://{table}:{id}", "direct entity record")
                .with_description(
                    "Read a single persisted entity by record id. Resource-only: stable cached \
                     lookup. Examples: bible://world_rule:abc123, bible://character:mara, \
                     bible://scene:xyz789",
                )
                .with_mime_type("application/json")
                .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/style-profiles/{profile_id}",
                "derived style profile card detail",
            )
            .with_description(
                "Read the complete derived style profile card detail, including synthesized guidance and model receipt. Resource-only read; use get_style_profile tool for direct tool invocation.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/style-profiles/{profile_id}/sources",
                "derived style profile sources",
            )
            .with_description(
                "Read the list of sources for a derived style profile including metadata fingerprints. Exposes metadata only, never raw prose.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/style-profiles/{profile_id}/refresh-preview",
                "derived style profile refresh preview",
            )
            .with_description(
                "Read a preview refresh output comparing the old profile to a newly built candidate. Exposes metadata only, never raw prose.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/chapters/{book_number}/{chapter_number}/scenes",
                "chapter scenes",
            )
            .with_description(
                "Read the active-branch scenes for a specific chapter, including scene ids, scene_order, and summaries. \
                 Tool equivalent: list_chapter_scenes. Resource provides cached scene spines; tool requires explicit parameters.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/scene-delete-impact/{book_number}/{chapter_number}/{scene_order}",
                "scene delete impact",
            )
            .with_description(
                "Read a deletion-impact audit for the active-branch scene at a given book/chapter/scene position. Resource-only cached read.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/scene-move-impact/{from_book_number}/{from_chapter_number}/{from_scene_order}/{to_book_number}/{to_chapter_number}/{to_scene_order}",
                "scene move impact",
            )
            .with_description(
                "Read a move-impact audit for relocating an active-branch scene from one story position to another. Resource-only cached read.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/research-log/{offset}/{limit}",
                "research log page",
            )
            .with_description(
                "Read a paginated slice of persisted research_query entries for a project, newest first. Resource-only cached read; use research_query tool for new queries.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/research",
                "research library",
            )
            .with_description(
                "Read all sources, notes, and claims from the project-local research library.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/research/tags",
                "research tags",
            )
            .with_description(
                "Read all unique tags used in the project-local research library.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/research/usage",
                "research usage log",
            )
            .with_description(
                "Read all durable research usage records for a project.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/research/usage/{scene_id}",
                "research usage for scene",
            )
            .with_description(
                "Read all durable research usage records for a specific scene.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/conflicts/{offset}/{limit}",
                "conflicts page",
            )
            .with_description(
                "Read a paginated slice of persisted conflict records for a project. Resource-only cached read; use create_conflict to write.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/future-knowledge/{offset}/{limit}",
                "future knowledge page",
            )
            .with_description(
                "Read a paginated slice of persisted future knowledge records for a project. Resource-only cached read; use create_future_knowledge to write.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/timeline-events/{offset}/{limit}",
                "timeline events page",
            )
            .with_description(
                "Read a paginated slice of persisted timeline events for a project in story order. Resource-only cached read; use create_timeline_event to write.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/temporal-interventions/{offset}/{limit}",
                "temporal interventions page",
            )
            .with_description(
                "Read a paginated slice of persisted temporal intervention records for a project. Resource-only cached read; use create_temporal_intervention to write.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/dual-persona-reviews/{offset}/{limit}",
                "dual persona reviews page",
            )
            .with_description(
                "Read a paginated slice of persisted dual persona reviews for a project, newest first. Resource-only cached read; use run_dual_persona_review to create reviews.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
            RawResourceTemplate::new(
                "bible://projects/{project_id}/relationships/{offset}/{limit}",
                "relationships page",
            )
            .with_description(
                "Read a paginated slice of persisted active-branch relationships for a project. Resource-only cached read; use create_relationship or update_relationship to write.",
            )
            .with_mime_type("application/json")
            .no_annotation(),
        ])
    }

    pub async fn read_resource(&self, uri: &str) -> anyhow::Result<ReadResourceResult> {
        if uri == "bible://contracts/tools/v1" {
            let content = serde_json::to_string_pretty(&crate::tools::response_contract_index())?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }
        if uri.starts_with("bible://contracts/") {
            let name = uri
                .strip_prefix("bible://contracts/tools/v1/")
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "unknown response contract version; use bible://contracts/tools/v1"
                    )
                })?;
            let schema = crate::tools::response_contract(name).ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown v1 response contract: {name}; use bible://contracts/tools/v1"
                )
            })?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(serde_json::to_string_pretty(schema)?, uri)
                    .with_mime_type("application/schema+json"),
            ]));
        }
        if let Some(name) = uri.strip_prefix("bible://skills/") {
            let skill = get_skill(name)
                .ok_or_else(|| anyhow::anyhow!("skill resource not found: {uri}"))?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(skill.markdown, uri).with_mime_type("text/markdown"),
            ]));
        }

        if let Some(name) = uri.strip_prefix("bible://references/") {
            let reference = get_reference(name)
                .ok_or_else(|| anyhow::anyhow!("reference resource not found: {uri}"))?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(reference.markdown, uri).with_mime_type("text/markdown"),
            ]));
        }

        if let Some(rating) = uri.strip_prefix("bible://system/draft-dispatch/") {
            let rating = serde_json::from_value(serde_json::Value::String(rating.to_owned()))?;
            let content = serde_json::to_string(&self.service.draft_dispatch_snapshot(rating)?)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        if uri == "bible://system/model-routes" {
            let content = serde_json::to_string_pretty(&self.service.model_routes()?)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        if uri == "bible://config/agents" {
            let content = serde_json::to_string_pretty(&self.service.list_agents()?)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        if uri == "bible://config/routing" {
            let content = serde_json::to_string_pretty(&self.service.agent_routing_config()?)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        if uri == "bible://projects" {
            let projects = self.service.list_projects().await?;
            let content = serde_json::to_string_pretty(&projects)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        // Direct entity lookup: bible://{table}:{id}
        if let Some(record_id_str) = uri.strip_prefix("bible://")
            && record_id_str.contains(':')
            && !record_id_str.contains('/')
        {
            let mut value =
                serde_json::to_value(&self.service.read_entity_by_id(record_id_str).await?)?;
            flatten_record_ids(&mut value);
            let content = serde_json::to_string_pretty(&value)?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        if let Some(project_id) = uri
            .strip_prefix("bible://projects/")
            .and_then(|rest| rest.strip_suffix("/timeline-graph/mermaid"))
        {
            let content = self
                .service
                .timeline_graph_mermaid_resource(project_id)
                .await?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("text/markdown"),
            ]));
        }

        if let Some(rest) = uri.strip_prefix("bible://projects/") {
            let parts = rest
                .split_once('/')
                .context("project resource is missing a path")?;
            let project_part = parts.0;
            let resource_path = parts.1;
            if resource_path.is_empty() {
                anyhow::bail!("invalid project resource uri: {uri}");
            }

            let mut value = self
                .service
                .read_project_resource(project_part, resource_path)
                .await?;
            flatten_record_ids(&mut value);
            let content = serde_json::to_string_pretty(&value)?;

            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(content, uri).with_mime_type("application/json"),
            ]));
        }

        anyhow::bail!("resource not found: {uri}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spindle_adapters::sqlite::{Repository, SqlitePool};
    use spindle_core::models::{
        ContentRating, CreateProjectInput, ReaderContract, SaveSceneDraftInput,
    };
    use tempfile::TempDir;

    async fn fresh_router() -> (TempDir, ResourceRouter, String) {
        let tmp = TempDir::new().unwrap();
        let pool = SqlitePool::open(&tmp.path().join("resources.db"))
            .await
            .unwrap();
        let data_dir = tmp.path().join("data");
        std::fs::create_dir_all(&data_dir).unwrap();
        let service = SpindleService::new(Repository::new(pool, data_dir));
        let project = service
            .create_project(CreateProjectInput {
                name: "Resource Router".to_string(),
                project_type: "novel".to_string(),
                genre: "fantasy".to_string(),
                reader_contract: ReaderContract {
                    promise: "resources expose continuity state".to_string(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap();
        (tmp, ResourceRouter::new(service), project.project_id)
    }

    #[tokio::test]
    async fn direct_scene_resource_includes_saved_prose() {
        let (_tmp, router, project_id) = fresh_router().await;
        let saved = router
            .service
            .save_scene_draft(SaveSceneDraftInput {
                save_operation: None,
                authorship: Default::default(),
                project_id,
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 1,
                full_text: "Mara stood at the Ash Gate, listening for the old bell.".to_string(),
                summary: "Mara waits at the gate.".to_string(),
                content_rating: ContentRating::General,
                tone: Some("grim".to_string()),
                generation_id: None,
                source_path: None,
                location_id: None,
                research_source_ids: Vec::new(),
                research_note_ids: Vec::new(),
                research_claim_ids: Vec::new(),
                research_query_pack_input: None,
                research_context_hash: None,
                knowledge_learned: Vec::new(),
            })
            .await
            .unwrap();

        let uri = format!("bible://{}", saved.scene_id);
        let read = router.read_resource(&uri).await.unwrap();
        let text = match &read.contents[0] {
            ResourceContents::TextResourceContents { text, .. } => text,
            ResourceContents::BlobResourceContents { .. } => {
                panic!("scene resource should be json text")
            }
        };
        let value: serde_json::Value = serde_json::from_str(text).unwrap();

        assert_eq!(value["id"].as_str(), Some(saved.scene_id.as_str()));
        assert_eq!(value["table"].as_str(), Some("scene"));
        assert_eq!(
            value["full_text"].as_str(),
            Some("Mara stood at the Ash Gate, listening for the old bell.")
        );
        assert_eq!(value["summary"].as_str(), Some("Mara waits at the gate."));
        assert_eq!(value["book_number"].as_i64(), Some(1));
        assert_eq!(value["chapter_number"].as_i64(), Some(1));
        assert_eq!(value["scene_order"].as_i64(), Some(1));
        assert_eq!(value["word_count"].as_u64(), Some(11));
    }

    #[tokio::test]
    async fn timeline_graph_resource_is_listed_and_read_as_markdown() {
        let (_tmp, router, project_id) = fresh_router().await;
        let uri = format!("bible://projects/{project_id}/timeline-graph/mermaid");

        let resources = router.list_resources().await.unwrap();
        let listed = resources
            .resources
            .iter()
            .find(|resource| resource.uri == uri)
            .expect("timeline graph resource should be listed");
        assert_eq!(listed.mime_type.as_deref(), Some("text/markdown"));

        let read = router.read_resource(&uri).await.unwrap();
        assert_eq!(read.contents.len(), 1);
        match &read.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("text/markdown"));
                assert!(text.starts_with("```mermaid\nflowchart LR\n"));
                assert!(text.ends_with("```\n"));
                assert_eq!(text.matches("```").count(), 2);
                assert!(!text.trim_start().starts_with('{'));
            }
            ResourceContents::BlobResourceContents { .. } => {
                panic!("timeline graph resource should be text")
            }
        }

        let branches_uri = format!("bible://projects/{project_id}/branches");
        let branches = router.read_resource(&branches_uri).await.unwrap();
        match &branches.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert!(text.trim_start().starts_with('['));
            }
            ResourceContents::BlobResourceContents { .. } => {
                panic!("branches resource should be text")
            }
        }
    }

    #[tokio::test]
    async fn research_resources_are_listed_and_readable() {
        let (_tmp, router, project_id) = fresh_router().await;
        let research_uri = format!("bible://projects/{project_id}/research");
        let tags_uri = format!("bible://projects/{project_id}/research/tags");

        let resources = router.list_resources().await.unwrap();
        assert!(resources.resources.iter().any(|r| r.uri == research_uri));
        assert!(resources.resources.iter().any(|r| r.uri == tags_uri));

        let res = router.read_resource(&research_uri).await.unwrap();
        match &res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert!(text.contains("sources"));
                assert!(text.contains("notes"));
                assert!(text.contains("claims"));
            }
            _ => panic!("expected text resource"),
        }

        let tags_res = router.read_resource(&tags_uri).await.unwrap();
        match &tags_res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert_eq!(text.trim(), "[]");
            }
            _ => panic!("expected text resource"),
        }

        let usage_uri = format!("bible://projects/{project_id}/research/usage");
        assert!(resources.resources.iter().any(|r| r.uri == usage_uri));

        let usage_res = router.read_resource(&usage_uri).await.unwrap();
        match &usage_res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert!(text.contains("[]"));
            }
            _ => panic!("expected text resource"),
        }
    }

    #[tokio::test]
    async fn style_resources_are_listed_and_readable() {
        let (_tmp, router, project_id) = fresh_router().await;
        let style_uri = format!("bible://projects/{project_id}/style-profiles");
        let style_applications_uri =
            format!("bible://projects/{project_id}/style-profile-applications");
        let style_patch_audits_uri =
            format!("bible://projects/{project_id}/style-revision-patch-audits");
        let resources = router.list_resources().await.unwrap();
        assert!(resources.resources.iter().any(|r| r.uri == style_uri));
        assert!(
            resources
                .resources
                .iter()
                .any(|r| r.uri == style_applications_uri)
        );
        assert!(
            resources
                .resources
                .iter()
                .any(|r| r.uri == style_patch_audits_uri)
        );

        let res = router.read_resource(&style_uri).await.unwrap();
        match &res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert_eq!(text.trim(), "[]");
            }
            _ => panic!("expected text resource"),
        }

        let res = router.read_resource(&style_applications_uri).await.unwrap();
        match &res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert_eq!(text.trim(), "[]");
            }
            _ => panic!("expected text resource"),
        }

        let res = router.read_resource(&style_patch_audits_uri).await.unwrap();
        match &res.contents[0] {
            ResourceContents::TextResourceContents {
                mime_type, text, ..
            } => {
                assert_eq!(mime_type.as_deref(), Some("application/json"));
                assert_eq!(text.trim(), "[]");
            }
            _ => panic!("expected text resource"),
        }
    }
}
