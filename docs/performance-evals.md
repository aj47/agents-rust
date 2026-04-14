# Performance Evals

## Goal

The primary performance metric is agent-loop time to a verified result.

That means each eval case needs:

- a realistic prompt
- a deterministic verifier
- a model/backend configuration
- a latency budget

Raw latency without output verification is not enough.

## Planned Runner Contract

The eval harness will eventually run one manifest against multiple backends:

- Codex auth
- OpenRouter with `grok-4.1-fast`

Each run should capture:

- wall-clock latency to final verified output
- retries or fallback use
- token usage when available
- pass or fail result

## Dataset Layout

Machine-readable eval cases live under:

- `fixtures/evals/agent-loop/manifest.json`

Each case should define:

- `id`
- `status`
- `backend` (`implemented` cases require an explicit backend; current deterministic backends are `deterministic_fake_provider`, `deterministic_plan_json_provider`, `deterministic_retry_fallback_provider`, `deterministic_mcp_live_process_provider`, and `deterministic_mcp_stdio_session_provider`)
- `stdio_session_command` (optional external command override for `deterministic_mcp_stdio_session_provider`; includes `program`, `args`, and optional `latency_budget_ms` for budget reporting/enforcement)
- `tool_adapters` (required when an implemented case depends on tool-adapter orchestration)
- `surface`
- `size`
- `prompt`
- `verifier`
- `latency_budget_ms`

## Current Direction

Implemented evals currently execute through deterministic runtime backends in `dotagents-runtime`:

1. `mvp_text_roundtrip` via `deterministic_fake_provider`
2. `medium_agent_plan_execution` via `deterministic_plan_json_provider`
3. `medium_tool_reasoning` via `deterministic_retry_fallback_provider` + `workspace_patch_analyzer`
4. `medium_agents_layering` via `deterministic_mcp_live_process_provider` + `agents_layering_reporter`
5. `medium_agents_layering_stdio_session` via `deterministic_mcp_stdio_session_provider` + `agents_layering_reporter` over a long-lived fixture JSON-RPC stdio process session
6. `medium_agents_layering_stdio_session_external` via `deterministic_mcp_stdio_session_provider` + `agents_layering_reporter` over an external command override passed through the eval manifest, including latency-budget reporting/enforcement

The next medium evals should cover:

1. stateful MCP stdio session protocol against external non-fixture MCP servers under provider-backed runs
2. cross-provider replay of medium tool-adapter evals under Codex auth and OpenRouter backends

These evals should be reusable across providers so performance comparisons stay honest.
