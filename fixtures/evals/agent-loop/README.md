# Agent-Loop Evals

This directory holds the eval manifest for prompt-to-result performance checks.

Rules:

- keep prompts realistic, not toy prompts
- use deterministic verifiers
- require explicit `backend` values on `implemented` cases
- prefer exact or structured checks over fuzzy grading for core regressions
- update the parity ledger when a new eval unlocks a capability
