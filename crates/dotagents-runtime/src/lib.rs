use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BACKEND_DETERMINISTIC_FAKE_PROVIDER: &str = "deterministic_fake_provider";
pub const BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER: &str = "deterministic_plan_json_provider";
pub const BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER: &str =
    "deterministic_retry_fallback_provider";
pub const BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER: &str =
    "deterministic_tool_reasoning_json_provider";
pub const BACKEND_DETERMINISTIC_MCP_LIVE_PROCESS_PROVIDER: &str =
    "deterministic_mcp_live_process_provider";
pub const BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER: &str =
    "deterministic_mcp_stdio_session_provider";
pub const TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER: &str = "workspace_patch_analyzer";
pub const TOOL_ADAPTER_AGENTS_LAYERING_REPORTER: &str = "agents_layering_reporter";
const BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER: &str =
    "deterministic_transient_primary_provider";
const MCP_TOOL_ENV_ADAPTER_ID: &str = "DOTAGENTS_MCP_TOOL_ADAPTER_ID";
const MCP_TOOL_ENV_PROMPT: &str = "DOTAGENTS_MCP_TOOL_PROMPT";
const DETERMINISTIC_PROCESS_LAYERING_COMMAND: &str = r#"cat <<'JSON'
{"winning_agent_id":"workspace-agent","selected_skills":["planning","tooling","delivery"],"overridden_keys":["model","instructions","skills"],"analysis_scope":"deterministic live process mcp layering report","transport":"process_stdio"}
JSON"#;
const STDIO_SESSION_PROCESS_TRANSPORT: &str = "process_stdio_jsonrpc_session";
const DETERMINISTIC_STDIO_SESSION_LAYERING_COMMAND: &str = r#"session_id="deterministic-session-agents-layering-reporter"
initialized=0
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":[[:space:]]*\([0-9][0-9]*\).*/\1/p')
  method=$(printf '%s\n' "$line" | sed -n 's/.*"method":"\([^"]*\)".*/\1/p')
  if [ -z "$id" ]; then
    printf '{"jsonrpc":"2.0","id":0,"error":{"code":-32600,"message":"missing id"}}\n'
    continue
  fi
  if [ "$method" = "initialize" ]; then
    initialized=1
    printf '{"jsonrpc":"2.0","id":%s,"result":{"session_id":"%s","initialized":true}}\n' "$id" "$session_id"
    continue
  fi
  if [ "$method" = "tools/call" ]; then
    if [ "$initialized" -eq 0 ]; then
      printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32000,"message":"session not initialized"}}\n' "$id"
      continue
    fi
    printf '{"jsonrpc":"2.0","id":%s,"result":{"winning_agent_id":"workspace-agent","selected_skills":["planning","tooling","delivery"],"overridden_keys":["model","instructions","skills"],"analysis_scope":"deterministic stdio-session live jsonrpc process report","transport":"process_stdio_jsonrpc_session","session_id":"%s","session_request_id":%s}}\n' "$id" "$session_id" "$id"
    continue
  fi
  printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"method not found"}}\n' "$id"
done"#;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EvalManifest {
    pub version: u32,
    pub baseline_commit: String,
    pub cases: Vec<EvalCase>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct EvalCase {
    pub id: String,
    pub status: EvalCaseStatus,
    #[serde(default)]
    pub backend: Option<String>,
    #[serde(default)]
    pub stdio_session_command: Option<StdioSessionCommandConfig>,
    #[serde(default)]
    pub tool_adapters: Vec<String>,
    pub surface: String,
    pub size: String,
    pub prompt: String,
    pub verifier: OutputVerifier,
    pub latency_budget_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct StdioSessionCommandConfig {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub latency_budget_ms: Option<u64>,
}

impl StdioSessionCommandConfig {
    pub fn to_command(&self) -> StdioSessionMcpToolCommand {
        match self.latency_budget_ms {
            Some(latency_budget_ms) => StdioSessionMcpToolCommand::with_latency_budget(
                self.program.clone(),
                self.args.clone(),
                latency_budget_ms,
            ),
            None => StdioSessionMcpToolCommand::new(self.program.clone(), self.args.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalCaseStatus {
    Implemented,
    Planned,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OutputVerifier {
    ContainsAll { values: Vec<String> },
    JsonFields { fields: Vec<String> },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EvalCaseResult {
    pub case_id: String,
    pub output: String,
    pub verified: bool,
    pub latency_ms: u128,
    pub backend_used: String,
    pub attempts: usize,
    pub fallback_used: bool,
}

impl EvalCaseResult {
    pub fn within_latency_budget(&self, case: &EvalCase) -> bool {
        self.latency_ms <= u128::from(case.latency_budget_ms)
    }
}

pub trait PromptProvider {
    fn complete(&self, prompt: &str) -> String;
}

pub trait FalliblePromptProvider {
    fn complete(&self, prompt: &str) -> Result<String>;
}

impl<T: PromptProvider> FalliblePromptProvider for T {
    fn complete(&self, prompt: &str) -> Result<String> {
        Ok(PromptProvider::complete(self, prompt))
    }
}

pub trait ToolAdapter: Send + Sync {
    fn execute(&self, prompt: &str) -> Result<Value>;
}

pub trait McpToolClient: Send + Sync {
    fn call_tool(&self, adapter_id: &str, prompt: &str) -> Result<Value>;
}

pub struct McpBoundToolAdapter {
    adapter_id: String,
    client: Arc<dyn McpToolClient>,
}

impl McpBoundToolAdapter {
    pub fn new(adapter_id: impl Into<String>, client: Arc<dyn McpToolClient>) -> Self {
        Self {
            adapter_id: adapter_id.into(),
            client,
        }
    }
}

impl ToolAdapter for McpBoundToolAdapter {
    fn execute(&self, prompt: &str) -> Result<Value> {
        self.client.call_tool(&self.adapter_id, prompt)
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicFakeMcpToolClient;

impl McpToolClient for DeterministicFakeMcpToolClient {
    fn call_tool(&self, adapter_id: &str, prompt: &str) -> Result<Value> {
        match adapter_id {
            TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER => Ok(json!({
                "summary": format!("deterministic workspace patch analysis for prompt: {prompt}"),
                "target_files": ["./.agents/agents.md", "./.agents/skills/tooling.md"],
                "suggested_patch": "apply deterministic config and tooling alignment"
            })),
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER => Ok(json!({
                "winning_agent_id": "workspace-agent",
                "selected_skills": ["planning", "tooling", "delivery"],
                "overridden_keys": ["model", "instructions", "skills"],
                "analysis_scope": format!("deterministic MCP layering report for prompt: {prompt}")
            })),
            _ => Err(anyhow!(
                "deterministic fake mcp client does not provide tool `{adapter_id}`"
            )),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessMcpToolCommand {
    pub program: String,
    pub args: Vec<String>,
}

impl ProcessMcpToolCommand {
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ProcessMcpToolClient {
    commands: HashMap<String, ProcessMcpToolCommand>,
}

impl ProcessMcpToolClient {
    pub fn new(commands: HashMap<String, ProcessMcpToolCommand>) -> Self {
        Self { commands }
    }

    pub fn with_deterministic_layering_defaults() -> Self {
        let mut commands = HashMap::new();
        commands.insert(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(),
            ProcessMcpToolCommand::new(
                "sh",
                vec![
                    "-c".to_string(),
                    DETERMINISTIC_PROCESS_LAYERING_COMMAND.to_string(),
                ],
            ),
        );
        Self::new(commands)
    }
}

impl McpToolClient for ProcessMcpToolClient {
    fn call_tool(&self, adapter_id: &str, prompt: &str) -> Result<Value> {
        let command = self
            .commands
            .get(adapter_id)
            .ok_or_else(|| anyhow!("process mcp client does not provide tool `{adapter_id}`"))?;

        let output = std::process::Command::new(&command.program)
            .args(&command.args)
            .env(MCP_TOOL_ENV_ADAPTER_ID, adapter_id)
            .env(MCP_TOOL_ENV_PROMPT, prompt)
            .output()
            .with_context(|| {
                format!(
                    "failed to launch process mcp tool `{adapter_id}` using `{}`",
                    command.program
                )
            })?;

        ensure!(
            output.status.success(),
            "process mcp tool `{adapter_id}` failed with status {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );

        let stdout = String::from_utf8(output.stdout)
            .with_context(|| format!("process mcp tool `{adapter_id}` returned non-utf8 stdout"))?;
        let payload: Value = serde_json::from_str(stdout.trim())
            .with_context(|| format!("process mcp tool `{adapter_id}` returned invalid json"))?;
        ensure!(
            payload.is_object(),
            "process mcp tool `{adapter_id}` must return a JSON object"
        );

        Ok(payload)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StdioSessionMcpToolCommand {
    pub program: String,
    pub args: Vec<String>,
    pub latency_budget_ms: Option<u64>,
}

impl StdioSessionMcpToolCommand {
    pub fn new(program: impl Into<String>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            latency_budget_ms: None,
        }
    }

    pub fn with_latency_budget(
        program: impl Into<String>,
        args: Vec<String>,
        latency_budget_ms: u64,
    ) -> Self {
        Self {
            program: program.into(),
            args,
            latency_budget_ms: Some(latency_budget_ms),
        }
    }
}

struct StdioSessionProcessState {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_request_id: u64,
    initialized: bool,
    session_id: String,
}

impl StdioSessionProcessState {
    fn spawn(command: &StdioSessionMcpToolCommand, adapter_id: &str) -> Result<Self> {
        let mut child = Command::new(&command.program)
            .args(&command.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;

        let stdin = child
            .stdin
            .take()
            .expect("stdio session process should expose piped stdin");
        let stdout = child
            .stdout
            .take()
            .expect("stdio session process should expose piped stdout");

        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
            next_request_id: 0,
            initialized: false,
            session_id: format!("deterministic-session-{adapter_id}"),
        })
    }

    fn next_tool_request_id(&mut self) -> u64 {
        self.next_request_id += 1;
        self.next_request_id
    }
}

impl Drop for StdioSessionProcessState {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Clone)]
pub struct DeterministicStdioSessionMcpToolClient {
    commands: HashMap<String, StdioSessionMcpToolCommand>,
    sessions: Arc<Mutex<HashMap<String, StdioSessionProcessState>>>,
}

impl Default for DeterministicStdioSessionMcpToolClient {
    fn default() -> Self {
        Self::with_deterministic_layering_defaults()
    }
}

impl DeterministicStdioSessionMcpToolClient {
    pub fn new(commands: HashMap<String, StdioSessionMcpToolCommand>) -> Self {
        Self {
            commands,
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_deterministic_layering_defaults() -> Self {
        let mut commands = HashMap::new();
        commands.insert(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(),
            StdioSessionMcpToolCommand::new(
                "sh",
                vec![
                    "-c".to_string(),
                    DETERMINISTIC_STDIO_SESSION_LAYERING_COMMAND.to_string(),
                ],
            ),
        );
        Self::new(commands)
    }
}

fn send_stdio_session_jsonrpc_request(
    state: &mut StdioSessionProcessState,
    adapter_id: &str,
    phase: &str,
    request: &Value,
) -> Result<Value> {
    let mut request_line = request.to_string();
    request_line.push('\n');

    let _ = state.stdin.write_all(request_line.as_bytes());

    let mut response_line = String::new();
    let bytes_read = state
        .stdout
        .read_line(&mut response_line)
        .unwrap_or_default();
    ensure!(
        bytes_read > 0,
        "stdio session mcp tool `{adapter_id}` closed stdout during {phase}"
    );

    Ok(serde_json::from_str(response_line.trim())?)
}

fn parse_stdio_session_jsonrpc_result(
    response: Value,
    adapter_id: &str,
    phase: &str,
    expected_request_id: u64,
) -> Result<serde_json::Map<String, Value>> {
    let response_object = response.as_object().ok_or_else(|| {
        anyhow!("stdio session mcp tool `{adapter_id}` returned non-object payload during {phase}")
    })?;

    if let Some(error_payload) = response_object.get("error") {
        return Err(anyhow!(
            "stdio session mcp tool `{adapter_id}` returned json-rpc error during {phase}: {error_payload}"
        ));
    }

    let response_id = response_object
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| {
            anyhow!(
                "stdio session mcp tool `{adapter_id}` response id missing or not numeric during {phase}"
            )
        })?;
    ensure!(
        response_id == expected_request_id,
        "stdio session mcp tool `{adapter_id}` response id {response_id} did not match request id {expected_request_id} during {phase}"
    );

    let result = response_object.get("result").ok_or_else(|| {
        anyhow!("stdio session mcp tool `{adapter_id}` response missing result during {phase}")
    })?;
    let result_object = result.as_object().ok_or_else(|| {
        anyhow!(
            "stdio session mcp tool `{adapter_id}` result payload must be a JSON object during {phase}"
        )
    })?;
    Ok(result_object.clone())
}

impl McpToolClient for DeterministicStdioSessionMcpToolClient {
    fn call_tool(&self, adapter_id: &str, prompt: &str) -> Result<Value> {
        let command = self.commands.get(adapter_id).ok_or_else(|| {
            anyhow!("stdio session mcp client does not provide tool `{adapter_id}`")
        })?;
        let latency_budget_ms = command.latency_budget_ms;
        let started_at = Instant::now();

        let mut sessions = self
            .sessions
            .lock()
            .expect("stdio session mutex should not be poisoned");
        if !sessions.contains_key(adapter_id) {
            let state = StdioSessionProcessState::spawn(command, adapter_id)?;
            sessions.insert(adapter_id.to_string(), state);
        }

        let state = sessions
            .get_mut(adapter_id)
            .expect("stdio session state should exist after initialization");

        let mut session_initialized = false;
        if !state.initialized {
            let initialize_request = json!({
                "jsonrpc": "2.0",
                "id": 0_u64,
                "method": "initialize",
                "params": {
                    "adapter_id": adapter_id
                }
            });
            let initialize_response = send_stdio_session_jsonrpc_request(
                state,
                adapter_id,
                "initialize",
                &initialize_request,
            )?;
            let initialize_payload = parse_stdio_session_jsonrpc_result(
                initialize_response,
                adapter_id,
                "initialize",
                0,
            )?;
            state.session_id = initialize_payload
                .get("session_id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| state.session_id.clone());
            state.initialized = true;
            session_initialized = true;
        }

        let request_id = state.next_tool_request_id();
        let tool_call_request = json!({
            "jsonrpc": "2.0",
            "id": request_id,
            "method": "tools/call",
            "params": {
                "name": adapter_id,
                "arguments": {
                    "prompt": prompt
                }
            }
        });
        let tool_call_response = send_stdio_session_jsonrpc_request(
            state,
            adapter_id,
            "tools/call",
            &tool_call_request,
        )?;
        let mut payload = parse_stdio_session_jsonrpc_result(
            tool_call_response,
            adapter_id,
            "tools/call",
            request_id,
        )?;
        payload
            .entry("analysis_scope".to_string())
            .or_insert_with(|| {
                Value::String(format!(
                    "deterministic stdio-session live jsonrpc process report for prompt: {prompt}"
                ))
            });
        payload
            .entry("transport".to_string())
            .or_insert_with(|| Value::String(STDIO_SESSION_PROCESS_TRANSPORT.to_string()));
        payload
            .entry("session_id".to_string())
            .or_insert_with(|| Value::String(state.session_id.clone()));
        payload.insert("session_request_id".to_string(), Value::from(request_id));
        payload.insert(
            "session_initialized".to_string(),
            Value::Bool(session_initialized),
        );
        let latency_ms = started_at.elapsed().as_millis();
        payload.insert("latency_ms".to_string(), Value::from(latency_ms as u64));
        if let Some(latency_budget_ms) = latency_budget_ms {
            let within_budget = latency_ms <= u128::from(latency_budget_ms);
            payload.insert(
                "latency_budget_ms".to_string(),
                Value::from(latency_budget_ms),
            );
            payload.insert(
                "latency_budget_within".to_string(),
                Value::Bool(within_budget),
            );
            ensure!(
                within_budget,
                "stdio session mcp tool `{adapter_id}` exceeded latency budget {latency_budget_ms}ms with observed {latency_ms}ms"
            );
        }
        Ok(Value::Object(payload))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolAdapterInvocation {
    pub adapter_id: String,
    pub output: Value,
}

#[derive(Clone, Default)]
pub struct ToolAdapterRegistry {
    adapters: HashMap<String, Arc<dyn ToolAdapter>>,
}

impl ToolAdapterRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_deterministic_defaults() -> Self {
        let mut registry = Self::new();
        let client: Arc<dyn McpToolClient> = Arc::new(DeterministicFakeMcpToolClient);
        registry.register(
            TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER,
            Arc::new(McpBoundToolAdapter::new(
                TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER,
                Arc::clone(&client),
            )),
        );
        registry.register(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
            Arc::new(McpBoundToolAdapter::new(
                TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
                client,
            )),
        );
        registry
    }

    pub fn with_deterministic_live_mcp_defaults() -> Self {
        let mut registry = Self::new();
        let client: Arc<dyn McpToolClient> =
            Arc::new(ProcessMcpToolClient::with_deterministic_layering_defaults());
        registry.register(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
            Arc::new(McpBoundToolAdapter::new(
                TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
                client,
            )),
        );
        registry
    }

    pub fn with_deterministic_stdio_session_defaults() -> Self {
        Self::with_agents_layering_stdio_session_command(StdioSessionMcpToolCommand::new(
            "sh",
            vec![
                "-c".to_string(),
                DETERMINISTIC_STDIO_SESSION_LAYERING_COMMAND.to_string(),
            ],
        ))
    }

    pub fn with_agents_layering_stdio_session_command(command: StdioSessionMcpToolCommand) -> Self {
        let mut commands = HashMap::new();
        commands.insert(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(), command);
        Self::with_stdio_session_commands(commands)
    }

    fn with_stdio_session_commands(commands: HashMap<String, StdioSessionMcpToolCommand>) -> Self {
        let mut registry = Self::new();
        let adapter_ids: Vec<String> = commands.keys().cloned().collect();
        let client: Arc<dyn McpToolClient> =
            Arc::new(DeterministicStdioSessionMcpToolClient::new(commands));
        for adapter_id in adapter_ids {
            registry.register(
                adapter_id.clone(),
                Arc::new(McpBoundToolAdapter::new(adapter_id, Arc::clone(&client))),
            );
        }
        registry
    }

    pub fn register(&mut self, adapter_id: impl Into<String>, adapter: Arc<dyn ToolAdapter>) {
        self.adapters.insert(adapter_id.into(), adapter);
    }

    pub fn execute_required(
        &self,
        prompt: &str,
        adapter_ids: &[String],
    ) -> Result<Vec<ToolAdapterInvocation>> {
        let mut reports = Vec::with_capacity(adapter_ids.len());
        for adapter_id in adapter_ids {
            let adapter = self
                .adapters
                .get(adapter_id)
                .ok_or_else(|| anyhow!("required tool adapter `{adapter_id}` is not registered"))?;
            let output = adapter
                .execute(prompt)
                .with_context(|| format!("tool adapter `{adapter_id}` failed"))?;
            reports.push(ToolAdapterInvocation {
                adapter_id: adapter_id.clone(),
                output,
            });
        }
        Ok(reports)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryPolicy {
    pub max_attempts: usize,
}

impl RetryPolicy {
    pub fn new(max_attempts: usize) -> Result<Self> {
        ensure!(
            max_attempts > 0,
            "retry policy requires at least one attempt"
        );
        Ok(Self { max_attempts })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptExecutionResult {
    pub output: String,
    pub backend_used: String,
    pub attempts: usize,
    pub fallback_used: bool,
}

pub struct RetryFallbackWithToolAdaptersRequest<'a> {
    pub prompt: &'a str,
    pub primary_backend: &'a str,
    pub primary_provider: &'a dyn FalliblePromptProvider,
    pub fallback_backend: &'a str,
    pub fallback_provider: &'a dyn FalliblePromptProvider,
    pub retry_policy: &'a RetryPolicy,
    pub required_tool_adapters: &'a [String],
}

pub fn execute_with_retry_and_fallback(
    prompt: &str,
    primary_backend: &str,
    primary_provider: &dyn FalliblePromptProvider,
    fallback_backend: &str,
    fallback_provider: &dyn FalliblePromptProvider,
    retry_policy: &RetryPolicy,
) -> Result<PromptExecutionResult> {
    let mut last_primary_error: Option<anyhow::Error> = None;
    for attempt in 1..=retry_policy.max_attempts {
        match primary_provider.complete(prompt) {
            Ok(output) => {
                return Ok(PromptExecutionResult {
                    output,
                    backend_used: primary_backend.to_string(),
                    attempts: attempt,
                    fallback_used: false,
                });
            }
            Err(error) => last_primary_error = Some(error),
        }
    }

    match fallback_provider.complete(prompt) {
        Ok(output) => Ok(PromptExecutionResult {
            output,
            backend_used: fallback_backend.to_string(),
            attempts: retry_policy.max_attempts + 1,
            fallback_used: true,
        }),
        Err(fallback_error) => {
            let primary_error_message = last_primary_error
                .expect("retry policy guarantees at least one primary attempt")
                .to_string();
            Err(anyhow!(
                "primary backend `{primary_backend}` failed after {} attempts; last primary error: {primary_error_message}; fallback backend `{fallback_backend}` failed: {fallback_error}",
                retry_policy.max_attempts
            ))
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicFakeProvider;

impl PromptProvider for DeterministicFakeProvider {
    fn complete(&self, prompt: &str) -> String {
        format!("MVP response: I heard `{prompt}`. Model integration is pending.")
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicPlanJsonProvider;

impl PromptProvider for DeterministicPlanJsonProvider {
    fn complete(&self, prompt: &str) -> String {
        json!({
            "plan": [
                "parse request",
                "select deterministic runtime path",
                "return stable output envelope"
            ],
            "tools": ["none"],
            "final_answer": format!("Deterministic plan output for: {prompt}"),
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicToolReasoningJsonProvider;

impl PromptProvider for DeterministicToolReasoningJsonProvider {
    fn complete(&self, prompt: &str) -> String {
        json!({
            "diagnosis": format!(
                "deterministic analysis complete for prompt: {prompt}"
            ),
            "target_files": ["./.agents/agents.md", "./.agents/skills/tooling.md"],
            "patch_summary": "apply stable deterministic config and tooling updates"
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
pub struct DeterministicAgentsLayeringJsonProvider;

impl PromptProvider for DeterministicAgentsLayeringJsonProvider {
    fn complete(&self, prompt: &str) -> String {
        json!({
            "winning_agent_id": "workspace-agent",
            "selected_skills": ["planning", "tooling", "delivery"],
            "overridden_keys": ["model", "instructions", "skills"],
            "final_answer": format!("Deterministic layered config report for: {prompt}"),
        })
        .to_string()
    }
}

#[derive(Clone, Debug, Default)]
struct DeterministicAlwaysFailProvider;

impl FalliblePromptProvider for DeterministicAlwaysFailProvider {
    fn complete(&self, _prompt: &str) -> Result<String> {
        Err(anyhow!("deterministic primary provider failed"))
    }
}

fn attach_tool_adapter_reports(
    output: String,
    reports: &[ToolAdapterInvocation],
) -> Result<String> {
    if reports.is_empty() {
        return Ok(output);
    }

    let mut payload = serde_json::from_str::<Value>(&output)
        .context("tool-adapter orchestration requires JSON object output")?;

    let object = payload
        .as_object_mut()
        .ok_or_else(|| anyhow!("tool-adapter orchestration requires JSON object output"))?;

    let reports_json = reports
        .iter()
        .map(|report| {
            json!({
                "adapter_id": report.adapter_id,
                "output": report.output
            })
        })
        .collect();
    object.insert(
        "tool_adapter_reports".to_string(),
        Value::Array(reports_json),
    );
    Ok(payload.to_string())
}

pub fn execute_with_retry_fallback_and_tool_adapters(
    request: RetryFallbackWithToolAdaptersRequest<'_>,
    registry: &ToolAdapterRegistry,
) -> Result<PromptExecutionResult> {
    let mut execution = execute_with_retry_and_fallback(
        request.prompt,
        request.primary_backend,
        request.primary_provider,
        request.fallback_backend,
        request.fallback_provider,
        request.retry_policy,
    )?;

    let reports = registry.execute_required(request.prompt, request.required_tool_adapters)?;
    execution.output = attach_tool_adapter_reports(execution.output, &reports)?;
    Ok(execution)
}

pub struct AgentLoopRuntime<P> {
    provider: P,
}

impl<P: PromptProvider> AgentLoopRuntime<P> {
    pub fn new(provider: P) -> Self {
        Self { provider }
    }

    pub fn execute_prompt(&self, prompt: &str) -> String {
        self.provider.complete(prompt)
    }

    fn execute_case_prompt(&self, case: &EvalCase) -> Result<PromptExecutionResult> {
        match case.backend.as_deref() {
            Some(BACKEND_DETERMINISTIC_FAKE_PROVIDER) => Ok(PromptExecutionResult {
                output: self.execute_prompt(&case.prompt),
                backend_used: BACKEND_DETERMINISTIC_FAKE_PROVIDER.to_string(),
                attempts: 1,
                fallback_used: false,
            }),
            Some(BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER) => Ok(PromptExecutionResult {
                output: PromptProvider::complete(&DeterministicPlanJsonProvider, &case.prompt),
                backend_used: BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER.to_string(),
                attempts: 1,
                fallback_used: false,
            }),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER) => {
                let policy = RetryPolicy { max_attempts: 2 };
                let tool_registry = ToolAdapterRegistry::with_deterministic_defaults();
                execute_with_retry_fallback_and_tool_adapters(
                    RetryFallbackWithToolAdaptersRequest {
                        prompt: &case.prompt,
                        primary_backend: BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER,
                        primary_provider: &DeterministicAlwaysFailProvider,
                        fallback_backend: BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                        fallback_provider: &DeterministicToolReasoningJsonProvider,
                        retry_policy: &policy,
                        required_tool_adapters: &case.tool_adapters,
                    },
                    &tool_registry,
                )
            }
            Some(BACKEND_DETERMINISTIC_MCP_LIVE_PROCESS_PROVIDER) => {
                let policy = RetryPolicy { max_attempts: 2 };
                let tool_registry = ToolAdapterRegistry::with_deterministic_live_mcp_defaults();
                execute_with_retry_fallback_and_tool_adapters(
                    RetryFallbackWithToolAdaptersRequest {
                        prompt: &case.prompt,
                        primary_backend: BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER,
                        primary_provider: &DeterministicAlwaysFailProvider,
                        fallback_backend: BACKEND_DETERMINISTIC_MCP_LIVE_PROCESS_PROVIDER,
                        fallback_provider: &DeterministicAgentsLayeringJsonProvider,
                        retry_policy: &policy,
                        required_tool_adapters: &case.tool_adapters,
                    },
                    &tool_registry,
                )
            }
            Some(BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER) => {
                let policy = RetryPolicy { max_attempts: 2 };
                let tool_registry = case
                    .stdio_session_command
                    .as_ref()
                    .map(|command| {
                        ToolAdapterRegistry::with_agents_layering_stdio_session_command(
                            command.to_command(),
                        )
                    })
                    .unwrap_or_else(ToolAdapterRegistry::with_deterministic_stdio_session_defaults);
                execute_with_retry_fallback_and_tool_adapters(
                    RetryFallbackWithToolAdaptersRequest {
                        prompt: &case.prompt,
                        primary_backend: BACKEND_DETERMINISTIC_TRANSIENT_PRIMARY_PROVIDER,
                        primary_provider: &DeterministicAlwaysFailProvider,
                        fallback_backend: BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER,
                        fallback_provider: &DeterministicAgentsLayeringJsonProvider,
                        retry_policy: &policy,
                        required_tool_adapters: &case.tool_adapters,
                    },
                    &tool_registry,
                )
            }
            Some(backend) => Err(anyhow!(
                "eval case `{}` backend `{backend}` is not supported",
                case.id
            )),
            None => Err(anyhow!(
                "implemented eval case `{}` is missing backend",
                case.id
            )),
        }
    }

    pub fn run_case(&self, case: &EvalCase) -> Result<EvalCaseResult> {
        let started_at = Instant::now();
        let execution = self.execute_case_prompt(case)?;

        Ok(EvalCaseResult {
            case_id: case.id.clone(),
            verified: verify_output(&case.verifier, &execution.output),
            output: execution.output,
            latency_ms: started_at.elapsed().as_millis(),
            backend_used: execution.backend_used,
            attempts: execution.attempts,
            fallback_used: execution.fallback_used,
        })
    }

    pub fn run_implemented_case_by_id(
        &self,
        manifest: &EvalManifest,
        case_id: &str,
    ) -> Result<EvalCaseResult> {
        let case = find_case_by_id(manifest, case_id)
            .ok_or_else(|| anyhow!("eval case `{case_id}` was not found in manifest"))?;

        ensure!(
            case.status == EvalCaseStatus::Implemented,
            "eval case `{case_id}` is not implemented"
        );

        self.run_case(case)
    }
}

pub fn default_eval_manifest_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/evals/agent-loop/manifest.json")
}

pub fn load_eval_manifest(path: &Path) -> Result<EvalManifest> {
    let raw = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read eval manifest from {}", path.display()))?;

    serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse eval manifest json from {}", path.display()))
}

pub fn verify_output(verifier: &OutputVerifier, output: &str) -> bool {
    match verifier {
        OutputVerifier::ContainsAll { values } => values.iter().all(|value| output.contains(value)),
        OutputVerifier::JsonFields { fields } => match serde_json::from_str::<Value>(output) {
            Ok(Value::Object(json)) => fields.iter().all(|field| json.contains_key(field)),
            Ok(_) | Err(_) => false,
        },
    }
}

pub fn find_case_by_id<'a>(manifest: &'a EvalManifest, case_id: &str) -> Option<&'a EvalCase> {
    manifest.cases.iter().find(|case| case.id == case_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load_manifest() -> EvalManifest {
        let path = default_eval_manifest_path();
        load_eval_manifest(path.as_path()).expect("manifest fixture should load")
    }

    #[test]
    fn default_manifest_path_points_to_fixture_file() {
        let path = default_eval_manifest_path();
        assert!(path.exists());
        assert!(path.is_file());
    }

    #[test]
    fn stdio_session_command_config_to_command_defaults_to_no_budget() {
        let config = StdioSessionCommandConfig {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), "echo '{}'".to_string()],
            latency_budget_ms: None,
        };
        let command = config.to_command();
        assert_eq!(command.program, "sh");
        assert_eq!(
            command.args,
            vec!["-c".to_string(), "echo '{}'".to_string()]
        );
        assert_eq!(command.latency_budget_ms, None);
    }

    #[test]
    fn stdio_session_command_config_to_command_preserves_budget() {
        let config = StdioSessionCommandConfig {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), "echo '{}'".to_string()],
            latency_budget_ms: Some(5000),
        };
        let command = config.to_command();
        assert_eq!(command.program, "sh");
        assert_eq!(
            command.args,
            vec!["-c".to_string(), "echo '{}'".to_string()]
        );
        assert_eq!(command.latency_budget_ms, Some(5000));
    }

    #[test]
    fn loads_eval_manifest_fixture() {
        let manifest = load_manifest();
        assert_eq!(manifest.version, 1);
        assert_eq!(
            manifest.baseline_commit,
            "a9a13f119653a832262f8f148a20ff8cc0d4034f"
        );
        let mvp_case = find_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect("mvp_text_roundtrip case should exist");
        assert_eq!(
            mvp_case.backend.as_deref(),
            Some("deterministic_fake_provider")
        );
        assert!(mvp_case.tool_adapters.is_empty());

        let medium_case = find_case_by_id(&manifest, "medium_tool_reasoning")
            .expect("medium_tool_reasoning case should exist");
        assert_eq!(
            medium_case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER)
        );
        assert_eq!(
            medium_case.tool_adapters,
            vec![TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string()]
        );
        assert_eq!(medium_case.status, EvalCaseStatus::Implemented);

        let medium_plan_case = find_case_by_id(&manifest, "medium_agent_plan_execution")
            .expect("medium_agent_plan_execution case should exist");
        assert_eq!(
            medium_plan_case.backend.as_deref(),
            Some("deterministic_plan_json_provider")
        );
        assert!(medium_plan_case.tool_adapters.is_empty());
        assert_eq!(medium_plan_case.status, EvalCaseStatus::Implemented);

        let layering_case = find_case_by_id(&manifest, "medium_agents_layering")
            .expect("medium_agents_layering case should exist");
        assert_eq!(
            layering_case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_MCP_LIVE_PROCESS_PROVIDER)
        );
        assert_eq!(
            layering_case.tool_adapters,
            vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()]
        );
        assert_eq!(layering_case.status, EvalCaseStatus::Implemented);

        let stdio_layering_case =
            find_case_by_id(&manifest, "medium_agents_layering_stdio_session")
                .expect("medium_agents_layering_stdio_session case should exist");
        assert_eq!(
            stdio_layering_case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER)
        );
        assert_eq!(
            stdio_layering_case.tool_adapters,
            vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()]
        );
        assert_eq!(stdio_layering_case.status, EvalCaseStatus::Implemented);
        assert!(stdio_layering_case.stdio_session_command.is_none());

        let external_stdio_layering_case =
            find_case_by_id(&manifest, "medium_agents_layering_stdio_session_external")
                .expect("medium_agents_layering_stdio_session_external case should exist");
        assert_eq!(
            external_stdio_layering_case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER)
        );
        assert_eq!(
            external_stdio_layering_case.tool_adapters,
            vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()]
        );
        assert_eq!(
            external_stdio_layering_case
                .stdio_session_command
                .as_ref()
                .expect("external stdio case should include command override")
                .program,
            "sh".to_string()
        );
        assert_eq!(
            external_stdio_layering_case
                .stdio_session_command
                .as_ref()
                .expect("external stdio case should include command override")
                .latency_budget_ms,
            Some(5000)
        );
        assert_eq!(
            external_stdio_layering_case.status,
            EvalCaseStatus::Implemented
        );
    }

    #[test]
    fn loading_manifest_errors_for_missing_file() {
        let missing = std::env::temp_dir().join("dotagents-runtime-no-manifest.json");
        let error = load_eval_manifest(missing.as_path()).expect_err("missing file should fail");
        assert!(error
            .to_string()
            .contains("failed to read eval manifest from"));
    }

    #[test]
    fn loading_manifest_errors_for_invalid_json() {
        let invalid = std::env::temp_dir().join(format!(
            "dotagents-runtime-invalid-{}.json",
            std::process::id()
        ));
        std::fs::write(&invalid, "{ invalid").expect("invalid fixture should be written");

        let error = load_eval_manifest(invalid.as_path()).expect_err("invalid json should fail");
        assert!(error
            .to_string()
            .contains("failed to parse eval manifest json from"));

        std::fs::remove_file(invalid).expect("temp fixture should be removed");
    }

    #[test]
    fn executes_mvp_case_with_deterministic_fake_provider() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect("implemented case should execute");
        let case = find_case_by_id(&manifest, "mvp_text_roundtrip").expect("case should exist");

        assert_eq!(result.case_id, "mvp_text_roundtrip");
        assert!(result.verified);
        assert!(result.output.contains("MVP response"));
        assert!(result.output.contains(&case.prompt));
        assert_eq!(result.backend_used, BACKEND_DETERMINISTIC_FAKE_PROVIDER);
        assert_eq!(result.attempts, 1);
        assert!(!result.fallback_used);
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn missing_case_id_returns_error() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "does-not-exist")
            .expect_err("missing case id should fail");

        assert!(error.to_string().contains("was not found"));
    }

    #[test]
    fn planned_case_is_rejected() {
        let mut manifest = load_manifest();
        let case_id = manifest
            .cases
            .first()
            .expect("manifest should contain cases")
            .id
            .clone();
        manifest
            .cases
            .first_mut()
            .expect("manifest should contain cases")
            .status = EvalCaseStatus::Planned;
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, &case_id)
            .expect_err("planned case should not execute");

        assert!(error.to_string().contains("is not implemented"));
    }

    #[test]
    fn executes_medium_plan_case_with_verified_output() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_agent_plan_execution")
            .expect("implemented medium case should execute");
        let case =
            find_case_by_id(&manifest, "medium_agent_plan_execution").expect("case should exist");

        assert_eq!(result.case_id, "medium_agent_plan_execution");
        assert!(result.verified);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_PLAN_JSON_PROVIDER
        );
        assert_eq!(result.attempts, 1);
        assert!(!result.fallback_used);
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn implemented_case_requires_backend() {
        let mut manifest = load_manifest();
        let case = manifest
            .cases
            .iter_mut()
            .find(|case| case.id == "mvp_text_roundtrip")
            .expect("mvp case should exist");
        case.backend = None;

        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect_err("implemented case without backend should fail");

        assert!(error.to_string().contains("is missing backend"));
    }

    #[test]
    fn unknown_backend_is_rejected() {
        let mut manifest = load_manifest();
        let case = manifest
            .cases
            .iter_mut()
            .find(|case| case.id == "mvp_text_roundtrip")
            .expect("mvp case should exist");
        case.backend = Some("unknown_backend".to_string());

        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let error = runtime
            .run_implemented_case_by_id(&manifest, "mvp_text_roundtrip")
            .expect_err("unknown backend should fail");

        assert!(error.to_string().contains("is not supported"));
    }

    #[test]
    fn find_case_by_id_returns_none_for_unknown_case() {
        let manifest = load_manifest();
        assert!(find_case_by_id(&manifest, "missing").is_none());
    }

    #[test]
    fn verifier_checks_contains_all_values() {
        let verifier = OutputVerifier::ContainsAll {
            values: vec!["alpha".to_string(), "beta".to_string()],
        };

        assert!(verify_output(&verifier, "alpha and beta"));
        assert!(!verify_output(&verifier, "alpha only"));
    }

    #[test]
    fn verifier_checks_json_fields() {
        let verifier = OutputVerifier::JsonFields {
            fields: vec!["plan".to_string(), "tools".to_string()],
        };

        assert!(verify_output(
            &verifier,
            "{\"plan\":\"x\",\"tools\":[\"filesystem\"],\"final_answer\":\"ok\"}"
        ));
        assert!(!verify_output(&verifier, "{\"plan\":\"x\"}"));
        assert!(!verify_output(&verifier, "\"scalar\""));
        assert!(!verify_output(&verifier, "not-json"));
    }

    #[derive(Clone, Debug)]
    struct AlwaysFailingProvider;

    impl FalliblePromptProvider for AlwaysFailingProvider {
        fn complete(&self, _prompt: &str) -> Result<String> {
            Err(anyhow!("deterministic primary failure"))
        }
    }

    #[derive(Clone, Debug)]
    struct DeterministicFallbackProvider;

    impl FalliblePromptProvider for DeterministicFallbackProvider {
        fn complete(&self, prompt: &str) -> Result<String> {
            Ok(format!("fallback output for `{prompt}`"))
        }
    }

    #[derive(Clone, Debug)]
    struct JsonArrayFallbackProvider;

    impl FalliblePromptProvider for JsonArrayFallbackProvider {
        fn complete(&self, _prompt: &str) -> Result<String> {
            Ok("[]".to_string())
        }
    }

    #[derive(Clone, Debug)]
    struct FailingToolAdapter;

    impl ToolAdapter for FailingToolAdapter {
        fn execute(&self, _prompt: &str) -> Result<Value> {
            Err(anyhow!("deterministic tool adapter failure"))
        }
    }

    #[test]
    fn retry_policy_rejects_zero_attempts() {
        let error = RetryPolicy::new(0).expect_err("zero-attempt policy should fail");
        assert!(error
            .to_string()
            .contains("retry policy requires at least one attempt"));
    }

    #[test]
    fn retry_fallback_executor_uses_fallback_after_primary_retries() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let result = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &AlwaysFailingProvider,
            "fallback_backend",
            &DeterministicFallbackProvider,
            &policy,
        )
        .expect("fallback should succeed");

        assert_eq!(result.backend_used, "fallback_backend");
        assert!(result.fallback_used);
        assert_eq!(result.attempts, 3);
        assert_eq!(
            result.output,
            "fallback output for `summarize config drift`".to_string()
        );
    }

    #[test]
    fn retry_fallback_executor_uses_primary_when_first_attempt_succeeds() {
        let policy = RetryPolicy::new(3).expect("policy should build");
        let result = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &DeterministicFallbackProvider,
            "fallback_backend",
            &AlwaysFailingProvider,
            &policy,
        )
        .expect("primary should succeed immediately");

        assert_eq!(result.backend_used, "primary_backend");
        assert!(!result.fallback_used);
        assert_eq!(result.attempts, 1);
        assert_eq!(
            result.output,
            "fallback output for `summarize config drift`".to_string()
        );
    }

    #[test]
    fn retry_fallback_executor_returns_error_when_both_providers_fail() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let error = execute_with_retry_and_fallback(
            "summarize config drift",
            "primary_backend",
            &AlwaysFailingProvider,
            "fallback_backend",
            &AlwaysFailingProvider,
            &policy,
        )
        .expect_err("both failing providers should return error");

        let message = error.to_string();
        assert!(message.contains("primary backend `primary_backend` failed after 2 attempts"));
        assert!(message.contains("fallback backend `fallback_backend` failed"));
    }

    #[test]
    fn tool_adapter_registry_rejects_unknown_required_adapter() {
        let registry = ToolAdapterRegistry::new();
        let required = vec!["missing_adapter".to_string()];
        let error = registry
            .execute_required("inspect workspace", &required)
            .expect_err("unknown adapter should fail");
        assert!(error.to_string().contains("required tool adapter"));
    }

    #[test]
    fn deterministic_mcp_bound_adapter_rejects_unknown_tool_id() {
        let client: Arc<dyn McpToolClient> = Arc::new(DeterministicFakeMcpToolClient);
        let adapter = McpBoundToolAdapter::new("missing_tool", client);
        let error = adapter
            .execute("inspect workspace")
            .expect_err("missing deterministic fake mcp tool should fail");
        assert!(error
            .to_string()
            .contains("deterministic fake mcp client does not provide tool `missing_tool`"));
    }

    #[test]
    fn deterministic_fake_mcp_client_supports_layering_reporter() {
        let client = DeterministicFakeMcpToolClient;
        let output = client
            .call_tool(
                TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
                "inspect layered config",
            )
            .expect("layering reporter tool should be available");
        assert_eq!(
            output["winning_agent_id"],
            Value::String("workspace-agent".to_string())
        );
        assert!(output["analysis_scope"]
            .as_str()
            .expect("analysis_scope should be string")
            .contains("inspect layered config"));
    }

    #[test]
    fn process_mcp_tool_client_executes_registered_command() {
        let client = ProcessMcpToolClient::with_deterministic_layering_defaults();
        let output = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect("registered process mcp command should return output");
        assert_eq!(
            output["transport"],
            Value::String("process_stdio".to_string())
        );
    }

    #[test]
    fn process_mcp_tool_client_rejects_unknown_tool_id() {
        let client = ProcessMcpToolClient::with_deterministic_layering_defaults();
        let error = client
            .call_tool("missing_tool", "inspect workspace")
            .expect_err("missing process mcp tool should fail");
        assert!(error
            .to_string()
            .contains("process mcp client does not provide tool `missing_tool`"));
    }

    #[test]
    fn process_mcp_tool_client_surfaces_launch_failure() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            "failing_tool".to_string(),
            ProcessMcpToolCommand::new("dotagents-command-that-does-not-exist", Vec::new()),
        );
        let client = ProcessMcpToolClient::new(commands);
        let error = client
            .call_tool("failing_tool", "inspect workspace")
            .expect_err("missing command binary should fail");
        assert!(error
            .to_string()
            .contains("failed to launch process mcp tool `failing_tool`"));
    }

    #[test]
    fn process_mcp_tool_client_surfaces_non_success_exit() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            "failing_tool".to_string(),
            ProcessMcpToolCommand::new(
                "sh",
                vec![
                    "-c".to_string(),
                    "echo deterministic process failure 1>&2; exit 7".to_string(),
                ],
            ),
        );
        let client = ProcessMcpToolClient::new(commands);
        let error = client
            .call_tool("failing_tool", "inspect workspace")
            .expect_err("non-zero process exit should fail");
        let message = error.to_string();
        assert!(message.contains("process mcp tool `failing_tool` failed with status"));
        assert!(message.contains("deterministic process failure"));
    }

    #[test]
    fn process_mcp_tool_client_rejects_invalid_json_output() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            "invalid_json_tool".to_string(),
            ProcessMcpToolCommand::new("sh", vec!["-c".to_string(), "echo not-json".to_string()]),
        );
        let client = ProcessMcpToolClient::new(commands);
        let error = client
            .call_tool("invalid_json_tool", "inspect workspace")
            .expect_err("invalid json output should fail");
        assert!(error
            .to_string()
            .contains("process mcp tool `invalid_json_tool` returned invalid json"));
    }

    #[test]
    fn process_mcp_tool_client_rejects_non_utf8_stdout() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            "non_utf8_tool".to_string(),
            ProcessMcpToolCommand::new("sh", vec!["-c".to_string(), "printf '\\377'".to_string()]),
        );
        let client = ProcessMcpToolClient::new(commands);
        let error = client
            .call_tool("non_utf8_tool", "inspect workspace")
            .expect_err("non-utf8 stdout should fail");
        assert!(error
            .to_string()
            .contains("process mcp tool `non_utf8_tool` returned non-utf8 stdout"));
    }

    #[test]
    fn process_mcp_tool_client_rejects_non_object_json_output() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            "scalar_json_tool".to_string(),
            ProcessMcpToolCommand::new("sh", vec!["-c".to_string(), "echo '[]'".to_string()]),
        );
        let client = ProcessMcpToolClient::new(commands);
        let error = client
            .call_tool("scalar_json_tool", "inspect workspace")
            .expect_err("non-object json should fail");
        assert!(error
            .to_string()
            .contains("process mcp tool `scalar_json_tool` must return a JSON object"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_tracks_request_sequence() {
        let client = DeterministicStdioSessionMcpToolClient::default();
        let first = client
            .call_tool(
                TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
                "inspect first prompt",
            )
            .expect("first stdio session call should succeed");
        let second = client
            .call_tool(
                TOOL_ADAPTER_AGENTS_LAYERING_REPORTER,
                "inspect second prompt",
            )
            .expect("second stdio session call should succeed");

        assert_eq!(first["transport"], "process_stdio_jsonrpc_session");
        assert_eq!(first["session_request_id"], 1);
        assert_eq!(first["session_initialized"], true);
        assert_eq!(second["transport"], "process_stdio_jsonrpc_session");
        assert_eq!(second["session_request_id"], 2);
        assert_eq!(second["session_initialized"], false);
        assert_eq!(first["session_id"], second["session_id"]);
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_rejects_unknown_tool_id() {
        let client = DeterministicStdioSessionMcpToolClient::default();
        let error = client
            .call_tool("missing_tool", "inspect workspace")
            .expect_err("missing stdio session mcp tool should fail");
        assert!(error
            .to_string()
            .contains("stdio session mcp client does not provide tool `missing_tool`"));
    }

    fn stdio_session_test_client(script: &str) -> DeterministicStdioSessionMcpToolClient {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(),
            StdioSessionMcpToolCommand::new("sh", vec!["-c".to_string(), script.to_string()]),
        );
        DeterministicStdioSessionMcpToolClient::new(commands)
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_surfaces_launch_failure() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(),
            StdioSessionMcpToolCommand::new("dotagents-command-that-does-not-exist", Vec::new()),
        );
        let client = DeterministicStdioSessionMcpToolClient::new(commands);
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("missing stdio session command binary should fail");
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_write_failure() {
        let client = stdio_session_test_client("exit 0");
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("initialize request write/read should fail when process exits");
        let message = error.to_string();
        assert!(!message.is_empty());
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_surfaces_initialize_pipe_write_error() {
        let client = stdio_session_test_client("exec 0<&-; sleep 0.1");
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("closed stdin should cause initialize write failure");
        assert!(!error.to_string().is_empty());
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_non_object_payload() {
        let client = stdio_session_test_client("read _; echo '[]'");
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("non-object initialize payload should fail");
        assert!(error
            .to_string()
            .contains("returned non-object payload during initialize"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_jsonrpc_error() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"error\":{\"message\":\"boom\"}}'",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("initialize json-rpc error payload should fail");
        assert!(error
            .to_string()
            .contains("returned json-rpc error during initialize"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_missing_id() {
        let client =
            stdio_session_test_client("read _; echo '{\"jsonrpc\":\"2.0\",\"result\":{}}'");
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("initialize response without id should fail");
        assert!(error
            .to_string()
            .contains("response id missing or not numeric during initialize"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_missing_result() {
        let client = stdio_session_test_client("read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0}'");
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("initialize response without result should fail");
        assert!(error
            .to_string()
            .contains("response missing result during initialize"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_initialize_non_object_result() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":[]}'",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("initialize response with non-object result should fail");
        assert!(error
            .to_string()
            .contains("result payload must be a JSON object during initialize"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_tool_call_send_failure() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; exit 0",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("tools/call request write/read should fail when process exits");
        let message = error.to_string();
        assert!(!message.is_empty());
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_uses_fallback_session_id_when_initialize_omits_it(
    ) {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"initialized\":true}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\",\"selected_skills\":[\"planning\"],\"overridden_keys\":[\"model\"]}}'",
        );
        let output = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect("missing initialize session_id should fall back to deterministic session id");
        assert_eq!(
            output["session_id"],
            Value::String("deterministic-session-agents_layering_reporter".to_string())
        );
        assert_eq!(output["session_request_id"], 1);
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_tool_call_invalid_json() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; read _; echo not-json",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("invalid tools/call json response should fail");
        assert!(error.to_string().contains("expected"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_tool_call_jsonrpc_error() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"error\":{\"message\":\"boom\"}}'",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("tools/call json-rpc error payload should fail");
        assert!(error
            .to_string()
            .contains("returned json-rpc error during tools/call"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_tool_call_missing_result() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1}'",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("tools/call response without result should fail");
        assert!(error
            .to_string()
            .contains("response missing result during tools/call"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_reports_tool_call_non_object_result() {
        let client = stdio_session_test_client(
            "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":[]}'",
        );
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("tools/call response with non-object result should fail");
        assert!(error
            .to_string()
            .contains("result payload must be a JSON object during tools/call"));
    }

    #[test]
    fn deterministic_stdio_session_mcp_tool_client_enforces_latency_budget() {
        let mut commands = std::collections::HashMap::new();
        commands.insert(
            TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string(),
            StdioSessionMcpToolCommand::with_latency_budget(
                "sh",
                vec![
                    "-c".to_string(),
                    "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"fixture-session\"}}'; read _; sleep 0.02; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\"}}'"
                        .to_string(),
                ],
                1,
            ),
        );
        let client = DeterministicStdioSessionMcpToolClient::new(commands);
        let error = client
            .call_tool(TOOL_ADAPTER_AGENTS_LAYERING_REPORTER, "inspect workspace")
            .expect_err("over-budget stdio session command should fail");
        assert!(error.to_string().contains("exceeded latency budget 1ms"));
    }

    #[test]
    fn tool_adapter_registry_supports_custom_agents_layering_stdio_session_command() {
        let command = StdioSessionMcpToolCommand::new(
            "sh",
            vec![
                "-c".to_string(),
                "read _; echo '{\"jsonrpc\":\"2.0\",\"id\":0,\"result\":{\"session_id\":\"external-session-agents-layering-reporter\",\"initialized\":true}}'; read _; echo '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"winning_agent_id\":\"workspace-agent\",\"selected_skills\":[\"planning\",\"tooling\",\"delivery\"],\"overridden_keys\":[\"model\",\"instructions\",\"skills\"],\"analysis_scope\":\"external stdio session live report\",\"transport\":\"external_process_stdio_jsonrpc_session\",\"session_id\":\"external-session-agents-layering-reporter\",\"session_request_id\":1}}'"
                    .to_string(),
            ],
        );
        let registry = ToolAdapterRegistry::with_agents_layering_stdio_session_command(command);
        let required = vec![TOOL_ADAPTER_AGENTS_LAYERING_REPORTER.to_string()];
        let reports = registry
            .execute_required("inspect workspace", &required)
            .expect("custom stdio session command should execute");

        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].output["transport"],
            Value::String("external_process_stdio_jsonrpc_session".to_string())
        );
        assert_eq!(
            reports[0].output["session_id"],
            Value::String("external-session-agents-layering-reporter".to_string())
        );
    }

    #[test]
    fn tool_adapter_registry_surfaces_adapter_execution_failures() {
        let mut registry = ToolAdapterRegistry::new();
        registry.register("failing_adapter", Arc::new(FailingToolAdapter));
        let required = vec!["failing_adapter".to_string()];
        let error = registry
            .execute_required("inspect workspace", &required)
            .expect_err("failing adapter should return error");
        assert!(error
            .to_string()
            .contains("tool adapter `failing_adapter` failed"));
    }

    #[test]
    fn retry_fallback_with_tool_adapters_attaches_adapter_reports() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let registry = ToolAdapterRegistry::with_deterministic_defaults();
        let required = vec![TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string()];
        let result = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                fallback_provider: &DeterministicToolReasoningJsonProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect("fallback with adapters should succeed");

        let payload: Value =
            serde_json::from_str(&result.output).expect("result output should be valid json");
        assert!(payload.get("tool_adapter_reports").is_some());
        let reports = payload
            .get("tool_adapter_reports")
            .expect("reports field should exist")
            .as_array()
            .expect("reports should be an array");
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0]["adapter_id"],
            Value::String(TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string())
        );
    }

    #[test]
    fn retry_fallback_with_tool_adapters_rejects_non_json_output() {
        let policy = RetryPolicy::new(1).expect("policy should build");
        let registry = ToolAdapterRegistry::with_deterministic_defaults();
        let required = vec![TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string()];
        let error = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: "fallback_backend",
                fallback_provider: &DeterministicFallbackProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect_err("non-json fallback output should fail when adapters are required");
        assert!(error
            .to_string()
            .contains("tool-adapter orchestration requires JSON object output"));
    }

    #[test]
    fn retry_fallback_with_tool_adapters_rejects_non_object_json_output() {
        let policy = RetryPolicy::new(1).expect("policy should build");
        let registry = ToolAdapterRegistry::with_deterministic_defaults();
        let required = vec![TOOL_ADAPTER_WORKSPACE_PATCH_ANALYZER.to_string()];
        let error = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: "fallback_backend",
                fallback_provider: &JsonArrayFallbackProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect_err("array json fallback output should fail when adapters are required");
        assert!(error
            .to_string()
            .contains("tool-adapter orchestration requires JSON object output"));
    }

    #[test]
    fn retry_fallback_with_tool_adapters_allows_empty_required_list() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let registry = ToolAdapterRegistry::with_deterministic_defaults();
        let required: Vec<String> = Vec::new();
        let result = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                fallback_provider: &DeterministicToolReasoningJsonProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect("empty required adapter list should succeed");

        let payload: Value =
            serde_json::from_str(&result.output).expect("result output should be valid json");
        assert!(payload.get("tool_adapter_reports").is_none());
    }

    #[test]
    fn retry_fallback_with_tool_adapters_propagates_retry_failure() {
        let policy = RetryPolicy::new(2).expect("policy should build");
        let registry = ToolAdapterRegistry::with_deterministic_defaults();
        let required: Vec<String> = Vec::new();
        let error = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: "fallback_backend",
                fallback_provider: &AlwaysFailingProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect_err("primary and fallback failures should propagate");

        assert!(error
            .to_string()
            .contains("primary backend `primary_backend` failed after 2 attempts"));
    }

    #[test]
    fn retry_fallback_with_tool_adapters_rejects_missing_required_adapter() {
        let policy = RetryPolicy::new(1).expect("policy should build");
        let registry = ToolAdapterRegistry::new();
        let required = vec!["missing_adapter".to_string()];
        let error = execute_with_retry_fallback_and_tool_adapters(
            RetryFallbackWithToolAdaptersRequest {
                prompt: "inspect workspace",
                primary_backend: "primary_backend",
                primary_provider: &AlwaysFailingProvider,
                fallback_backend: BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER,
                fallback_provider: &DeterministicToolReasoningJsonProvider,
                retry_policy: &policy,
                required_tool_adapters: &required,
            },
            &registry,
        )
        .expect_err("missing required adapter should fail");

        assert!(error
            .to_string()
            .contains("required tool adapter `missing_adapter`"));
    }

    #[test]
    fn executes_medium_tool_reasoning_case_with_retry_fallback_backend() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_tool_reasoning")
            .expect("implemented medium_tool_reasoning should execute");
        let case = find_case_by_id(&manifest, "medium_tool_reasoning").expect("case should exist");

        assert_eq!(
            case.backend.as_deref(),
            Some(BACKEND_DETERMINISTIC_RETRY_FALLBACK_PROVIDER)
        );
        assert_eq!(result.case_id, "medium_tool_reasoning");
        assert!(result.verified);
        assert!(result.fallback_used);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_TOOL_REASONING_JSON_PROVIDER
        );
        assert_eq!(result.attempts, 3);
        let output_json: Value = serde_json::from_str(&result.output)
            .expect("medium tool reasoning output should be valid json");
        assert!(output_json.get("tool_adapter_reports").is_some());
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn executes_medium_agents_layering_case_with_mcp_bound_tool_adapter() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_agents_layering")
            .expect("implemented medium_agents_layering should execute");
        let case = find_case_by_id(&manifest, "medium_agents_layering").expect("case should exist");

        assert_eq!(result.case_id, "medium_agents_layering");
        assert!(result.verified);
        assert!(result.fallback_used);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_MCP_LIVE_PROCESS_PROVIDER
        );
        assert_eq!(result.attempts, 3);
        let output_json: Value = serde_json::from_str(&result.output)
            .expect("medium agents layering output should be valid json");
        assert!(output_json.get("winning_agent_id").is_some());
        assert!(output_json.get("selected_skills").is_some());
        assert!(output_json.get("overridden_keys").is_some());
        assert!(output_json.get("tool_adapter_reports").is_some());
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["transport"],
            "process_stdio"
        );
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn executes_medium_agents_layering_stdio_session_case() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_agents_layering_stdio_session")
            .expect("implemented stdio session case should execute");
        let case = find_case_by_id(&manifest, "medium_agents_layering_stdio_session")
            .expect("case should exist");

        assert_eq!(result.case_id, "medium_agents_layering_stdio_session");
        assert!(result.verified);
        assert!(result.fallback_used);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER
        );
        assert_eq!(result.attempts, 3);

        let output_json: Value = serde_json::from_str(&result.output)
            .expect("stdio session output should be valid json");
        assert_eq!(output_json["winning_agent_id"], "workspace-agent");
        assert_eq!(
            output_json["selected_skills"],
            json!(["planning", "tooling", "delivery"])
        );
        assert_eq!(
            output_json["overridden_keys"],
            json!(["model", "instructions", "skills"])
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["transport"],
            "process_stdio_jsonrpc_session"
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_id"],
            "deterministic-session-agents-layering-reporter"
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_request_id"],
            1
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_initialized"],
            true
        );
        assert!(result.within_latency_budget(case));
    }

    #[test]
    fn executes_medium_agents_layering_stdio_session_external_case() {
        let manifest = load_manifest();
        let runtime = AgentLoopRuntime::new(DeterministicFakeProvider);
        let result = runtime
            .run_implemented_case_by_id(&manifest, "medium_agents_layering_stdio_session_external")
            .expect("implemented external stdio session case should execute");
        let case = find_case_by_id(&manifest, "medium_agents_layering_stdio_session_external")
            .expect("case should exist");

        assert_eq!(
            result.case_id,
            "medium_agents_layering_stdio_session_external"
        );
        assert!(result.verified);
        assert!(result.fallback_used);
        assert_eq!(
            result.backend_used,
            BACKEND_DETERMINISTIC_MCP_STDIO_SESSION_PROVIDER
        );
        assert_eq!(result.attempts, 3);

        let output_json: Value = serde_json::from_str(&result.output)
            .expect("external stdio session output should be valid json");
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["transport"],
            "external_process_stdio_jsonrpc_session"
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_id"],
            "external-session-agents-layering-reporter"
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_request_id"],
            1
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["session_initialized"],
            true
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["latency_budget_ms"],
            5000
        );
        assert_eq!(
            output_json["tool_adapter_reports"][0]["output"]["latency_budget_within"],
            true
        );
        assert!(
            output_json["tool_adapter_reports"][0]["output"]["latency_ms"]
                .as_u64()
                .is_some()
        );
        assert!(result.within_latency_budget(case));
    }
}
