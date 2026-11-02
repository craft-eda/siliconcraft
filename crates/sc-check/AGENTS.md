# sc-check

## Purpose

Layer 3, see `xtask/layers.toml`; may use `sc-sat`, its same-layer exception. Owns the simulation and SAT-sweeping self-checks of Bit IR that the synthesis passes use on their own work. It holds:

- the patterns (`patterns.rs`): `Patterns`, `patterns(seed, inputs, words)` (SplitMix64, 64 patterns per word, one row per input);
- the cut (`cut.rs`): `Cut`, `comb_cut`, `Pair`, `Pairs`, `pair` (pairing by key) and `id_key` (key by port name and bit and by element ID, for in-place passes). `CutPoint`, `SeqPin` and `TriPin` live in `sc-bit` and are re-exported; `sc_bit::name_key` is the key across circuits;
- the local index (`index.rs`): `LocalIndex`, node 0 and the live nodes of one module numbered from 0, as runs of consecutive IDs; every table of a check is indexed by it;
- the simulator (`sim.rs`): `simulate`, `Values`, and the topological order the encoder and sweep share;
- the encoder (`cnf.rs`): `Encoder` and `Side`, lazy Tseitin encoding of the cones of both circuits in one solver, with nodes of the second circuit replaced by their proved (or paired) literal of the first;
- the sweep (`sweep.rs`): `check_comb`, `check_comb_stop`, `check_comb_hinted` with `Hint` (candidate pairs the caller knows, asked first), `CheckOpts`, `CheckReport` (with `merged`, the pairs proved and merged, `asked` and `stopped`), `OutStatus`, `Stop`, `MEMBER_TRIES`;
- local matching (`local.rs`): `local_match` and `Fanouts`, a node of the second circuit matched to a node of the first by its truth table over merged points; `table_equal`, the same proof against a given literal (for hints);
- the knob set `CheckKnobs` (`knobs.rs`, namespace `check`: `sim_words`, `escalation_conflicts`, `local_match`), registered by `sc-app` and read by `synth.lower`, `synth.map` and `synth.check`;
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
- More effort (escalation is for `synth.map` and `synth.check` only; `synth.logic_opt` passes `escalation: 0`, `members: MEMBER_TRIES`, `local: true` (the complete sweep) and calls `check_comb_stop` with `Stop { first_undecided: true }`: an undecided job is refused and keeps its logic, so the check ends at its first open output and the later outputs get no solver call (they are `Undecided`, or `Differs` when simulation shows a difference). A stop only turns work into `Undecided` (or `Differs`), never into `Equal`; with `local` a stopped check returns before the second check, so the stop cannot turn an open output into a proved one. It is deterministic because conflicts are. The other callers use `check_comb`, which never stops early). With `CheckOpts::local` (knob `check.local_match`) the first circuit is reduced first (`reduce_first`: in the classes that a node of the second circuit is in, except the constant class, a gate proved equal to an earlier member is replaced, `Encoder::replace_a`, and every later cone and table reads the replacement, `Encoder::canon`), then a node of the second circuit is merged with a node of the first whose truth table over the same merged points is equal, without SAT (`local.rs`); it is a proof, so its limits (`MAX_LEAVES`, `MAX_NODES`, `MAX_EDGES`) only bound the work. A node refuted against the representative of its class is asked against the next members, at most `CheckOpts::members` (`MEMBER_TRIES`); an exhausted pair ends the search. Escalation (`CheckOpts::escalation`, knob `check.escalation_conflicts`): rounds with the budget of a call doubled, each asking the undecided outputs, then the candidate pairs left open in the cones of the outputs still undecided, in topological order; no call starts whose budget is above the conflicts left, and both checks of a module share one allowance. With `local`, the outputs still open are asked once more by a second check without the reduction, the local matching and the member search (`check_comb` around `check_once`); an output keeps whichever exact answer it got. An output still open after both stays `Undecided`.
- Hints (`check_comb_hinted`, used by `synth.map` with the literal table of the cover) are questions, never merges. A gate of the second circuit with hints is asked against each hinted literal, in list order, before local matching and its class: a simulation difference refutes it, equal truth tables over the inputs of its cell prove it (`table_equal`: the points are the merged inputs and the merged gates with a hint; a merged gate without a hint is inside the cell and is followed through, since its partner can depend on the other points), else one SAT call within the budget of a call; only a proof merges. Different tables or a refuted or open hint leave the gate to the class search. No hints is exactly `check_comb`; the second check of `local` gets none. A hint whose literals are not in the two modules or whose second literal is not a gate is passed. `tests/it/hints.rs` checks that a wrong hint is never merged and a difference is still found.
- Every `Differs` witness is replayed by simulation on both circuits before it is reported; one that does not replay is `CHK0003` (the check is wrong), never `CHK0001`.
- Determinism: patterns come from the seed, classes and queries go in topological order, ordered maps only, and the solver is single-threaded. A caller that runs checks in parallel uses one solver and one `Job::child` per task.
- Scale: a check sizes every table (values, marks, classes, solver variables, replacements, fanouts) by the `LocalIndex` of its two modules, never by the design's node count, and lists the rows of a module with the per-module queries of `sc-bit`. `Values` and `Encoder` take node IDs and map them through the index. A gate that reads a node of another module is `CHK0106`; a cut literal in another module is `CHK0103`. `tests/scale.rs` sums the allocations of a whole check of a small module alone and next to a module of a million nodes and requires them to agree.
- Induction-based register correspondence is not here. Flops are cut, so a pass that changes registers cannot be checked by this crate.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- `id_key` pairs by element ID, so it fits only circuits whose IDs agree (in-place passes). Circuits from different passes need `sc_bit::name_key`.
- Encode only after `simulate` or `topo` has accepted the module: the encoder does not look for loops.
