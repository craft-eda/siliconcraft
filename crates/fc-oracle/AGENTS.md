# fc-oracle

## Purpose

Layer 3, see `xtask/layers.toml`. Test-only: the right answer for small transition systems (`fc-ts`), to be used as a dev-dependency. Breadth-first search of all reachable states with all inputs (`search.rs`), the verdicts (`lib.rs`: `check`, `Report`, `Verdict`, `LiveVerdict`), a trace checker apart from `fc_ts::replay` (`Checker`), a seeded generator of systems (`systems.rs`) and verdict-preserving rewrites (`transform.rs`).

- Depends on `fc-ts` only (for the system and trace types). It uses no solver and no engine code, and evaluates with `model.rs`, not with `Ts::eval`: keep the two apart, they check each other.
- Limits: 16 registers, 10 inputs (`Limits`); over them the answer is an `OracleError`, never a guess.
- Semantics of assumptions, dead ends and vacuity: crate docs. They follow AIGER 1.9.
- Test: `./dev cargo nextest run -p fc-oracle`. The tests cover the oracle and the agreement of `fc_ts::replay` with it.

## Invariants

- The generator is deterministic for a seed and makes about half failing properties (`tests/it/share.rs` counts it); shaped families fail exactly when their fault is in.
- A transformation keeps the properties in their order; `two_copies` refuses systems with assumptions or fairness.
- The oracle returns the minimal depth for safety; a lasso is not promised to be the shortest.

## Recurring mistakes

- Do not use `fc_ts::replay` or `Ts::eval` inside the oracle.
- Do not raise the limits to make a test pass: make the system smaller.
