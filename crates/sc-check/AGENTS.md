# sc-check

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the simulation and SAT-sweeping self-checks of Bit IR that the synthesis passes use on their own work: the Bit IR side of the proof engine `craft-prove`, which holds the sweep itself (its `AGENTS.md` has the rules of the sweep). It holds:

- the cut (`cut.rs`): `Cut`, `comb_cut`, `Pair`, `Pairs`, `pair` (pairing by key) and `id_key` (key by port name and bit and by element ID, for in-place passes). `CutPoint`, `SeqPin` and `TriPin` live in `craft-bit` and are re-exported; `craft_bit::name_key` is the key across circuits;
- the local index (`index.rs`): `LocalIndex`, node 0 and the live nodes of one module numbered from 0, as runs of consecutive IDs; every table of a check is indexed by it;
- the simulator (`sim.rs`): `simulate`, `Values`, `SimGraph<'ir>` (the graph of a module between the points of a cut, run on any number of pattern sets; it borrows the circuit, so the circuit cannot change while the graph is in use; a check builds it for the replay of a difference only) and the topological order (`Topo`) that the copy into a cone follows. `ConeSim<'ir>`: the union cone of some literals of one module, its leaves (the nodes that are not And, Xor or constant, ascending) as the rows of the patterns, `index()` exposing its cone `LocalIndex`, every table sized by the cone (used by the stage `clock_gating`). The evaluation is the shared kernel `craft-sim`; the patterns are those of `craft-prove`, re-exported (`Patterns`, `patterns`, `keyed`);
- the copy (`convert.rs`): `Copied`, the cones of a check as one `craft_prove::Cone`: the first circuit is the first side and the second the second, each in its topological order, a paired input is one leaf numbered by its place in the pairs;
- the check (`sweep.rs`): `check_comb`, `check_comb_stop`, `check_comb_hinted` with `Hint` (candidate pairs the caller knows, asked first), `check_comb_outputs` with `PairIndex` (the same for some outputs only), `check_comb_shared` (the parallel sweep `craft_prove::prove_shared` over the whole pair of modules, with `SharedOpts`; no command uses it), `check_simulated`, `CheckOpts` (`craft_prove::ProveOpts`), `CheckReport` (with `merged`, the pairs proved and merged by SAT, local matching or a hint, `hashed`, the gates merged by hashing, `rounds`, `hints` (`HintCounts`: hints given, proved by table, proved by the solver, refuted, open), `asked`, `stopped` and `second_skipped`), `OutStatus`, `Stop`, `MEMBER_TRIES`. `Question` is one check: `restrict`, `Copied`, the goals, and `report`, which names the answer by cut point and replays every difference;
- the knob set `CheckKnobs` (`knobs.rs`, namespace `check`: `sim_words`, `escalation_conflicts`, `local_match`), registered by `sc-app` (the list that more than one command crate reads) and read by the stage `lower`, the stage `map` and `synth.check`;
- the codes (`codes.rs`), prefix `CHK`, in `CODES`.

- Depends on `craft-api`, `craft-bit`, `craft-kernel`, `craft-prove`, `craft-sat` and `craft-sim`. `sc-app` depends on it for the code registry only.
- Design page: `design/frontend-and-synthesis/equivalence.md` (self-check section).
- Test: `./dev cargo nextest run -p sc-check`.

## Invariants

- This is a self-check of our own work and never the sign-off verdict. Sign-off is the external checker.
- A cut input is free. A flop or latch without reset starts at x in gold, so its output is a free input and never 0.
- Every value that leaves the logic is a cut output: ports, every data, clock, enable and control pin of flops and latches, clock gate clock, gate enable and test enable, the inputs of cells (fixed cells included) and instances, tri-state enable and data. A set control against a reset control on the same pin differs exactly when a control can be active (`Goal::BothZero`): the solver is asked, and the answer is an assignment, `Equal` or `Undecided`.
- Points are paired by key, and a point without a partner is `CHK0101`. The key of one comparison kind is used on both sides.
- Budgets count conflicts, never time. A budget stop is `Undecided`, never `Differs`, and `exhausted` records it.
- More effort. Escalation (knob `check.escalation_conflicts`) and the member search (`MEMBER_TRIES`) are for the stage `map` and `synth.check` only; `Stop` and `check_comb_stop` are for a caller that refuses on an open output; the other callers use `check_comb`. `CheckOpts::local` (knob `check.local_match`) reduces the first circuit, matches by truth tables and runs the second pass. An output still open after both passes stays `Undecided`. `check_simulated` is the patterns-only check, no solver, `Differs` (replayed, `CHK0003` when it does not replay) or `Undecided`, never `Equal`.
- Hints (`check_comb_hinted`, used by the stage `map` with the literal table of the cover) are questions, never merges. No hints is exactly `check_comb`. A hint whose literals are not in the two modules or whose second literal is not a gate is passed. `tests/it/hints.rs` checks that a wrong hint is never merged and a difference is still found.
- Every `Differs` witness is replayed by simulation on both circuits before it is reported; one that does not replay is `CHK0003` (the check is wrong), never `CHK0001`.
- Determinism: the copy follows the topological order of each circuit, and the engine is deterministic. A caller that runs checks in parallel uses one solver and one `Job::child` per task.
- Scale: a check sizes its cone, and so every table of the engine, by the `LocalIndex` of the cones of its outputs on each side (`LocalIndex::cone_nodes`, `of_nodes`) plus the inputs they read, never by its modules or the design's node count (a check of no output keeps the whole module, to validate it; `check_comb_outputs` checks some outputs of a pair list, so a caller that splits a module into units pays by the cones of each). Memory bound: the number of threads times the largest unit's cones. The cut and structure errors (`CHK0103`, `CHK0105`, `CHK0106`) are found in the cones of a check of some outputs; dead logic outside them is not looked at. The lists of a module (nodes, ports) come from the per-module queries of `craft-bit`. A check of some outputs takes the hints sorted by the node of their second literal and a `PairIndex` made once per module, so its time follows its cones and hints, not the module; the input pairs it keeps are the ones its cones read, and a counterexample names only those. `Values` takes node IDs and maps them through the index. A gate that reads a node of another module is `CHK0106`; a cut literal in another module is `CHK0103`. `tests/scale.rs` sums the allocations of a whole check of a small module alone and next to a module of a million nodes and requires them to agree.
- Induction-based register correspondence is not here. Flops are cut, so a pass that changes registers cannot be checked by this crate.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- `id_key` pairs by element ID, so it fits only circuits whose IDs agree (in-place passes). Circuits from different passes need `craft_bit::name_key`.
- A cone has no loop and no foreign node: `cut_order` refuses them before the copy. Do not build a cone around it.
