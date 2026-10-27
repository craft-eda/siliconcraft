# sc-timing

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the core types of the timer (`types.rs`: IDs, `El`, `Rf`, `Scenario`), its knobs (`knobs.rs`, `TimingKnobs`) and its codes (`codes.rs`). It has no graph, delay calculation or command yet.

- Depends on `sc-api`. It depends on no engine and no engine depends on it. `sc-app` registers its codes and knobs.
- Codes use the prefix `TIM`, in `CODES`. `TIM00xx` is the crate and the timer.
- `kernel.backend.sta` is registered in `sc-app`; no command reads it yet.
- Design pages: `timing-engine.md`, `delay-model.md`, `timing-correlation.md`.
- Test: `nix develop -c cargo nextest run -p sc-timing`.

## Invariants

- Values are plain `f64` in ps, fF and kOhm, the units of `.sclib`. There is no unit newtype.
- Determinism: results are bit-identical at any thread count. Work is split by data, never by thread count. Parallel work uses only `sc-kernel` building blocks. Float sums run in a fixed order. No `HashMap` iteration reaches output.
- `for_chunks_mut` takes `timing.grain` as its cut, so its closure must be grain-invariant: each element depends on its own index only. A reduction uses `tree_reduce` with its fixed `GRAIN`, never `timing.grain`.
- One writer per vertex and per net cache.
- Every endpoint the timer does not check is reported, never silently left out of WNS and TNS.
- `Scenario(0)` is the only scenario.

## Recurring mistakes

- Do not add a unit newtype or a second ID scheme for the same object.
- Do not widen a code. A new case gets a new code in the range of its change.
- Add a new term to `GLOSSARY.md` where it is introduced.
