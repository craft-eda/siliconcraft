# sc-check

## Purpose

Layer 3, see `xtask/layers.toml`; may use `sc-sat`, its same-layer exception. Owns the simulation and SAT-sweeping self-checks of Bit IR that the synthesis passes use on their own work. It holds:

- the patterns (`patterns.rs`): `Patterns`, `patterns(seed, inputs, words)` (SplitMix64, 64 patterns per word, one row per input);
- the cut (`cut.rs`): `Cut`, `comb_cut`, `Pair`, `Pairs`, `pair` (pairing by key) and `id_key` (key by port name and bit and by element ID, for in-place passes). `CutPoint`, `SeqPin` and `TriPin` live in `sc-bit` and are re-exported; `sc_bit::name_key` is the key across circuits;
- the simulator (`sim.rs`): `simulate`, `Values`, and the topological order the encoder and sweep share;
- the encoder (`cnf.rs`): `Encoder` and `Side`, lazy Tseitin encoding of the cones of both circuits in one solver, with nodes of the second circuit replaced by their proved (or paired) literal of the first;
- the sweep (`sweep.rs`): `check_comb`, `CheckOpts`, `CheckReport` (with `merged`, the pairs proved and merged), `OutStatus`, `MEMBER_TRIES`;
- local matching (`local.rs`): `local_match` and `Fanouts`, a node of the second circuit matched to a node of the first by its truth table over merged points;
- the knob set `CheckKnobs` (`knobs.rs`, namespace `check`: `sim_words`, `escalation_conflicts`), registered by `sc-app` and read by `synth.lower`, `synth.map` and `synth.check`;
- the codes (`codes.rs`), prefix `CHK`, in `CODES`.

- Depends on `sc-api`, `sc-bit`, `sc-kernel` and `sc-sat`. `sc-app` depends on it for the code registry only.
- Design page: `design/frontend-and-synthesis/equivalence.md` (self-check section).
- Test: `nix develop -c cargo nextest run -p sc-check`.

## Invariants

- This is a self-check of our own work and never the sign-off verdict. Sign-off is the external checker.
- A cut input is free. A flop or latch without reset starts at x in gold, so its output is a free input and never 0.
- Every value that leaves the logic is a cut output: ports, every data, clock, enable and control pin of flops and latches, clock gate clock, gate enable and test enable, the inputs of cells (fixed cells included) and instances, tri-state enable and data. A set control against a reset control on the same pin differs exactly when a control can be active: the solver is asked, and the answer is an assignment, `Equal` or `Undecided`.
- Points are paired by key, and a point without a partner is `CHK0101`. The key of one comparison kind is used on both sides.
- Budgets count conflicts, never time. A budget stop is `Undecided`, never `Differs`, and `exhausted` records it.
- More effort, for `synth.map` and `synth.check` only (`synth.logic_opt` passes `escalation: 0`, `members: 1`, `local: false`: an undecided job is refused and keeps its logic). Local matching (`local.rs`, `CheckOpts::local`, knob `check.local_match`) merges a node of the second circuit with a node of the first whose truth table over the same merged points is equal, without SAT; it is a proof, so its limits (`MAX_LEAVES`, `MAX_NODES`, `MAX_EDGES`) only bound the work. A node refuted against the representative of its class is asked against the next members, at most `CheckOpts::members` (`MEMBER_TRIES`). Escalation (`CheckOpts::escalation`, knob `check.escalation_conflicts`): rounds with the budget of a call doubled, each asking first the candidate pairs left open in the cones of the undecided outputs, in topological order, then those outputs; no call starts whose budget is above the conflicts left. An output still open after the rounds stays `Undecided`.
- Every `Differs` witness is replayed by simulation on both circuits before it is reported; one that does not replay is `CHK0003` (the check is wrong), never `CHK0001`.
- Determinism: patterns come from the seed, classes and queries go in topological order, ordered maps only, and the solver is single-threaded. A caller that runs checks in parallel uses one solver and one `Job::child` per task.
- Induction-based register correspondence is not here. Flops are cut, so a pass that changes registers cannot be checked by this crate.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- `id_key` pairs by element ID, so it fits only circuits whose IDs agree (in-place passes). Circuits from different passes need `sc_bit::name_key`.
- Encode only after `simulate` or `topo` has accepted the module: the encoder does not look for loops.
