# dotagents-rs

Rust-first implementation scaffold for `dotagents-mono`.

The current workspace is the first migration surface toward `dotagents-mono` desktop parity:

- `crates/dotagents-core`: shared session, message, voice-state models plus an in-memory store.
- `crates/dotagents-config`: `.agents` frontmatter parsing plus global/workspace layered config loading and merge semantics.
- `crates/dotagents-runtime`: testable prompt-to-result runtime surface with eval-manifest execution, deterministic backend dispatch, retry/fallback orchestration, deterministic tool-adapter registry wiring, deterministic fake MCP-bound tool adapters, deterministic process-backed MCP command execution, and fixture-process-backed JSON-RPC stdio-session MCP adapter orchestration with external command overrides plus latency-budget reporting/enforcement.
- `crates/dotagents-server`: Axum HTTP server with mobile-compatible REST/SSE compatibility routes.
- `apps/opentui-desktop`: OpenTUI React desktop frontend for the voice-first workflow.

V1 target:

- server and TUI parity with the `dotagents-mono` desktop experience
- OpenTUI as the first UI surface, not the only UI surface
- objective migration gates: parity ledger, full verification, and agent-loop performance evals

## Compatibility assumptions

The original `dotagents-mono` checkout is not present in this workspace, so the server exposes a conservative compatibility shim under both `/v1/*` and `/api/*`:

- health and capabilities discovery
- session create/list/read
- message append with assistant turn response
- voice start/stop state transitions
- session event snapshot over SSE

See [`docs/mobile-api.md`](docs/mobile-api.md) for the exact contract to validate against the existing mobile app.

## Run

Install the repo tooling first:

```bash
./scripts/install-dev-tools
```

Run the server:

```bash
cargo run -p dotagents-server
```

Then, in another terminal, run the OpenTUI desktop app:

```bash
cd apps/opentui-desktop
bun install
bun run dev
```

The frontend defaults to `http://127.0.0.1:3777`; override with `DOTAGENTS_SERVER_URL`.

## Verify

Use the repo gate, not ad hoc commands:

```bash
./scripts/verify --fast
./scripts/verify
```

`--fast` is the local iteration path. The full command adds coverage enforcement and is what CI runs.

The working agreement for future contributors and agents lives in [AGENTS.md](AGENTS.md). The migration ledger and testing strategy live under [docs/](docs).

## MVP behavior

- Server keeps sessions in memory only.
- Assistant responses execute through the deterministic runtime path (with retry/fallback, deterministic tool-adapter support for inspect prompts, and fixture-process-backed JSON-RPC stdio-session MCP-bound adapter support for `.agents` layering prompts, including optional external command override via `DOTAGENTS_LAYERING_MCP_STDIO_SESSION_COMMAND` and optional latency budget via `DOTAGENTS_LAYERING_MCP_STDIO_SESSION_LATENCY_BUDGET_MS`) so mobile/desktop flows can be tested before model integration.
- Voice endpoints model capture state (`listening`, `idle`) but do not yet stream audio or run STT/TTS.
- OpenTUI supports create session, transcript display, text prompt submit, and spacebar push-to-talk state toggling.
