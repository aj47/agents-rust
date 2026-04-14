# Agent-Loop Evals

This directory holds the eval manifest for prompt-to-result performance checks.

Rules:

- keep prompts realistic, not toy prompts
- use deterministic verifiers
- require explicit `backend` values on `implemented` cases
- allow optional `stdio_session_command` on `deterministic_mcp_stdio_session_provider` cases to exercise external stdio-session server command overrides and optional latency budgets (`latency_budget_ms`)
- require explicit `tool_adapters` on `implemented` cases that depend on adapter orchestration
- keep implemented deterministic backends limited to:
  - `deterministic_fake_provider`
  - `deterministic_plan_json_provider`
  - `deterministic_retry_fallback_provider`
  - `deterministic_mcp_live_process_provider`
  - `deterministic_mcp_stdio_session_provider`
- `deterministic_mcp_stdio_session_provider` must execute through a long-lived fixture JSON-RPC stdio session process
- external stdio-session eval cases must keep deterministic JSON-RPC responses fixture-backed via explicit `stdio_session_command` values and should declare `latency_budget_ms` when latency reporting/enforcement is required
- keep deterministic tool adapters limited to:
  - `workspace_patch_analyzer`
  - `agents_layering_reporter`
- prefer exact or structured checks over fuzzy grading for core regressions
- update the parity ledger when a new eval unlocks a capability
