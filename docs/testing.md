# Testing Strategy

## Verification Gate

The canonical repo gate is `./scripts/verify`.

- `./scripts/verify --fast`: local iteration path
- `./scripts/verify`: full gate with coverage enforcement

The full gate runs:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets -- -D warnings`
3. `cargo nextest run --workspace`
4. `bun run typecheck` in `apps/opentui-desktop`
5. `cargo llvm-cov` with 100% line and region thresholds

## Coverage Policy

- Library crates target 100% line coverage.
- Library crates target 100% region coverage.
- Public server routes must have contract tests.
- Coverage exclusions are limited to `crates/*/src/main.rs` bootstrap files.
- Any new exclusion needs to be documented in the same slice that introduces it.

## TDD Rules

- Start from a failing test, fixture, or parity ledger gap whenever practical.
- Red, green, refactor within one slice. Do not leave partial green states behind.
- Tests should describe behavior, not implementation details.

## Test Layers

- Unit tests: pure state transitions, config parsing, and domain logic
- Fixture tests: deterministic global/workspace `.agents` layering expectations under `fixtures/parity/agents-layering/`
- Runtime eval tests: manifest-backed prompt-to-result execution checks in `dotagents-runtime`, including backend dispatch, retry/fallback paths, deterministic tool-adapter orchestration, deterministic process-backed MCP-bound adapter paths, fixture-process-backed JSON-RPC stdio-session MCP adapter paths, external-command stdio-session overrides with latency-budget reporting/enforcement, and unsupported-backend failures
- Contract tests: HTTP, SSE, serialization, and provider adapter boundaries
- Integration tests: multi-crate behavior and persistence boundaries
- E2E tests: server plus UI or agent-loop flows with real verifiers
- Performance evals: medium-sized prompts with deterministic checks and latency budgets

## Performance Eval Rules

- Performance is measured on verified outputs, not raw token speed.
- Agent-loop work must update the eval manifest in `fixtures/evals/agent-loop/`.
- Implemented eval cases must declare an explicit `backend` in the manifest.
- Implemented eval cases that require tool orchestration must declare explicit `tool_adapters` in the manifest.
- Model backends should be swappable so the same eval set can run on Codex auth or OpenRouter.
- The server `POST /sessions/:id/messages` path should be exercised with deterministic runtime retry/fallback and tool-adapter behavior in contract tests when orchestration changes, including external stdio-session command override wiring and latency-budget failure handling when that path changes.

## Tooling Setup

Install the Rust verification tools with:

```bash
./scripts/install-dev-tools
```

Install OpenTUI dependencies with:

```bash
cd apps/opentui-desktop
bun install
```
