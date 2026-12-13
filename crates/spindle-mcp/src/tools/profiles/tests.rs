use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

use rmcp::model::CallToolRequestParams;
use spindle_core::models::UseProfileOutput;

#[derive(Clone)]
struct ToolListChangedClient {
    changes: Arc<AtomicUsize>,
    sender: tokio::sync::mpsc::UnboundedSender<()>,
}

impl rmcp::ClientHandler for ToolListChangedClient {
    async fn on_tool_list_changed(
        &self,
        _context: rmcp::service::NotificationContext<rmcp::RoleClient>,
    ) {
        self.changes.fetch_add(1, Ordering::SeqCst);
        let _ = self.sender.send(());
    }
}

fn notification_client() -> (
    ToolListChangedClient,
    tokio::sync::mpsc::UnboundedReceiver<()>,
    Arc<AtomicUsize>,
) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let changes = Arc::new(AtomicUsize::new(0));
    (
        ToolListChangedClient {
            changes: changes.clone(),
            sender,
        },
        receiver,
        changes,
    )
}

async fn tool_names(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ToolListChangedClient>,
) -> std::collections::BTreeSet<String> {
    timeout(Duration::from_secs(20), client.list_all_tools())
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect()
}

fn generated_profile(name: &str) -> &'static spindle_adapters::guidance::GeneratedProfile {
    spindle_adapters::guidance::list_profiles()
        .iter()
        .find(|profile| profile.name == name)
        .expect("generated profile")
}

fn profile_args(profile: &str) -> serde_json::Map<String, serde_json::Value> {
    serde_json::json!({"profile": profile})
        .as_object()
        .unwrap()
        .clone()
}

async fn switch_profile(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ToolListChangedClient>,
    profile: &str,
) -> CallToolResult {
    timeout(
        Duration::from_secs(20),
        client.call_tool(
            CallToolRequestParams::new("use_profile").with_arguments(profile_args(profile)),
        ),
    )
    .await
    .unwrap()
    .unwrap()
}

async fn call_tool(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ToolListChangedClient>,
    name: &str,
    arguments: serde_json::Value,
) -> CallToolResult {
    timeout(
        Duration::from_secs(20),
        client.call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(arguments.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap()
}

async fn call_denied_tool(
    client: &rmcp::service::RunningService<rmcp::RoleClient, ToolListChangedClient>,
) -> CallToolResult {
    timeout(
        Duration::from_secs(20),
        client.call_tool(
            CallToolRequestParams::new("create_branch").with_arguments(
                serde_json::json!({"project_id": "project:missing", "name": "switch"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap()
}

fn assert_unknown_tool(result: &CallToolResult) {
    assert_eq!(result.is_error, Some(true));
    assert!(
        format!("{:?}", result.content).contains("unknown tool"),
        "expected unknown-tool denial: {result:?}"
    );
}

fn assert_dispatchable(result: &CallToolResult) {
    assert_eq!(result.is_error, Some(true));
    assert!(
        !format!("{:?}", result.content).contains("unknown tool"),
        "expected dispatch beyond discovery filtering: {result:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn use_profile_switches_stdio_session_and_notifies() {
    use rmcp::ServiceExt as _;

    let registry = router().await;
    let server = crate::server::SpindleMcpServer::with_tool_profile(
        registry.service().clone(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(server.serve(server_io));
    let (handler, mut changes, _) = notification_client();
    let client = timeout(Duration::from_secs(20), handler.serve(client_io))
        .await
        .unwrap()
        .unwrap();

    let workflow = generated_profile("workflow-write");
    assert_eq!(
        tool_names(&client).await,
        workflow
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );
    assert_unknown_tool(&call_denied_tool(&client).await);

    let switched = switch_profile(&client, "full").await;
    assert_eq!(switched.is_error, Some(false), "{switched:?}");
    let output: UseProfileOutput =
        serde_json::from_value(switched.structured_content.expect("structured content")).unwrap();
    timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("tools/list_changed notification")
        .expect("notification channel");
    let full = generated_profile("full");
    let names = tool_names(&client).await;
    assert_eq!(
        names,
        full.tools.iter().map(|name| (*name).to_owned()).collect()
    );
    assert_eq!(output.profile, "full");
    assert_eq!(output.tool_count, names.len());
    assert_eq!(
        output
            .tools
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        names
    );
    assert_dispatchable(&call_denied_tool(&client).await);

    let rejected = switch_profile(&client, "no-such-profile").await;
    assert_eq!(rejected.is_error, Some(true));
    let error = rejected.structured_content.expect("structured error");
    assert_eq!(error["error"]["code"], "unknown_profile");
    assert!(
        error["error"]["available_profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|profile| profile == "full")
    );
    assert_eq!(
        tool_names(&client).await,
        full.tools.iter().map(|name| (*name).to_owned()).collect(),
        "a rejected switch must leave the active profile unchanged"
    );

    client.cancel().await.unwrap();
    server_task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn use_profile_switches_http_session_without_leaking_to_other_sessions() {
    use rmcp::ServiceExt as _;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
    };

    struct ServerTask(
        tokio::task::JoinHandle<()>,
        tokio_util::sync::CancellationToken,
    );
    impl Drop for ServerTask {
        fn drop(&mut self) {
            self.1.cancel();
            self.0.abort();
        }
    }

    let registry = router().await;
    let service = registry.service().clone();
    let cancellation = tokio_util::sync::CancellationToken::new();
    let http = StreamableHttpService::new(
        move || {
            Ok::<_, std::io::Error>(crate::server::SpindleMcpServer::with_tool_profile(
                service.clone(),
                Some("workflow-write".to_owned()),
            ))
        },
        Arc::new(LocalSessionManager::default()),
        StreamableHttpServerConfig::default().with_cancellation_token(cancellation.clone()),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = axum::Router::new().nest_service("/mcp", http);
    let _task = ServerTask(
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        }),
        cancellation,
    );

    let (handler, mut changes, _) = notification_client();
    let client = timeout(
        Duration::from_secs(20),
        handler.serve(StreamableHttpClientTransport::from_uri(format!(
            "http://{address}/mcp"
        ))),
    )
    .await
    .unwrap()
    .unwrap();
    let other = timeout(
        Duration::from_secs(20),
        ().serve(StreamableHttpClientTransport::from_uri(format!(
            "http://{address}/mcp"
        ))),
    )
    .await
    .unwrap()
    .unwrap();

    let workflow = generated_profile("workflow-write");
    let expected: std::collections::BTreeSet<String> = workflow
        .tools
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    assert_eq!(tool_names(&client).await, expected);
    let other_before = timeout(Duration::from_secs(20), other.list_all_tools())
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(other_before, expected);

    let switched = switch_profile(&client, "full").await;
    assert_eq!(switched.is_error, Some(false), "{switched:?}");
    timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("tools/list_changed notification")
        .expect("notification channel");
    assert_eq!(
        tool_names(&client).await,
        generated_profile("full")
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );
    let other_after = timeout(Duration::from_secs(20), other.list_all_tools())
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|tool| tool.name.to_string())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        other_after, expected,
        "profile switching must be scoped to one HTTP session"
    );

    client.cancel().await.unwrap();
    other.cancel().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn secondary_proxy_switches_within_but_not_beyond_primary_catalog() {
    use rmcp::ServiceExt as _;

    let registry = router().await;
    let primary = crate::server::SpindleMcpServer::with_tool_profile(
        registry.service().clone(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let primary_task = tokio::spawn(primary.serve(server_io));
    let primary_client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let proxy = crate::proxy::ProxyHandler::new(
        primary_client.peer().clone(),
        tokio_util::sync::CancellationToken::new(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let proxy_task = tokio::spawn(proxy.serve(server_io));
    let (handler, mut changes, _) = notification_client();
    let client = timeout(Duration::from_secs(20), handler.serve(client_io))
        .await
        .unwrap()
        .unwrap();

    let workflow = generated_profile("workflow-write");
    assert_eq!(
        tool_names(&client).await,
        workflow
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );

    let narrowed = switch_profile(&client, "setup").await;
    assert_eq!(narrowed.is_error, Some(false), "{narrowed:?}");
    timeout(Duration::from_secs(5), changes.recv())
        .await
        .expect("tools/list_changed notification")
        .expect("notification channel");
    assert_eq!(
        tool_names(&client).await,
        generated_profile("setup")
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );
    assert_unknown_tool(&call_denied_tool(&client).await);

    let skill = call_tool(
        &client,
        "get_skill",
        serde_json::json!({"name": "scene-writer"}),
    )
    .await;
    assert_eq!(skill.is_error, Some(false));
    let skill = skill.structured_content.expect("structured skill");
    assert_eq!(skill["covered"], false);
    assert_eq!(skill["required_profile"], "workflow-write");
    assert!(
        !skill["missing_capabilities"].as_array().unwrap().is_empty(),
        "{skill}"
    );
    assert!(
        skill["available_units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unit| unit == "spindle/setup"),
        "{skill}"
    );
    assert!(
        !skill["available_units"]
            .as_array()
            .unwrap()
            .iter()
            .any(|unit| unit == "scene-writer"),
        "{skill}"
    );

    let expanded = switch_profile(&client, "full").await;
    assert_eq!(expanded.is_error, Some(true));
    let error = expanded.structured_content.expect("structured error");
    assert_eq!(error["error"]["code"], "profile_not_available");
    assert!(
        format!("{error}").contains("cannot expand beyond its primary"),
        "{error}"
    );
    assert_eq!(
        tool_names(&client).await,
        generated_profile("setup")
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        "a rejected secondary switch must keep the current profile"
    );

    let restored = switch_profile(&client, "workflow-write").await;
    assert_eq!(restored.is_error, Some(false), "{restored:?}");
    let skill = call_tool(
        &client,
        "get_skill",
        serde_json::json!({"name": "scene-writer"}),
    )
    .await;
    let skill = skill.structured_content.expect("structured skill");
    assert_eq!(
        skill["covered"], true,
        "loader coverage must follow the restored local profile: {skill}"
    );
    assert_eq!(
        tool_names(&client).await,
        workflow
            .tools
            .iter()
            .map(|name| (*name).to_owned())
            .collect()
    );

    client.cancel().await.unwrap();
    proxy_task.await.unwrap().unwrap();
    primary_client.cancel().await.unwrap();
    primary_task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn generated_profiles_filter_listing_and_calling() {
    let mut router = router().await;
    for profile in spindle_adapters::guidance::list_profiles() {
        router.tool_profile = Some(profile.name.to_owned());
        let listed: std::collections::BTreeSet<_> = router
            .list_tools()
            .iter()
            .map(|t| t.name.to_string())
            .collect();
        assert_eq!(
            listed,
            profile.tools.iter().map(|s| (*s).to_owned()).collect()
        );
        for name in profile.tools {
            assert!(router.has_tool(name));
        }
        for name in [
            "configure_agents",
            "init_grok_skills",
            "test_agent",
            "rebuild_search_index",
            "backfill_scene_source_offsets",
            "operator_delete_scene",
        ] {
            assert!(!router.has_tool(name), "{}/{name}", profile.name);
            assert_eq!(
                router.call_tool(name, None).await.unwrap().is_error,
                Some(true)
            );
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn unknown_and_removed_profiles_fail_closed() {
    let mut router = router().await;
    router.tool_profile = Some("typo".to_owned());
    assert!(router.list_tools().is_empty());
    assert!(!router.has_tool("create_project"));
    assert_eq!(
        router
            .call_tool("create_project", None)
            .await
            .unwrap()
            .is_error,
        Some(true)
    );
    for removed in ["legacy-all", "minimal", "write", "import", "authoring"] {
        router.tool_profile = Some(removed.to_owned());
        assert!(router.list_tools().is_empty(), "{removed} must fail closed");
        assert!(
            !router.has_tool("create_project"),
            "{removed} must deny tool calls"
        );
        assert_eq!(
            router
                .call_tool("create_project", None)
                .await
                .unwrap()
                .is_error,
            Some(true)
        );
    }
}

#[tokio::test(flavor = "current_thread")]
async fn internal_listener_honors_secondary_profile_override() {
    use spindle_harness::mcp::{McpHarnessClient, TransportConfig};

    let registry = router().await;
    let listener = crate::internal_listener::spawn_internal_listener(registry.service().clone())
        .await
        .expect("internal listener");
    let url = format!("http://{}/mcp?profile=worldbuilding", listener.addr());
    let client = McpHarnessClient::connect(&TransportConfig::Http { url })
        .await
        .expect("connect secondary profile client");
    let tools = client.list_all_tools().await.expect("list tools");
    let names: std::collections::BTreeSet<_> = tools.iter().map(|t| t.name.as_ref()).collect();
    let worldbuilding = spindle_adapters::guidance::list_profiles()
        .iter()
        .find(|profile| profile.name == "worldbuilding")
        .unwrap();
    assert_eq!(
        names,
        worldbuilding.tools.iter().copied().collect(),
        "secondary profile override must not be narrowed to the primary's profile"
    );
    assert!(names.contains("create_faction"));

    let result = client
        .call_tool::<_, serde_json::Value>(
            "create_faction",
            &serde_json::json!({"project_id": "project:missing", "name": "Test Faction"}),
        )
        .await;
    let error = result.expect_err("missing project must fail validation");
    assert!(
        !format!("{error:#}").contains("unknown tool"),
        "create_faction must be dispatchable under the secondary profile: {error:#}"
    );

    drop(client);
    listener.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn secondary_proxy_defaults_to_generated_workflow_write() {
    use rmcp::ServiceExt as _;
    let registry = router().await;
    let service = registry.service().clone();
    let primary = crate::server::SpindleMcpServer::with_tool_profile(
        service.clone(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let primary_task = tokio::spawn(primary.serve(server_io));
    let primary_client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let primary_server = primary_task.await.unwrap().unwrap();
    let proxy = crate::proxy::ProxyHandler::new(
        primary_client.peer().clone(),
        tokio_util::sync::CancellationToken::new(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let proxy_task = tokio::spawn(proxy.serve(server_io));
    let client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let proxy_server = proxy_task.await.unwrap().unwrap();
    let actual = timeout(Duration::from_secs(20), client.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    let names: std::collections::BTreeSet<_> = actual.iter().map(|t| t.name.as_ref()).collect();
    let workflow = spindle_adapters::guidance::list_profiles()
        .iter()
        .find(|p| p.name == "workflow-write")
        .unwrap();
    assert_eq!(names, workflow.tools.iter().copied().collect());
    assert!(names.contains("save_scene_draft"));
    assert!(!names.contains("create_branch"));

    let result = timeout(
        Duration::from_secs(20),
        client.call_tool(
            rmcp::model::CallToolRequestParams::new("create_branch").with_arguments(
                serde_json::json!({"project_id":"project:test","name":"out-of-profile"})
                    .as_object()
                    .unwrap()
                    .clone(),
            ),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(
        format!("{:?}", result.content).contains("unknown tool"),
        "secondary must deny an out-of-profile call: {result:?}"
    );

    client.cancel().await.unwrap();
    proxy_server.cancel().await.unwrap();
    primary_client.cancel().await.unwrap();
    primary_server.cancel().await.unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn secondary_proxy_keeps_its_profile_and_denies_mutations_by_name() {
    use rmcp::ServiceExt as _;
    let registry = router().await;
    let service = registry.service().clone();
    let primary = crate::server::SpindleMcpServer::with_tool_profile(service.clone(), None);
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let primary_task = tokio::spawn(primary.serve(server_io));
    let primary_client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let primary_server = primary_task.await.unwrap().unwrap();
    let proxy = crate::proxy::ProxyHandler::new(
        primary_client.peer().clone(),
        tokio_util::sync::CancellationToken::new(),
        Some("research".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let proxy_task = tokio::spawn(proxy.serve(server_io));
    let client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let proxy_server = proxy_task.await.unwrap().unwrap();
    let actual = timeout(Duration::from_secs(20), client.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    let expected = spindle_adapters::guidance::list_profiles()
        .iter()
        .find(|p| p.name == "research")
        .unwrap();
    let names: std::collections::BTreeSet<_> = actual.iter().map(|t| t.name.as_ref()).collect();
    assert_eq!(names, expected.tools.iter().copied().collect());
    let projected: Vec<_> = registry
        .list_tools()
        .into_iter()
        .filter(|t| expected.tools.contains(&t.name.as_ref()))
        .map(|t| crate::tools::project_tool_discovery(Some("research"), t))
        .collect();
    assert_eq!(
        actual, projected,
        "proxy must project output policy as well as names"
    );

    let args = serde_json::json!({"name":"Must not exist", "project_type":"novel", "genre":"fantasy", "reader_contract":{"promise":"A test", "style_notes":[], "boundaries":[]}});
    let result = timeout(
        Duration::from_secs(20),
        client.call_tool(
            rmcp::model::CallToolRequestParams::new("create_project")
                .with_arguments(args.as_object().unwrap().clone()),
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(result.is_error, Some(true));
    assert!(service.list_project_ids().await.unwrap().is_empty());

    let narrowed = client
        .call_tool(
            CallToolRequestParams::new("use_profile").with_arguments(profile_args("planning")),
        )
        .await
        .unwrap();
    assert_eq!(narrowed.is_error, Some(false));
    let projected_queue = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .find(|tool| tool.name == "get_editorial_queue")
        .unwrap();
    assert!(
        !projected_queue.input_schema["properties"]
            .as_object()
            .unwrap()
            .contains_key("preview_item_id")
    );
    let denied = client.call_tool(CallToolRequestParams::new("get_editorial_queue").with_arguments(
        serde_json::json!({"project_id": "project:test", "preview_item_id": "editorial_item:test"})
            .as_object().unwrap().clone(),
    )).await.unwrap();
    assert_eq!(denied.is_error, Some(true));
    assert!(
        format!("{:?}", denied.content)
            .contains("chapter previews require a profile with decide_editorial_item")
    );
    client.cancel().await.unwrap();
    proxy_server.cancel().await.unwrap();
    primary_client.cancel().await.unwrap();
    primary_server.cancel().await.unwrap();
}
#[tokio::test(flavor = "current_thread")]
async fn secondary_profile_receipt_follows_discovery_order() {
    use rmcp::ServiceExt as _;

    let registry = router().await;
    let primary = crate::server::SpindleMcpServer::with_tool_profile(
        registry.service().clone(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let primary_task = tokio::spawn(primary.serve(server_io));
    let primary_client = timeout(Duration::from_secs(20), ().serve(client_io))
        .await
        .unwrap()
        .unwrap();
    let proxy = crate::proxy::ProxyHandler::new(
        primary_client.peer().clone(),
        tokio_util::sync::CancellationToken::new(),
        Some("workflow-write".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let proxy_task = tokio::spawn(proxy.serve(server_io));
    let (handler, _changes, _) = notification_client();
    let client = timeout(Duration::from_secs(20), handler.serve(client_io))
        .await
        .unwrap()
        .unwrap();

    let result = switch_profile(&client, "setup").await;
    assert_eq!(result.is_error, Some(false));
    let receipt: UseProfileOutput =
        serde_json::from_value(result.structured_content.unwrap()).unwrap();
    let advertised: Vec<String> = client
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    client.cancel().await.unwrap();
    proxy_task.await.unwrap().unwrap();
    primary_client.cancel().await.unwrap();
    primary_task.await.unwrap().unwrap();
    assert_eq!(receipt.profile, "setup");
    assert_eq!(receipt.tool_count, 10);
    assert_eq!(
        advertised.first().map(String::as_str),
        Some("create_project")
    );
    assert_eq!(receipt.tools, advertised);
}

#[tokio::test(flavor = "current_thread")]
async fn profile_receipts_match_local_and_proxy_discovery() {
    use rmcp::ServiceExt as _;

    let registry = router().await;
    let service = registry.service();
    let full = crate::server::SpindleMcpServer::with_tool_profile(
        service.clone(),
        Some("full".to_owned()),
    );
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let full_task = tokio::spawn(full.serve(server_io));
    let upstream = ().serve(client_io).await.unwrap();

    let local = crate::server::SpindleMcpServer::with_tool_profile(
        service.clone(),
        Some("workflow-write".to_owned()),
    );
    let proxy = crate::proxy::ProxyHandler::new(
        upstream.peer().clone(),
        tokio_util::sync::CancellationToken::new(),
        Some("workflow-write".to_owned()),
    );
    let (local_io, client_io) = tokio::io::duplex(64 * 1024);
    let local_task = tokio::spawn(local.serve(local_io));
    let local_client = notification_client().0.serve(client_io).await.unwrap();
    let (proxy_io, client_io) = tokio::io::duplex(64 * 1024);
    let proxy_task = tokio::spawn(proxy.serve(proxy_io));
    let proxy_client = notification_client().0.serve(client_io).await.unwrap();

    let profiles = spindle_adapters::guidance::list_profiles();
    let checks = std::iter::once(("default", generated_profile("workflow-write")))
        .chain(profiles.iter().map(|profile| (profile.name, profile)));
    let mut verified = 0;
    for (label, profile) in checks {
        let mut discovered = Vec::new();
        for (transport, client) in [("local", &local_client), ("proxy", &proxy_client)] {
            let startup = if label == "default" {
                Some(client.list_all_tools().await.unwrap())
            } else {
                None
            };
            let switched = switch_profile(client, profile.name).await;
            assert_eq!(switched.is_error, Some(false), "{label} over {transport}");
            let receipt: UseProfileOutput =
                serde_json::from_value(switched.structured_content.unwrap()).unwrap();
            let tools = client.list_all_tools().await.unwrap();
            if let Some(startup) = startup {
                assert_eq!(tools, startup, "{transport} startup profile");
            }
            let names: Vec<_> = tools
                .into_iter()
                .map(|tool| tool.name.into_owned())
                .collect();
            assert_eq!(receipt.profile, profile.name, "{label} over {transport}");
            assert_eq!(
                receipt.tool_count,
                profile.tools.len(),
                "{label} over {transport}"
            );
            assert_eq!(receipt.tool_count, names.len(), "{label} over {transport}");
            assert_eq!(receipt.tools, names, "{label} over {transport}");
            assert_eq!(
                names
                    .iter()
                    .map(String::as_str)
                    .collect::<std::collections::BTreeSet<_>>(),
                profile.tools.iter().copied().collect(),
                "{label} over {transport}",
            );
            discovered.push(names);
        }
        assert_eq!(discovered[0], discovered[1], "{label} transport order");
        verified += 1;
    }
    assert_eq!(verified, profiles.len() + 1);

    local_client.cancel().await.unwrap();
    local_task.await.unwrap().unwrap();
    proxy_client.cancel().await.unwrap();
    proxy_task.await.unwrap().unwrap();
    upstream.cancel().await.unwrap();
    full_task.await.unwrap().unwrap();
}

#[tokio::test(flavor = "current_thread")]
async fn importer_help_examples_match_wire_inputs_and_discovery() {
    use spindle_core::models::{
        ImportApplyReviewDecisionsInput, ImportHydrateBibleInput, ImportHydrationMode,
        ImportReviewStatus,
    };

    let markdown = spindle_skills::get_skill("manuscript-importer")
        .unwrap()
        .markdown;
    let mut registry = router().await;
    registry.tool_profile = Some("workflow-import".to_owned());
    let catalog = registry.list_tools();
    let examples: Vec<(&str, serde_json::Value)> = markdown
        .split("```json\n")
        .zip(markdown.split("```json\n").skip(1))
        .map(|(preceding, following)| {
            let tool = preceding
                .lines()
                .rev()
                .find(|line| !line.is_empty())
                .unwrap()
                .split('`')
                .nth(1)
                .expect("example names its tool");
            let (arguments, _) = following.split_once("```").expect("complete JSON example");
            let value = serde_json::from_str(arguments).expect("valid JSON example");
            let tool_schema = &catalog
                .iter()
                .find(|entry| entry.name == tool)
                .unwrap()
                .input_schema;
            jsonschema::validator_for(&serde_json::json!(tool_schema))
                .unwrap()
                .validate(&value)
                .unwrap_or_else(|error| panic!("{tool}: {error}"));
            (tool, value)
        })
        .collect();
    let [
        (review_tool, decisions),
        (existing_tool, existing),
        (new_tool, new),
    ] = examples.as_slice()
    else {
        panic!("expected decision, existing-project and new-project examples");
    };
    assert_eq!(*review_tool, "import_apply_review_decisions");
    assert_eq!(
        (*existing_tool, *new_tool),
        ("import_hydrate_bible", "import_hydrate_bible")
    );
    let review: ImportApplyReviewDecisionsInput =
        serde_json::from_value(decisions.clone()).unwrap();
    assert!(
        matches!(review.decisions.as_slice(), [applied, resolved, skipped]
        if matches!(applied.resolution, ImportReviewStatus::Applied)
            && matches!(resolved.resolution, ImportReviewStatus::Resolved)
            && matches!(skipped.resolution, ImportReviewStatus::Skipped))
    );
    let existing: ImportHydrateBibleInput = serde_json::from_value(existing.clone()).unwrap();
    assert!(matches!(
        existing.hydrate_mode,
        Some(ImportHydrationMode::ExistingProject)
    ));
    assert_eq!(
        existing.target_project_id.as_deref(),
        Some(existing.project_id.as_str())
    );
    assert!(existing.target_branch_id.is_some());
    assert!(existing.include_scenes);
    let new: ImportHydrateBibleInput = serde_json::from_value(new.clone()).unwrap();
    assert!(matches!(
        new.hydrate_mode,
        Some(ImportHydrationMode::NewProject)
    ));
    assert!(new.create_project_name.is_some());
    assert!(new.target_project_id.is_none());
    assert!(!new.include_scenes);
}

#[test]
fn serial_release_guidance_matches_available_profiles() {
    const README: &str = include_str!("../../../../../README.md");
    let (tools, guide) = README
        .split_once("## Serial fiction and the console")
        .unwrap()
        .1
        .split_once("For serial releases, use ")
        .unwrap();
    let serial_tools: Vec<_> = tools.split('`').skip(1).step_by(2).collect();
    assert_eq!(serial_tools.len(), 7);
    let (recommended, _) = guide.split_once(" profile.").unwrap();
    let recommendations = recommended
        .split('`')
        .skip(1)
        .step_by(2)
        .collect::<std::collections::BTreeSet<_>>();
    let available = spindle_adapters::guidance::list_profiles()
        .iter()
        .filter(|profile| serial_tools.iter().all(|tool| profile.tools.contains(tool)))
        .map(|profile| profile.name)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(recommendations, available);
    assert_eq!(available, ["full", "workflow-authoring"].into());

    let release = generated_profile("release");
    assert!(release.tools.contains(&"preflight_book_export"));
    assert!(release.tools.contains(&"search_bible"));
    assert!(
        serial_tools
            .iter()
            .all(|tool| !release.tools.contains(tool))
    );
    let row = README
        .lines()
        .find(|line| line.starts_with("| `release` |"))
        .unwrap();
    assert_eq!(
        row.split('|').nth(3).unwrap().trim(),
        release.description.trim_end_matches('.')
    );
}

#[test]
fn book_review_revision_step_uses_profiles_with_both_guarded_tools() {
    const GUIDE: &str = include_str!("../../../../../docs/book-review.md");
    let edit = GUIDE
        .split_once("3. **Prepare and check the edit.**")
        .unwrap()
        .1
        .split_once("4. **Reread the result.**")
        .unwrap()
        .0;
    let (profiles, instructions) = edit.split_once("`prepare_scene`").unwrap();
    assert!(instructions.contains("`commit_scene`"));
    for name in ["workflow-authoring", "full"] {
        assert!(profiles.contains(name), "step 3 needs a switch to {name}");
        let profile = generated_profile(name);
        assert!(
            profile.tools.contains(&"prepare_scene") && profile.tools.contains(&"commit_scene")
        );
    }
}

#[test]
fn book_review_profile_guidance_does_not_offer_unavailable_edits() {
    let release = generated_profile("release");
    assert!(
        release.tools.contains(&"prepare_book_review") && release.tools.contains(&"record_note")
    );
    if !release.tools.contains(&"commit_scene") {
        assert!(
            !release.description.contains("scene editing"),
            "release offers no guarded commit"
        );
    }
    const REFERENCE: &str = include_str!("../../../../../skills/editor/references/book-review.md");
    let handoff = REFERENCE
        .split_once("## Carry a selected change into revision")
        .unwrap()
        .1;
    assert!(handoff.contains("human") && handoff.contains("workflow-authoring"));
}

#[test]
fn book_review_embedded_reread_returns_to_a_reader_profile_after_rescanning() {
    let guidance = spindle_adapters::get_reference("editor/book-review")
        .unwrap()
        .markdown;
    let rescan = guidance.rsplit_once("to rescan.").unwrap().1;
    let (selection, _) = rescan.split_once("simulated reread").unwrap();
    for name in ["workflow-authoring", "full"] {
        let profile = generated_profile(name);
        for tool in [
            "read_episode",
            "get_editorial_queue",
            "decide_editorial_item",
        ] {
            assert!(profile.tools.contains(&tool));
        }
        assert!(
            selection.contains(name),
            "after the release scan, switch to {name} before a simulated reread"
        );
    }
}
