use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
    Json, Router,
};
use dotagents_core::{AgentTurn, Conversation, Message, SessionStore};
use dotagents_runtime::{
    execute_with_retry_and_fallback, execute_with_retry_fallback_and_tool_adapters,
    DeterministicAgentsLayeringJsonProvider, DeterministicFakeProvider,
    DeterministicToolReasoningJsonProvider, FalliblePromptProvider,
    RetryFallbackWithToolAdaptersRequest, RetryPolicy, StdioSessionMcpToolCommand,
    ToolAdapterRegistry, BACKEND_DETERMINISTIC_FAKE_PROVIDER,
    BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER,
    BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER, TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
    TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{convert::Infallible, net::SocketAddr, sync::Arc};
use tower_http::{
    cors::{Any, CorsLayer},
    trace::TraceLayer,
};

pub const DEFAULT_BIND_ADDR: &str = "127.0.0.1:3777";
const DEFAULT_PRIMARY_TOOL_BACKEND: &str = "deterministic_transient_primary_provider";
const DEFAULT_TOOL_PROMPT_TRIGGER: &str = "inspect";
const DEFAULT_LAYERING_PROMPT_TRIGGER: &str = ".agents config";
const DOTAGENTS_LAYERING_MCP_STDIO_SESSION_COMMAND_ENV: &str =
    "DOTAGENTS_LAYERING_MCP_STDIO_SESSION_COMMAND";
const DOTAGENTS_LAYERING_MCP_STDIO_SESSION_LATENCY_BUDGET_MS_ENV: &str =
    "DOTAGENTS_LAYERING_MCP_STDIO_SESSION_LATENCY_BUDGET_MS";

#[derive(Clone)]
struct AppState {
    store: SessionStore,
    prompt_executor: PromptExecutor,
}

type PromptExecutor = Arc<dyn Fn(&str) -> anyhow::Result<String> + Send + Sync>;

#[derive(Deserialize)]
struct CreateSessionRequest {
    client_id: Option<String>,
    title: Option<String>,
}

#[derive(Deserialize)]
struct CreateMessageRequest {
    content: String,
}

#[derive(Serialize)]
struct HealthResponse {
    status: &'static str,
    service: &'static str,
}

#[derive(Serialize)]
struct CapabilitiesResponse {
    transport: Vec<&'static str>,
    features: Vec<&'static str>,
    compatibility_routes: Vec<&'static str>,
}

fn parse_bind_addr(value: Option<String>) -> anyhow::Result<SocketAddr> {
    value
        .unwrap_or_else(|| DEFAULT_BIND_ADDR.to_string())
        .parse()
        .map_err(Into::into)
}

pub fn server_addr_from_env() -> anyhow::Result<SocketAddr> {
    parse_bind_addr(std::env::var("DOTAGENTS_BIND").ok())
}

pub fn app() -> Router {
    app_with_prompt_executor(default_prompt_executor())
}

fn app_with_prompt_executor(prompt_executor: PromptExecutor) -> Router {
    let state = AppState {
        store: SessionStore::new(),
        prompt_executor,
    };

    Router::new()
        .route("/health", get(health))
        .merge(api_routes("/v1"))
        .merge(api_routes("/api"))
        .with_state(state)
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .layer(TraceLayer::new_for_http())
}

#[derive(Clone, Debug)]
struct DefaultTransientFailingProvider;

impl FalliblePromptProvider for DefaultTransientFailingProvider {
    fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
        Err(anyhow::anyhow!("deterministic primary failure"))
    }
}

fn should_use_tool_adapter_runtime_path(prompt: &str) -> bool {
    prompt
        .to_ascii_lowercase()
        .contains(DEFAULT_TOOL_PROMPT_TRIGGER)
}

fn should_use_agents_layering_runtime_path(prompt: &str) -> bool {
    prompt
        .to_ascii_lowercase()
        .contains(DEFAULT_LAYERING_PROMPT_TRIGGER)
}

fn layering_tool_registry_from_env() -> ToolAdapterRegistry {
    let env_value = std::env::var(DOTAGENTS_LAYERING_MCP_STDIO_SESSION_COMMAND_ENV).ok();
    let command_override = parse_layering_command_override(env_value.as_deref());
    let latency_budget_ms = parse_layering_latency_budget_ms(
        std::env::var(DOTAGENTS_LAYERING_MCP_STDIO_SESSION_LATENCY_BUDGET_MS_ENV)
            .ok()
            .as_deref(),
    );

    layering_tool_registry(command_override, latency_budget_ms)
}

fn parse_layering_command_override(raw_value: Option<&str>) -> Option<String> {
    let value = raw_value?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_string())
}

fn parse_layering_latency_budget_ms(raw_value: Option<&str>) -> Option<u64> {
    let value = raw_value?;
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<u64>().ok()
}

fn layering_tool_registry(
    command_override: Option<String>,
    latency_budget_ms: Option<u64>,
) -> ToolAdapterRegistry {
    match command_override {
        Some(command) => {
            let command = match latency_budget_ms {
                Some(latency_budget_ms) => StdioSessionMcpToolCommand::with_latency_budget(
                    "sh",
                    vec!["-c".to_string(), command],
                    latency_budget_ms,
                ),
                None => StdioSessionMcpToolCommand::new("sh", vec!["-c".to_string(), command]),
            };
            ToolAdapterRegistry::with_agents_layering_stdio_session_command(command)
        }
        None => ToolAdapterRegistry::with_deterministic_stdio_session_defaults(),
    }
}

fn prompt_executor_with_layering_registry(
    layering_tool_registry: ToolAdapterRegistry,
) -> PromptExecutor {
    let retry_policy = RetryPolicy::new(2).expect("default retry policy should be valid");
    let inspect_tool_registry = ToolAdapterRegistry::with_deterministic_defaults();
    let inspect_tool_adapters = vec![TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string()];
    let layering_tool_adapters = vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()];
    Arc::new(move |prompt: &str| {
        if should_use_agents_layering_runtime_path(prompt) {
            let result = execute_with_retry_fallback_and_tool_adapters(
                RetryFallbackWithToolAdaptersRequest {
                    prompt,
                    primary_backend: DEFAULT_PRIMARY_TOOL_BACKEND,
                    primary_provider: &DefaultTransientFailingProvider,
                    fallback_backend: BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER,
                    fallback_provider: &DeterministicAgentsLayeringJsonProvider,
                    retry_policy: &retry_policy,
                    required_tool_adapters: &layering_tool_adapters,
                },
                &layering_tool_registry,
            )?;
            return Ok(result.output);
        }

        if should_use_tool_adapter_runtime_path(prompt) {
            let result = execute_with_retry_fallback_and_tool_adapters(
                RetryFallbackWithToolAdaptersRequest {
                    prompt,
                    primary_backend: DEFAULT_PRIMARY_TOOL_BACKEND,
                    primary_provider: &DefaultTransientFailingProvider,
                    fallback_backend: BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                    fallback_provider: &DeterministicToolReasoningJsonProvider,
                    retry_policy: &retry_policy,
                    required_tool_adapters: &inspect_tool_adapters,
                },
                &inspect_tool_registry,
            )
            .expect("default tool-adapter runtime prompt execution should not fail");
            return Ok(result.output);
        }

        let result = execute_with_retry_and_fallback(
            prompt,
            BACKEND_DETERMINISTIC_FAKE_PROVIDER,
            &DeterministicFakeProvider,
            BACKEND_DETERMINISTIC_FAKE_PROVIDER,
            &DeterministicFakeProvider,
            &retry_policy,
        )
        .expect("default deterministic runtime prompt execution should not fail");
        Ok(result.output)
    })
}

fn default_prompt_executor() -> PromptExecutor {
    prompt_executor_with_layering_registry(layering_tool_registry_from_env())
}

fn api_routes(prefix: &str) -> Router<AppState> {
    Router::new()
        .route(&format!("{prefix}/capabilities"), get(capabilities))
        .route(
            &format!("{prefix}/sessions"),
            post(create_session).get(list_sessions),
        )
        .route(&format!("{prefix}/sessions/:id"), get(get_session))
        .route(
            &format!("{prefix}/sessions/:id/messages"),
            post(post_message).get(list_messages),
        )
        .route(
            &format!("{prefix}/sessions/:id/voice/start"),
            post(start_voice),
        )
        .route(
            &format!("{prefix}/sessions/:id/voice/stop"),
            post(stop_voice),
        )
        .route(
            &format!("{prefix}/sessions/:id/events"),
            get(session_events),
        )
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok",
        service: "dotagents-rs",
    })
}

async fn capabilities() -> Json<CapabilitiesResponse> {
    Json(CapabilitiesResponse {
        transport: vec!["http", "sse"],
        features: vec!["sessions", "messages", "voice_state", "desktop_opentui"],
        compatibility_routes: vec!["/v1", "/api"],
    })
}

async fn create_session(
    State(state): State<AppState>,
    body: Option<Json<CreateSessionRequest>>,
) -> (StatusCode, Json<Conversation>) {
    let title = body
        .as_ref()
        .and_then(|Json(payload)| payload.title.clone())
        .unwrap_or_else(|| "New conversation".to_string());
    let _client_id = body.and_then(|Json(payload)| payload.client_id);
    let session = state.store.create_session(title).await;
    (StatusCode::CREATED, Json(session))
}

async fn list_sessions(State(state): State<AppState>) -> Json<Vec<Conversation>> {
    Json(state.store.list_sessions().await)
}

async fn get_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Conversation>, StatusCode> {
    state
        .store
        .get_session(&id)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn list_messages(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<Message>>, StatusCode> {
    state
        .store
        .get_session(&id)
        .await
        .map(|session| Json(session.messages))
        .ok_or(StatusCode::NOT_FOUND)
}

async fn post_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<CreateMessageRequest>,
) -> Result<(StatusCode, Json<AgentTurn>), StatusCode> {
    let assistant_content =
        (state.prompt_executor)(&payload.content).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let turn = state
        .store
        .append_user_turn_with_assistant(&id, payload.content, assistant_content)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((StatusCode::CREATED, Json(turn)))
}

async fn start_voice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Conversation>, StatusCode> {
    state
        .store
        .set_voice_active(&id, true)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn stop_voice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Conversation>, StatusCode> {
    state
        .store
        .set_voice_active(&id, false)
        .await
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

async fn session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let session = state
        .store
        .get_session(&id)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    let payload = json!({ "type": "snapshot", "session": session });
    let stream = futures_util::stream::once(async move {
        Ok(Event::default().event("snapshot").data(payload.to_string()))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::{Method, Request},
    };
    use serde::de::DeserializeOwned;
    use serde_json::Value;
    use tower::ServiceExt;

    #[derive(Clone, Debug)]
    struct AlwaysFailingProvider;

    impl dotagents_runtime::FalliblePromptProvider for AlwaysFailingProvider {
        fn complete(&self, _prompt: &str) -> anyhow::Result<String> {
            Err(anyhow::anyhow!("deterministic primary failure"))
        }
    }

    #[derive(Clone, Debug)]
    struct DeterministicFallbackProvider;

    impl dotagents_runtime::FalliblePromptProvider for DeterministicFallbackProvider {
        fn complete(&self, prompt: &str) -> anyhow::Result<String> {
            Ok(format!("fallback response for `{prompt}`"))
        }
    }

    fn fallback_test_prompt_executor() -> PromptExecutor {
        let retry_policy = RetryPolicy::new(2).expect("test retry policy should be valid");
        Arc::new(move |prompt: &str| {
            let result = execute_with_retry_and_fallback(
                prompt,
                "primary_test_backend",
                &AlwaysFailingProvider,
                "fallback_test_backend",
                &DeterministicFallbackProvider,
                &retry_policy,
            )
            .expect("fallback test executor should always produce output");
            Ok(result.output)
        })
    }

    fn always_failing_prompt_executor() -> PromptExecutor {
        Arc::new(|_prompt: &str| Err(anyhow::anyhow!("deterministic prompt execution failure")))
    }

    fn request(method: Method, uri: &str) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .body(Body::empty())
            .unwrap()
    }

    fn json_request(method: Method, uri: &str, payload: Value) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))
            .unwrap()
    }

    async fn read_json<T: DeserializeOwned>(response: axum::response::Response) -> T {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    async fn read_text(response: axum::response::Response) -> String {
        let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn bind_address_defaults_to_local_server() {
        let addr = parse_bind_addr(None).unwrap();
        assert_eq!(addr, DEFAULT_BIND_ADDR.parse().unwrap());
    }

    #[test]
    fn bind_address_accepts_explicit_override() {
        let addr = parse_bind_addr(Some("0.0.0.0:4000".into())).unwrap();
        assert_eq!(addr, "0.0.0.0:4000".parse().unwrap());
        assert_eq!(
            server_addr_from_env().unwrap(),
            DEFAULT_BIND_ADDR.parse().unwrap()
        );
    }

    #[test]
    fn bind_address_rejects_invalid_socket_addresses() {
        assert!(parse_bind_addr(Some("not-an-address".into())).is_err());
    }

    #[tokio::test]
    async fn exposes_health_and_capabilities() {
        let router = app();

        let health = router
            .clone()
            .oneshot(request(Method::GET, "/health"))
            .await
            .unwrap();
        assert_eq!(health.status(), StatusCode::OK);
        let health_payload: Value = read_json(health).await;
        assert_eq!(health_payload["status"], "ok");
        assert_eq!(health_payload["service"], "dotagents-rs");

        let capabilities = router
            .oneshot(request(Method::GET, "/api/capabilities"))
            .await
            .unwrap();
        assert_eq!(capabilities.status(), StatusCode::OK);
        let capabilities_payload: Value = read_json(capabilities).await;
        assert_eq!(capabilities_payload["transport"], json!(["http", "sse"]));
        assert_eq!(
            capabilities_payload["compatibility_routes"],
            json!(["/v1", "/api"])
        );
    }

    #[tokio::test]
    async fn creates_lists_and_reads_sessions_across_route_prefixes() {
        let router = app();

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "client_id": "test-client", "title": "Desktop parity" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let created_session: Conversation = read_json(created).await;
        assert_eq!(created_session.title, "Desktop parity");

        let fallback = router
            .clone()
            .oneshot(request(Method::POST, "/api/sessions"))
            .await
            .unwrap();
        assert_eq!(fallback.status(), StatusCode::CREATED);
        let fallback_session: Conversation = read_json(fallback).await;
        assert_eq!(fallback_session.title, "New conversation");

        let listed = router
            .clone()
            .oneshot(request(Method::GET, "/v1/sessions"))
            .await
            .unwrap();
        assert_eq!(listed.status(), StatusCode::OK);
        let sessions: Vec<Conversation> = read_json(listed).await;
        assert_eq!(sessions.len(), 2);

        let fetched = router
            .oneshot(request(
                Method::GET,
                &format!("/api/sessions/{}", created_session.id),
            ))
            .await
            .unwrap();
        assert_eq!(fetched.status(), StatusCode::OK);
        let fetched_session: Conversation = read_json(fetched).await;
        assert_eq!(fetched_session.id, created_session.id);
    }

    #[tokio::test]
    async fn supports_messages_voice_state_and_snapshot_events() {
        let router = app();

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "Interactive test" }),
            ))
            .await
            .unwrap();
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Summarize the workspace status." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::CREATED);
        let turn: AgentTurn = read_json(posted_message).await;
        assert_eq!(turn.session.messages.len(), 2);
        assert_eq!(turn.user_message.content, "Summarize the workspace status.");
        assert!(turn
            .assistant_message
            .content
            .contains("Model integration is pending."));

        let listed_messages = router
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/api/sessions/{}/messages", session.id),
            ))
            .await
            .unwrap();
        assert_eq!(listed_messages.status(), StatusCode::OK);
        let messages: Vec<Message> = read_json(listed_messages).await;
        assert_eq!(messages.len(), 2);

        let listening = router
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/v1/sessions/{}/voice/start", session.id),
            ))
            .await
            .unwrap();
        assert_eq!(listening.status(), StatusCode::OK);
        let listening_session: Conversation = read_json(listening).await;
        assert_eq!(
            listening_session.state,
            dotagents_core::SessionState::Listening
        );

        let idle = router
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/api/sessions/{}/voice/stop", session.id),
            ))
            .await
            .unwrap();
        assert_eq!(idle.status(), StatusCode::OK);
        let idle_session: Conversation = read_json(idle).await;
        assert_eq!(idle_session.state, dotagents_core::SessionState::Idle);

        let events = router
            .oneshot(request(
                Method::GET,
                &format!("/v1/sessions/{}/events", session.id),
            ))
            .await
            .unwrap();
        assert_eq!(events.status(), StatusCode::OK);
        let body = read_text(events).await;
        assert!(body.contains("event: snapshot"));
        assert!(body.contains("data:"));
        assert!(body.contains("\"type\":\"snapshot\""));
        assert!(body.contains(&session.id));
    }

    #[tokio::test]
    async fn message_route_uses_runtime_retry_fallback_path() {
        let router = app_with_prompt_executor(fallback_test_prompt_executor());

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "Retry fallback integration" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Inspect config and patch it." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::CREATED);
        let turn: AgentTurn = read_json(posted_message).await;
        assert_eq!(turn.user_message.content, "Inspect config and patch it.");
        assert_eq!(
            turn.assistant_message.content,
            "fallback response for `Inspect config and patch it.`"
        );
    }

    #[tokio::test]
    async fn default_message_route_uses_tool_adapter_runtime_path_for_inspect_prompts() {
        let router = app();

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "Default tool adapter integration" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Inspect fixture config and suggest patch updates." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::CREATED);
        let turn: AgentTurn = read_json(posted_message).await;

        let assistant_payload: Value = serde_json::from_str(&turn.assistant_message.content)
            .expect("inspect prompts should return deterministic JSON output");
        assert!(assistant_payload.get("diagnosis").is_some());
        assert!(assistant_payload.get("target_files").is_some());
        assert!(assistant_payload.get("patch_summary").is_some());
        assert!(assistant_payload.get("tool_adapter_reports").is_some());
    }

    #[tokio::test]
    async fn default_message_route_uses_layering_runtime_path_for_agents_config_prompts() {
        let router = app();

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "Layering runtime integration" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Load global and workspace .agents config, report the winning agent, selected skills, and every overridden key as structured JSON." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::CREATED);
        let turn: AgentTurn = read_json(posted_message).await;

        let assistant_payload: Value = serde_json::from_str(&turn.assistant_message.content)
            .expect("agents config prompts should return deterministic JSON output");
        assert_eq!(assistant_payload["winning_agent_id"], "workspace-agent");
        assert_eq!(
            assistant_payload["selected_skills"],
            json!(["planning", "tooling", "delivery"])
        );
        assert_eq!(
            assistant_payload["overridden_keys"],
            json!(["model", "instructions", "skills"])
        );
        let reports = assistant_payload
            .get("tool_adapter_reports")
            .expect("tool adapter reports should exist")
            .as_array()
            .expect("tool adapter reports should be an array");
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0]["adapter_id"],
            Value::String(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string())
        );
        assert_eq!(
            reports[0]["output"]["transport"],
            "process_stdio_jsonrpc_session"
        );
        assert_eq!(
            reports[0]["output"]["session_id"],
            "deterministic-session-agents-layering-reporter"
        );
        assert_eq!(reports[0]["output"]["session_request_id"], 1);
        assert_eq!(reports[0]["output"]["session_initialized"], true);
    }

    #[tokio::test]
    async fn message_route_supports_external_stdio_session_command_override() {
        let layering_registry = ToolAdapterRegistry::with_agents_layering_stdio_session_command(
            StdioSessionMcpToolCommand::with_latency_budget(
                "sh",
                vec![
                    "-c".to_string(),
                    "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"external-session-agents-layering-reporter\",\"initialized\":true}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\",\"selected_skills\":[\"planning\",\"tooling\",\"delivery\"],\"overridden_keys\":[\"model\",\"instructions\",\"skills\"],\"analysis_scope\":\"external stdio session live report\",\"transport\":\"external_process_stdio_jsonrpc_session\",\"session_id\":\"external-session-agents-layering-reporter\",\"session_request_id\":1}}'"
                        .to_string(),
                ],
                5000,
            ),
        );
        let router =
            app_with_prompt_executor(prompt_executor_with_layering_registry(layering_registry));

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "External stdio layering integration" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Load global and workspace .agents config through a stateful MCP stdio session and report the winning agent, selected skills, and overridden keys as structured JSON." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::CREATED);
        let turn: AgentTurn = read_json(posted_message).await;

        let assistant_payload: Value = serde_json::from_str(&turn.assistant_message.content)
            .expect("external stdio session prompts should return deterministic JSON output");
        assert_eq!(assistant_payload["winning_agent_id"], "workspace-agent");
        assert_eq!(
            assistant_payload["tool_adapter_reports"][0]["output"]["transport"],
            "external_process_stdio_jsonrpc_session"
        );
        assert_eq!(
            assistant_payload["tool_adapter_reports"][0]["output"]["session_id"],
            "external-session-agents-layering-reporter"
        );
        assert_eq!(
            assistant_payload["tool_adapter_reports"][0]["output"]["session_request_id"],
            1
        );
        assert_eq!(
            assistant_payload["tool_adapter_reports"][0]["output"]["latency_budget_ms"],
            5000
        );
        assert_eq!(
            assistant_payload["tool_adapter_reports"][0]["output"]["latency_budget_within"],
            true
        );
        assert!(
            assistant_payload["tool_adapter_reports"][0]["output"]["latency_ms"]
                .as_u64()
                .is_some()
        );
    }

    #[tokio::test]
    async fn message_route_returns_internal_error_when_external_stdio_budget_is_exceeded() {
        let layering_registry = ToolAdapterRegistry::with_agents_layering_stdio_session_command(
            StdioSessionMcpToolCommand::with_latency_budget(
                "sh",
                vec![
                    "-c".to_string(),
                    "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"external-session-agents-layering-reporter\",\"initialized\":true}}'; read _; sleep 0.02; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\"}}'"
                        .to_string(),
                ],
                1,
            ),
        );
        let router =
            app_with_prompt_executor(prompt_executor_with_layering_registry(layering_registry));

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "External stdio latency budget exceeded" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "Load global and workspace .agents config through a stateful MCP stdio session and report the winning agent, selected skills, and overridden keys as structured JSON." }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn layering_tool_registry_uses_command_override_when_present() {
        let layering_registry = layering_tool_registry(Some(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"external-session-agents-layering-reporter\",\"initialized\":true}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\",\"selected_skills\":[\"planning\",\"tooling\",\"delivery\"],\"overridden_keys\":[\"model\",\"instructions\",\"skills\"],\"analysis_scope\":\"external stdio session live report\",\"transport\":\"external_process_stdio_jsonrpc_session\",\"session_id\":\"external-session-agents-layering-reporter\",\"session_request_id\":1}}'".to_string(),
        ), Some(5000));
        let required = vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()];
        let reports = layering_registry
            .execute_required("inspect workspace", &required)
            .expect("override registry should execute configured stdio session command");

        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].output["transport"],
            "external_process_stdio_jsonrpc_session"
        );
        assert_eq!(
            reports[0].output["session_id"],
            "external-session-agents-layering-reporter"
        );
        assert_eq!(reports[0].output["latency_budget_ms"], 5000);
        assert_eq!(reports[0].output["latency_budget_within"], true);
        assert!(reports[0].output["latency_ms"].as_u64().is_some());
    }

    #[test]
    fn layering_tool_registry_without_budget_uses_plain_command_override() {
        let layering_registry = layering_tool_registry(
            Some(
                "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"external-session-agents-layering-reporter\",\"initialized\":true}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\",\"transport\":\"external_process_stdio_jsonrpc_session\",\"session_id\":\"external-session-agents-layering-reporter\",\"session_request_id\":1}}'".to_string(),
            ),
            None,
        );
        let required = vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()];
        let reports = layering_registry
            .execute_required("inspect workspace", &required)
            .expect("override registry without budget should execute configured command");

        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].output["transport"],
            "external_process_stdio_jsonrpc_session"
        );
        assert_eq!(
            reports[0].output["latency_budget_ms"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn parse_layering_command_override_trims_and_rejects_empty_values() {
        assert_eq!(parse_layering_command_override(None), None);
        assert_eq!(parse_layering_command_override(Some("")), None);
        assert_eq!(parse_layering_command_override(Some("   \n\t  ")), None);
        assert_eq!(
            parse_layering_command_override(Some("  echo hi  ")),
            Some("echo hi".to_string())
        );
    }

    #[test]
    fn parse_layering_latency_budget_ms_trims_and_rejects_invalid_values() {
        assert_eq!(parse_layering_latency_budget_ms(None), None);
        assert_eq!(parse_layering_latency_budget_ms(Some("")), None);
        assert_eq!(parse_layering_latency_budget_ms(Some("  \n\t ")), None);
        assert_eq!(parse_layering_latency_budget_ms(Some("abc")), None);
        assert_eq!(parse_layering_latency_budget_ms(Some(" 5000 ")), Some(5000));
    }

    #[tokio::test]
    async fn returns_not_found_for_unknown_sessions() {
        let router = app();
        let missing_id = "missing-session";

        let get_session = router
            .clone()
            .oneshot(request(Method::GET, &format!("/v1/sessions/{missing_id}")))
            .await
            .unwrap();
        assert_eq!(get_session.status(), StatusCode::NOT_FOUND);

        let get_messages = router
            .clone()
            .oneshot(request(
                Method::GET,
                &format!("/v1/sessions/{missing_id}/messages"),
            ))
            .await
            .unwrap();
        assert_eq!(get_messages.status(), StatusCode::NOT_FOUND);

        let post_message = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{missing_id}/messages"),
                json!({ "content": "hello" }),
            ))
            .await
            .unwrap();
        assert_eq!(post_message.status(), StatusCode::NOT_FOUND);

        let start_voice = router
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/v1/sessions/{missing_id}/voice/start"),
            ))
            .await
            .unwrap();
        assert_eq!(start_voice.status(), StatusCode::NOT_FOUND);

        let stop_voice = router
            .clone()
            .oneshot(request(
                Method::POST,
                &format!("/v1/sessions/{missing_id}/voice/stop"),
            ))
            .await
            .unwrap();
        assert_eq!(stop_voice.status(), StatusCode::NOT_FOUND);

        let events = router
            .oneshot(request(
                Method::GET,
                &format!("/v1/sessions/{missing_id}/events"),
            ))
            .await
            .unwrap();
        assert_eq!(events.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn returns_internal_error_when_prompt_execution_fails() {
        let router = app_with_prompt_executor(always_failing_prompt_executor());

        let created = router
            .clone()
            .oneshot(json_request(
                Method::POST,
                "/v1/sessions",
                json!({ "title": "Prompt failure integration" }),
            ))
            .await
            .unwrap();
        assert_eq!(created.status(), StatusCode::CREATED);
        let session: Conversation = read_json(created).await;

        let posted_message = router
            .oneshot(json_request(
                Method::POST,
                &format!("/v1/sessions/{}/messages", session.id),
                json!({ "content": "force runtime error" }),
            ))
            .await
            .unwrap();
        assert_eq!(posted_message.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
