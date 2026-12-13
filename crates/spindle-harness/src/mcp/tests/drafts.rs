//! An in-process tool server for draft, continuation, extraction and save tests.
use super::*;
use crate::execution::{
    HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID as PROSE,
    HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID as EXTRACT,
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolResult, InitializeResult, ListToolsResult, PaginatedRequestParams,
        ReadResourceResult, ServerCapabilities, Tool,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct DraftFixture {
    pub pull: bool,
    pub refuse_save: bool,
    pub refuse_extraction: bool,
    pub fail_check: bool,
    pub clear_check: bool,
    pub interrupt: bool,
    pub lose_save_response: bool,
    pub source_revision: &'static str,
    pub source_text: Option<&'static str>,
    pub source_rating: &'static str,
    pub source_scene_order: i32,
    pub writer_skill: &'static str,
    pub briefing_markdown: &'static str,
    pub briefing_outline: Option<Value>,
    pub briefing_plan: Option<Value>,
    pub briefing_facts: Vec<Value>,
    pub prepared_context: Option<Value>,
    pub advertise_guarded_prepare: bool,
    pub echo_prepare_request: bool,
    pub current_guard_token: Option<&'static str>,
    pub routed_reply: Option<&'static str>,
    pub finding: &'static str,
    pub persisted_plan: Option<&'static str>,
    pub configured_model: &'static str,
    pub reconfigure_during_dispatch: bool,
    accepted: Arc<Mutex<Vec<(Value, Value)>>>,
    context: Value,
    calls: Arc<Mutex<Vec<(String, Value)>>>,
}

impl DraftFixture {
    pub fn new(pull: bool, context: Value) -> Self {
        Self {
            pull,
            context,
            refuse_save: false,
            refuse_extraction: false,
            fail_check: false,
            clear_check: false,
            interrupt: false,
            lose_save_response: false,
            source_revision: "before-save",
            source_text: Some("Prior prose."),
            source_rating: "Mature",
            source_scene_order: 1,
            writer_skill: "Finish with a concrete action.",
            briefing_markdown: "Close the shop.",
            briefing_outline: None,
            briefing_plan: None,
            briefing_facts: Vec::new(),
            prepared_context: None,
            advertise_guarded_prepare: true,
            echo_prepare_request: false,
            current_guard_token: None,
            routed_reply: None,
            finding: "Use a concrete ending.",
            persisted_plan: None,
            configured_model: "fixture-v1",
            reconfigure_during_dispatch: false,
            accepted: Default::default(),
            calls: Default::default(),
        }
    }

    pub fn calls(&self, name: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, args)| args.clone())
            .collect()
    }

    pub fn accepted_saves(&self) -> Vec<Value> {
        self.accepted
            .lock()
            .unwrap()
            .iter()
            .map(|(args, _)| args.clone())
            .collect()
    }

    fn guard_refuses(&self, prompt: &str) -> bool {
        self.current_guard_token.is_some_and(|current_token| {
            let manifest = prompt.split_once("Scene manifest:\n").unwrap().1;
            let manifest: Value =
                serde_json::from_str(manifest.split_once("\n\n").unwrap().0).unwrap();
            manifest["prepare_scene_request"]["approved_context"]["expected_context_revision_token"]
                != current_token
        })
    }

    pub async fn connect(&self) -> McpHarnessClient {
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);
        let task = tokio::spawn(self.clone().serve(server_io));
        let client = ().serve(client_io).await.unwrap();
        tokio::spawn(async move {
            let _ = task.await.unwrap().unwrap().waiting().await;
        });
        McpHarnessClient {
            client,
            model_dispatch: true,
            authoring_draft_writer: None,
            authoring_plan_revision: None,
            authoring_draft_context: None,
        }
    }
}

impl ServerHandler for DraftFixture {
    fn get_info(&self) -> InitializeResult {
        InitializeResult::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, ErrorData> {
        let mut schema = json!({
            "type": "object",
            "properties": {"project_id": {"type": "string"}},
        });
        if self.advertise_guarded_prepare {
            schema["properties"]["approved_context"] = json!({"type": "object"});
        }
        let schema = Arc::new(schema.as_object().unwrap().clone());
        Ok(ListToolsResult::with_all_items(vec![Tool::new(
            "prepare_scene",
            "Assemble a bounded preparation packet",
            schema,
        )]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ReadResourceResult, ErrorData> {
        let data = match request.uri.as_str() {
            "bible://system/model-routes" => {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("routes".into(), Value::Null));
                let mut r = route("draft", "fixture", None);
                r.caller_should_send_brief = self.pull;
                r.model_name = self.configured_model.to_owned();
                if self.pull {
                    r.adapter_kind = "grok".to_string();
                }
                json!([r])
            }
            uri if uri.starts_with("bible://system/draft-dispatch/") => {
                json!({
                    "agent_id":"fixture",
                    "adapter_kind":if self.pull {"grok"} else {"http"},
                    "configuration_digest":crate::artifacts::content_digest(self.configured_model.as_bytes()),
                    "runtime_revision":if self.reconfigure_during_dispatch && !self.calls("test_agent").is_empty() {
                        "replacement-config"
                    } else {
                        "fixture-route-config"
                    },
                })
            }
            "bible://config/routing" => {
                let mut r = rule("fixture", None);
                r.caller_should_send_brief = self.pull;
                if self.pull {
                    r.adapter_kind = "grok".to_string();
                }
                json!({"health_checks_enabled":false,"rules":[r]})
            }
            "bible://config/agents" => {
                json!({"health_checks_enabled":false,"agents":[agent("fixture")]})
            }
            "bible://skills/scene-writer" => {
                // This resource returns Markdown, unlike the JSON records below.
                return Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(self.writer_skill, request.uri)
                        .with_mime_type("text/markdown"),
                ]));
            }
            "bible://scene:shop" => {
                let accepted = self.accepted.lock().unwrap();
                let last = accepted.last();
                let mut source = json!({
                    "id":"scene:shop", "project_id":"project:test", "branch_id":"branch:main",
                    "book_number":1, "chapter_number":1, "scene_order":self.source_scene_order,
                    "content_rating":last.map_or(self.source_rating, |(args, _)| args["content_rating"].as_str().unwrap()),
                    "draft_source_revision":if last.is_some() {"after-save"} else {self.source_revision},
                });
                if let Some(text) =
                    last.map_or(self.source_text, |(args, _)| args["full_text"].as_str())
                {
                    source["full_text"] = json!(text);
                }
                source
            }
            uri if uri
                .starts_with("bible://projects/project:test/draft-save-receipts/branch:main/") =>
            {
                let id = uri.rsplit('/').next().unwrap();
                let accepted = self.accepted.lock().unwrap();
                accepted
                    .iter()
                    .find(|(args, _)| args["save_operation"]["id"] == id)
                    .map_or(Value::Null, |(_, receipt)| receipt.clone())
            }
            other => {
                return Err(ErrorData::internal_error(
                    format!("unexpected resource {other}"),
                    None,
                ));
            }
        };
        Ok(ReadResourceResult::new(vec![ResourceContents::text(
            data.to_string(),
            request.uri,
        )]))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResult, ErrorData> {
        let args = Value::Object(request.arguments.unwrap_or_default());
        self.calls
            .lock()
            .unwrap()
            .push((request.name.to_string(), args.clone()));
        let data = match request.name.as_ref() {
            "check_consistency" if self.fail_check => {
                return Err(ErrorData::internal_error("fixture check unavailable", None));
            }
            "check_consistency" => {
                let issues = if !self.clear_check && self.accepted.lock().unwrap().is_empty() {
                    vec![json!({"severity":"warning","check_type":"style_compliance",
                            "message":self.finding,"entity_ids":[]})]
                } else {
                    Vec::new()
                };
                json!({"status":"complete","checks_completed":[],"checks_pending":[],"audit_coverage":[],
                    "issues":issues,"summary":{"error_count":0,"warning_count":issues.len(),"info_count":0},
                    "report_sections":[],"semantic_scene_summaries":[]})
            }
            "get_chapter_briefing" => {
                json!({"hard_constraints":[],"canonical_facts":self.briefing_facts,"continuity_sheets":[],
                "briefing_markdown":self.briefing_markdown,"recent_chapter_summaries":[],"active_threads":[],
                "chapter_outline":self.briefing_outline,
                "chapter_plan":self.briefing_plan.clone().or_else(|| self.persisted_plan.map(|synopsis| json!({"synopsis":synopsis,"scenes":[]}))),
                "scene_seed":{"character_ids":[],"missing_fields":[],"scene_context_available":false}})
            }
            "research_pack_for_scene" => json!({"sources":[],"notes":[],"claims":[]}),
            "list_chapter_scenes" => json!({
                "project_id": args["project_id"],
                "branch_id": "branch:main",
                "book_id": "book:test",
                "chapter_id": "chapter:test",
                "book_number": args["book_number"],
                "chapter_number": args["chapter_number"],
                "scenes": [{
                    "scene_id": "scene:shop",
                    "scene_order": self.source_scene_order,
                    "word_count": 23,
                    "summary_first_line": "The shop closed.",
                    "has_canonical_facts": false,
                    "content_rating": self.source_rating
                }]
            }),
            "get_scene_context" => self.context.clone(),
            "prepare_scene" => {
                let mut response = self.prepared_context.clone().ok_or_else(|| {
                    ErrorData::internal_error("fixture preparation unavailable", None)
                })?;
                if self.echo_prepare_request {
                    response["intent"] = args["intent"].clone();
                    for key in ["book_number", "chapter_number", "scene_order"] {
                        response["placement"][key] = args[key].clone();
                    }
                }
                response
            }
            "test_agent" if self.refuse_extraction && args["prompt_template_id"] == EXTRACT => {
                return Err(ErrorData::internal_error(
                    "fixture extraction unavailable",
                    None,
                ));
            }
            "test_agent" => {
                let prompt = args["test_prompt"].as_str().unwrap_or_default();
                let (output, truncated) = match args["prompt_template_id"].as_str().unwrap() {
                    PROSE => ("He folded the apron ", true),
                    EXTRACT => (r#"{"summary":"He closed up."}"#, false),
                    _ if self.guard_refuses(prompt) => (
                        r#"{"error":"approved scene context is unavailable"}"#,
                        false,
                    ),
                    _ if self.routed_reply.is_some() => (self.routed_reply.unwrap(), false),
                    _ if self.current_guard_token.is_some() => (
                        r#"{"full_text":"The new plan was carried through.","summary":"She stayed."}"#,
                        false,
                    ),
                    _ => (r#"{"full_text":"He folded the apron "#, true),
                };
                json!({"agent_id":"fixture","route_name":"draft",
                    "adapter_kind":if self.pull {"grok"} else {"http"},"model_name":"fixture",
                    "health_checked":false,"truncated":truncated,"output":output,
                    "generation_id":self.current_guard_token.map(|_| "model_generation:guard-test")})
            }
            "continue_generation" if self.interrupt => {
                return Err(ErrorData::internal_error(
                    "fixture continuation interrupted",
                    None,
                ));
            }
            "continue_generation" => {
                let rest = if args["prompt_template_id"] == PROSE {
                    "and locked the shop."
                } else {
                    r#"and locked the shop.","summary":"He closed up."}"#
                };
                json!({"output":rest,"truncated":false})
            }
            "save_summary" => json!({"chapter_summary_id":"chapter_summary:recorded"}),
            "save_scene_draft" if self.refuse_save => {
                return Err(ErrorData::internal_error(
                    "fixture refused the save before writing",
                    None,
                ));
            }
            "save_scene_draft" => {
                let output = json!({"scene_id":"scene:shop","status":"saved","draft_origin":"agent:fixture",
                "tone_deviation":false,"content_rating_valid":true,"chars_added":40,"chars_deleted":0});
                let receipt = json!({
                    "request_digest":crate::artifacts::content_digest(&serde_json::to_vec(&args).unwrap()),
                    "source_revision_after":"after-save",
                    "output":output,
                });
                self.accepted.lock().unwrap().push((args, receipt));
                if self.lose_save_response {
                    return Err(ErrorData::internal_error(
                        "fixture lost the accepted save response",
                        None,
                    ));
                }
                output
            }
            other => {
                return Err(ErrorData::internal_error(
                    format!("unexpected tool {other}"),
                    None,
                ));
            }
        };
        Ok(CallToolResult::structured(data))
    }
}
