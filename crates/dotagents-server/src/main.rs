use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
    Json, Router,
};
use dotagents_core::{AgentTurn, Conversation, SessionStore};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{convert::Infallible, net::SocketAddr};
use tokio::net::TcpListener;
use tower_http::{cors::{Any, CorsLayer}, trace::TraceLayer};

#[derive(Clone)]
struct AppState {
    store: SessionStore,
}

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

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let addr: SocketAddr = std::env::var("DOTAGENTS_BIND")
        .unwrap_or_else(|_| "127.0.0.1:3777".into())
        .parse()?;
    let listener = TcpListener::bind(addr).await?;
    tracing::info!(%addr, "starting dotagents server");
    axum::serve(listener, app()).await?;
    Ok(())
}

fn app() -> Router {
    let state = AppState { store: SessionStore::new() };
    Router::new()
        .route("/health", get(health))
        .merge(api_routes("/v1"))
        .merge(api_routes("/api"))
        .with_state(state)
        .layer(CorsLayer::new().allow_origin(Any).allow_methods(Any).allow_headers(Any))
        .layer(TraceLayer::new_for_http())
}

fn api_routes(prefix: &str) -> Router<AppState> {
    Router::new()
        .route(&format!("{prefix}/capabilities"), get(capabilities))
        .route(&format!("{prefix}/sessions"), post(create_session).get(list_sessions))
        .route(&format!("{prefix}/sessions/:id"), get(get_session))
        .route(&format!("{prefix}/sessions/:id/messages"), post(post_message).get(list_messages))
        .route(&format!("{prefix}/sessions/:id/voice/start"), post(start_voice))
        .route(&format!("{prefix}/sessions/:id/voice/stop"), post(stop_voice))
        .route(&format!("{prefix}/sessions/:id/events"), get(session_events))
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse { status: "ok", service: "dotagents-rs" })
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
    state.store.get_session(&id).await.map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn list_messages(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<dotagents_core::Message>>, StatusCode> {
    state.store.get_session(&id).await.map(|s| Json(s.messages)).ok_or(StatusCode::NOT_FOUND)
}

async fn post_message(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(payload): Json<CreateMessageRequest>,
) -> Result<(StatusCode, Json<AgentTurn>), StatusCode> {
    let turn = state
        .store
        .append_user_turn(&id, payload.content)
        .await
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok((StatusCode::CREATED, Json(turn)))
}

async fn start_voice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Conversation>, StatusCode> {
    state.store.set_voice_active(&id, true).await.map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn stop_voice(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Conversation>, StatusCode> {
    state.store.set_voice_active(&id, false).await.map(Json).ok_or(StatusCode::NOT_FOUND)
}

async fn session_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Sse<impl futures_core::Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let session = state.store.get_session(&id).await.ok_or(StatusCode::NOT_FOUND)?;
    let payload = json!({ "type": "snapshot", "session": session });
    let stream = futures_util::stream::once(async move {
        Ok(Event::default().event("snapshot").data(payload.to_string()))
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}
