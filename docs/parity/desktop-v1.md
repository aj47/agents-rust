# Desktop V1 Parity Ledger

Upstream baseline:

- repo: `aj47/dotagents-mono`
- branch: `main`
- pinned commit: `a9a13f119653a832262f8f148a20ff8cc0d4034f`
- target: server and OpenTUI parity for the upstream desktop experience

Status legend:

- `implemented`: shipped in this repo and covered by tests
- `planned`: tracked and not yet shipped

| ID | Capability | Current owner | Acceptance signal | Status |
| --- | --- | --- | --- | --- |
| `api.health` | Health endpoint | `dotagents-server` | contract test | implemented |
| `api.capabilities` | Capability discovery on `/v1` and `/api` | `dotagents-server` | contract test | implemented |
| `session.lifecycle` | create, list, read sessions | `dotagents-core`, `dotagents-server` | contract test + core unit tests | implemented |
| `message.turns` | append user turn and return assistant turn snapshot | `dotagents-core`, `dotagents-server` | contract test + core unit tests | implemented |
| `voice.state` | start and stop session voice state | `dotagents-core`, `dotagents-server` | contract test + core unit tests | implemented |
| `session.snapshot_sse` | session snapshot events over SSE | `dotagents-server` | contract test | implemented |
| `tui.session_shell` | initial OpenTUI session shell and transcript display | `apps/opentui-desktop` | typecheck + manual smoke | implemented |
| `tui.text_input` | submit prompt from OpenTUI | `apps/opentui-desktop` | typecheck + manual smoke | implemented |
| `tui.voice_toggle` | push-to-talk state toggle in OpenTUI | `apps/opentui-desktop` | typecheck + manual smoke | implemented |
| `config.agents_layering` | layered `.agents` config loading and override semantics | `dotagents-config` | fixture tests against upstream examples | implemented |
| `agent.loop.execution.runtime_surface` | prompt-to-result runtime API with deterministic fake provider and eval-case execution | `dotagents-runtime` | runtime unit tests + fixture-backed manifest case execution | implemented |
| `agent.loop.execution.orchestration.backend_dispatch` | backend-aware eval execution routing with deterministic text and deterministic JSON providers | `dotagents-runtime` | runtime unit tests + fixture-backed implemented case execution | implemented |
| `agent.loop.execution.orchestration.tools_retries.retry_fallback` | deterministic retry + fallback execution path across provider adapters, wired into server message turns | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.runtime_surface` | deterministic tool-adapter registry orchestration attached to retry/fallback execution and inspect prompt message turns | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.runtime_surface` | deterministic MCP-bound tool adapter runtime surface with fake MCP client, retry/fallback enforcement, and server message-route wiring | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.live_execution.process_client` | process-backed MCP-bound tool adapter execution with deterministic command fixtures, retry/fallback enforcement, and server message-route wiring | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.live_execution.stdio_session_protocol.runtime_surface` | deterministic stateful MCP stdio-session tool adapter runtime orchestration with request sequencing, eval backend dispatch, and server message-route wiring | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.live_execution.stdio_session_protocol.live_server_integration.fixture_process` | stateful MCP JSON-RPC stdio session orchestration and retry policy enforcement against a long-lived fixture tool server process | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.live_execution.stdio_session_protocol.live_server_integration.external_servers.command_overrides` | configurable MCP JSON-RPC stdio session command overrides for external tool servers, wired through runtime eval execution and server message turns | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier | implemented |
| `agent.loop.execution.orchestration.tools_retries.tool_adapters.mcp_bindings.live_execution.stdio_session_protocol.live_server_integration.external_servers.latency_budget_tracking` | latency-budget reporting and budget enforcement for external MCP JSON-RPC stdio session servers | `dotagents-runtime`, `dotagents-server` | runtime unit tests + HTTP contract test + manifest-backed verifier + latency budget report | implemented |
| `provider.codex_auth` | model execution through Codex auth path | planned provider crate | e2e eval fixture | planned |
| `provider.openrouter_grok41fast` | model execution through OpenRouter using `grok-4.1-fast` | planned provider crate | e2e eval fixture | planned |
| `tooling.mcp_execution` | MCP tool discovery and execution | planned runtime crates | contract fixtures + e2e | planned |
| `agent.delegation` | multi-agent delegation loop | planned runtime crates | e2e eval fixture | planned |
| `voice.streaming` | real audio capture and STT flow | planned voice crate | e2e device harness | planned |
| `voice.tts_playback` | TTS response playback | planned voice crate | e2e device harness | planned |
| `history.persistence` | durable conversation history and recovery | planned persistence crate | integration tests + restart tests | planned |
| `observability.traces` | request and agent-loop observability | planned observability crate | integration tests + perf report | planned |

## Rules

- Any feature slice must update at least one row in this file.
- New parity rows require an acceptance signal before code lands.
- If upstream behavior changes, pin the new commit here in its own atomic slice.
