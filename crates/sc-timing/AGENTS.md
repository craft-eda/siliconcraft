# sc-timing

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the core types of the timer (`types.rs`: IDs, `El`, `Rf`, `Scenario`), its knobs (`knobs.rs`, `TimingKnobs`), its codes (`codes.rs`) and the delay calculation (`delay/`: the packed library, table lookup, the fitted estimate). It has no graph or command yet.

- Depends on `sc-api`, `sc-core` and `sc-db`. It depends on no engine and no engine depends on it. `sc-app` registers its codes and knobs.
- Codes use the prefix `TIM`, in `CODES`. `TIM00xx` is the crate and the timer.
- `kernel.backend.sta` is registered in `sc-app`; no command reads it yet.
- Design pages: `timing-engine.md`, `delay-model.md`, `delay-calculation.md`, `timing-correlation.md`.
- Test: `nix develop -c cargo nextest run -p sc-timing`.

## Invariants

- Values are plain `f64` in ps, fF and kOhm, the units of `.sclib`. There is no unit newtype.
- Determinism: results are bit-identical at any thread count. Work is split by data, never by thread count. Parallel work uses only `sc-kernel` building blocks. Float sums run in a fixed order. No `HashMap` iteration reaches output.
- `for_chunks_mut` takes `timing.grain` as its cut, so its closure must be grain-invariant: each element depends on its own index only. A reduction uses `tree_reduce` with its fixed `GRAIN`, never `timing.grain`.
- One writer per vertex and per net cache.
- Every endpoint the timer does not check is reported, never silently left out of WNS and TNS.
- `Scenario(0)` is the only scenario.
- A table lookup extrapolates linearly and never clips. The estimate clamps the gain to the fit range and marks the result `clamped`; the caller counts them for `TIM0303`.
- An arc without a usable fit reads its tables in estimate mode (`PackedLib::estimate_fallback_note`, `TIM0302`). `DelayCalc::arc` and `check` return `None` for an edge without a table: never invent a value.
- The packed library is read-only after `PackedLib::build`; arcs keep `.sclib` order.

## Recurring mistakes

- Do not add a unit newtype or a second ID scheme for the same object.
- Do not widen a code. A new case gets a new code in the range of its change.
- Add a new term to `GLOSSARY.md` where it is introduced.
