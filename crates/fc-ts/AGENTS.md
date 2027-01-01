# fc-ts

## Purpose

Layer 2, see `xtask/layers.toml`. The transition system that the engines of FormalCraft share: one read-only `Ts` per design (`ts.rs`: flat `u32`-indexed arrays of and-inverter nodes, inputs, registers with next literal and initial value, assumptions, safety bad literals, justice sets and fairness literals; names beside them), the literal (`lit.rs`), the builder from a parsed `sc_aiger::Aig` and back (`aig.rs`), one-cycle evaluation (`eval.rs`), the cone of influence (`cone.rs`), traces and their replay (`trace.rs`) and the codes (`codes.rs`, prefix `FCT`).

- Depends on `sc-aiger` and `sc-api` only. Not on `sc-logic` (layer 3, heavy): `Lit` has the encoding of `sc_logic::LocalLit`, and a `Network` view belongs to the crate that needs both. Not on `sc-equiv-*` (isolated group).
- The semantics (allowed cycles, dead ends, lassos) are in the crate docs. Change them there and in `fc-oracle` together.
- Test: `./dev cargo nextest run -p fc-ts`. The engines are tested against `fc-oracle`; `fc-ts` cannot depend on it (layer), so the agreement of `replay` with the oracle is tested in `fc-oracle`.

## Invariants

- Node ids: 0 the constant, then inputs, registers, ANDs; an AND reads lower ids, larger literal first. Arrays by node have `num_nodes()` entries.
- A `Ts` is valid by construction (`TsBuilder::build`, `Ts::from_aig`); nothing else makes one. Malformed input is a diagnostic, never a panic, and no allocation follows a count of the input (`tests/alloc.rs`).
- An initial literal reads constants, ANDs and registers without an initial literal only.
- `replay` decides by evaluation alone. Each rule of it has a test in `tests/it/replay.rs`.
- The cone costs in proportion to its size: no array is as long as the design.

## Recurring mistakes

- Do not let a property read `Trace.init` as free values only: it is the whole initial state, and replay refuses a fixed register that differs.
- A new rule of the replay or the cone needs a test that fails without it (see the mutations in the commit message).
