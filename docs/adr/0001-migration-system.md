# ADR 0001: Migration System

## Status

Accepted

## Context

This repo is a Rust-first reimplementation of `aj47/dotagents-mono`. The migration target for V1 is not generic protocol support; it is server and TUI feature parity with the upstream desktop app. The repo needs a working system for:

- objective parity tracking
- atomic, revertable commits
- full verification with coverage
- repeatable agent-loop performance measurements
- documentation that future agents can follow without drifting

## Decision

We will migrate in vertical slices using this system:

1. Parity is tracked against a pinned upstream commit in `docs/parity/desktop-v1.md`.
2. Every slice must update the parity ledger, tests, and any affected documentation.
3. Library crates target 100% line and region coverage. Bootstrap binaries may remain thin and are excluded from coverage by filename.
4. The repo gate is `./scripts/verify`. CI runs the same gate.
5. OpenTUI is the first UI surface. Other surfaces are expected later, so server contracts and core crates must stay UI-agnostic.
6. Performance work is judged by agent-loop time to a verified result, using eval fixtures under `fixtures/evals/agent-loop/`.

## Architectural Direction

Near-term crate boundaries should trend toward:

- pure domain and protocol parsing in reusable libraries
- thin transport adapters for HTTP, SSE, CLI, and future UI surfaces
- isolated provider integrations for LLM, MCP, and voice
- dedicated test support for fixtures, clocks, IDs, and contract helpers

The exact crate split can evolve, but executable entrypoints must stay thin and orchestration logic must move into testable libraries.

## Consequences

Positive:

- each slice has an objective definition of done
- regressions are easier to revert
- parity progress is visible
- future agents inherit clear operating rules

Costs:

- more up-front test and doc work per slice
- stricter discipline on abstractions and commit scope
