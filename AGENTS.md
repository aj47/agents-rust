# AGENTS.md

Operational rules for agents working in `agents-rust`.

## Mission

- V1 target is server and TUI parity with the `dotagents-mono` desktop app.
- OpenTUI is the first UI surface for the MVP, not the final or only UI surface.
- The upstream behavior baseline is pinned in `docs/parity/desktop-v1.md`.

## Required Reading

Before changing code, read:

1. `README.md`
2. `docs/adr/0001-migration-system.md`
3. `docs/parity/desktop-v1.md`
4. `docs/testing.md`
5. `docs/performance-evals.md`

## Non-Negotiables

- Work in atomic vertical slices. One slice should be easy to revert with one commit.
- Start with a failing test, fixture, or parity gap whenever practical.
- Update the parity ledger row or rows touched by the change.
- Run `./scripts/verify --fast` during iteration and `./scripts/verify` before handoff or commit.
- Keep executable bootstrap code thin. Push logic into libraries where it can be tested.
- Do not add abstractions that are not tied to a tracked parity slice or performance goal.
- If architecture changes, add or update an ADR under `docs/adr/`.

## Coverage Rules

- Library crates target 100% line and region coverage.
- Public HTTP routes require contract tests.
- `crates/*/src/main.rs` bootstrap glue is the only standing coverage exclusion.
- Any new exclusion must be documented in `docs/testing.md` in the same slice.

## Performance Rules

- The highest-priority performance metric is agent-loop time to a verified result.
- Agent-loop changes must update the eval manifest under `fixtures/evals/agent-loop/`.
- If a change affects latency, record the before and after numbers in the active parity or ADR doc.

## Documentation Rules

- Keep docs factual and operational. Avoid aspirational text without a tracked owner.
- If a future agent could drift because of your change, update this file or the relevant doc immediately.

## Current Commands

- Fast verify: `./scripts/verify --fast`
- Full verify: `./scripts/verify`
- Run server: `cargo run -p dotagents-server`
- Run TUI: `cd apps/opentui-desktop && bun run dev`
