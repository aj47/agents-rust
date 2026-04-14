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
- `backend` (`implemented` cases require an explicit backend; current deterministic backends are `deterministic_fake_provider` and `deterministic_plan_json_provider`)
- `surface`
- `size`
- `prompt`
- `verifier`
- `latency_budget_ms`

## Current Direction

Implemented evals currently execute through deterministic runtime backends in `dotagents-runtime`:

1. `mvp_text_roundtrip` via `deterministic_fake_provider`
2. `medium_agent_plan_execution` via `deterministic_plan_json_provider`

The next medium evals should cover:

1. layered `.agents` config resolution with structured output verification
2. tool-assisted file or config reasoning with deterministic expected output

These evals should be reusable across providers so performance comparisons stay honest.
