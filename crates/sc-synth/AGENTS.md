# sc-synth

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the synthesis passes. It holds:

- the pass runner (`runner.rs`): one runner for every pass. It verifies the input, runs the pass, verifies the result, self-checks the result against the input, records metrics and charges the job;
- the Word IR side of the runner (`word.rs`): `WordSubject` and `WordRefinement`, which compare on care bits with `sc_word::refines`;
- the lowering (`lower/`): `lower(word, libs, lib, opts)` makes a Bit IR from a Word IR and gives the `ValueMap` of every Word IR value to its literals. `logic.rs` (gates, balanced trees, constant folding at construction), `bits.rs`, `select.rs`, `state.rs` (named elements, data set last), `hier.rs` (instances and fixed cells), `tristate.rs` (tri-state port nodes), `arith.rs` (the Brent-Kung adder: `add` of two operands, `sub`, `neg`), `cmp.rs` (`icmp`), `shift.rs` (the barrel shifter), `mod.rs` (module order, op order, placeholders) and `check.rs` (`self_check`: the Bit IR against `sc_word::ParallelEvaluator`, on care bits, by the value map, 64 patterns per word);
- the logic optimisation (`logic_opt/`): `jobs` (the jobs of a module, consumers first), `abc` (`AbcExchange` and recipe A for the `abc` worker), `estimate` (`census` of an AIG with XOR shapes counted once, `Prices`) and `mod.rs` (`logic_opt`: export and run jobs in parallel, check each answer with `check_comb`, splice in job order on a copy). `src/bin/sc_fake_abc.rs` is the fake worker (modes in its header; the mode file is next to the executable);
- the knob sets (`knobs.rs`): `SynthKnobs`, `DatapathKnobs` and `MapKnobs` (registered by `sc-app`; the mapping pass reads `MapKnobs` later), `LogicOptKnobs` (registered by `sc-app`, read by `synth.logic_opt`), and `HierKnobs` (registered by the command that first reads it);
- the usable library (`matchlib/`): `MatchLib` (usable combinational cells by NPN class with `matches`, the inverter, flops, latches, clock gates, three-state and tie cells, `estimate`), `npn.rs` (canonical form and transforms of truth tables up to 6 inputs) and `dont_use.rs` (`DontUse` from the knob `synth.dont_use`, `usable`, `unusable_reason`) and `tie.rs` (`tie_cell`, `best_tie`, `tie_output`: the one tie rule, shared with `synth.insert_ties`);
- the mapping (`map/`): `cuts.rs` enumerates the priority cuts of a module (`enumerate`, `enumerate_priced`) with the truth table of each cut, and matches a cut to library cells (`cut_matches`, `CutMatcher`); `cover.rs` (`cover`, `cover_passes`, `Cover`, `Gate`) chooses the cells for minimum area: an area-flow pass and two exact passes, per-phase choice with priced inverters, constants as tie cells, wires as `Cover::wires`;
- the codes (`codes.rs`), prefix `SYN`, in `CODES`. `SYN00xx` belong to the runner; `SYN01xx` lowering, `SYN02xx` logic optimisation, `SYN03xx` library and dont_use, `SYN04xx` mapping, `SYN05xx` netlist, import and check.

- Depends on `sc-api`, `sc-bit`, `sc-check`, `sc-core`, `sc-db`, `sc-io` (the wildcard matcher `sc_io::glob`), `sc-kernel`, `sc-sat`, `sc-word` and `sc-worker`.
- Test: `nix develop -c cargo nextest run -p sc-synth`.

## Invariants

- Every pass that edits one IR in place runs through `runner::run_pass`, and never verifies or self-checks on its own. `lower` makes a Bit IR from a Word IR, which `run_pass` (one subject) cannot express: `synth.lower` verifies the Word IR and the Bit IR and runs `lower::check::self_check` itself, in the order of the runner. `logic_opt` changes the Bit IR job by job, and checks each answer against its own job instead (see Logic optimisation below), so it does not use the runner.
- The self-check is a check of our own work and never the verdict. Sign-off is the external checker.
- One pairing key per comparison kind. The Word IR comparison pairs modules by name, inputs and outputs by port name, and registers, latches and clock gates by (kind, name, result or operand index), and instance values by (kind, ordinal among the instances, result or operand index). A pass that adds or removes a state op or an instance has no pairing key for it and is refused with `SYN0003`.
- A value is compared on the care bits of the value before the pass only (`sc_word::refines`). A pass may fix a don't-care bit; it may not drop a care bit.
- A failed pass leaves its subject as it was before the call.
- Patterns come from `Env::rng`, so they are fixed by the run seed and the step path. The first two patterns are all zeros and all ones.
- No `HashMap` order in any output; no clock in a limit or a metric. Work units are the cost measure.
- A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name (`usable`). Every place that chooses a cell calls `usable`; never test `Master::dont_use` alone.
- The NPN canonical form is the smallest `u64` table of the class, and `npn::apply` is the definition that every fast step is tested against. A `Match` gives the leaf, the negation of each cell input and the output negation as `Match` documents them; a change to `npn::between` is checked by the tests that evaluate a match row by row.
- A new comparison kind plugs in through the `Refinement` trait. The Bit IR comparator is added there, not in the runner.
- The cover: at most one phase of a node is an inverter (an inverter never reads an inverter); a wire is never a gate; a node is covered only when a demand reaches it; `MatchLib` keeps the cells it leaves out (`excluded`, `excluded_ties`) only so that `SYN0405` can name them, and the cover never chooses one.
- Cuts: leaves ascending by node ID, row `r` of a table has leaf `i` at bit `i`, the table is of the node and not of a complemented edge. The cut of the fanins is always kept; the trivial cut is last. Ties break by area flow, leaf count, leaf IDs, so the order is total.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- An explicit choice wins over the Liberty flag: a cell that the RTL instantiates stays, whatever `dont_use` says, and `MatchLib` never replaces it or chooses it for another function. `SYN0302` is the note for it; no pass raises it yet.
- A library is never refused for lacking a function class: `AreaEstimate` fields are `Option`, and `MatchLib::require` raises `SYN0301` for a function a caller needs.
- Do not read the runner knobs again inside a pass. The runner reads them once.
- Lowering rules (`lower/`): a rule returns the literals of its op and never writes the value table; the driver (`mod.rs`) records them and replaces placeholders. Gates go through `Lowerer::and`, `or`, `xor`, `mux` and `tree`, which fold constants and equal operands; call `bit.and` directly only to make a placeholder. The data input of a register or latch is set last (`set_data`), so it can read its own output. Every node an op makes takes the region tag of the op. A failed op gets zeros as results, so the other ops go on and all errors of a module are reported together.
- `SYN0101` names the op families that `lower` does not handle: when a rule is added, change the explanation of the code in the same commit.
- The self-check of the lowering pairs by the `ValueMap`, not by a key. It compares care bits only: every value, and every output of the cut (ports, tri-state pins, clock gate pins, instance and cell pins, the next state of flops and latches). A free select of a `onehot_mux` is drawn one-hot on three patterns of four. A new kind of cut output needs a `Probe` in `check.rs` and a test that corrupts it.
- Logic optimisation (`logic_opt/`): the answer of the worker is hostile input and is used only after the AIGER reader, the shape check and `check_comb` against the exported job (paired by `id_key` on scratch modules whose ports are named by position; the answer's symbols are dropped). A refused job (`SYN0203`, `SYN0204`, `SYN0205`) keeps its logic and the run goes on; a worker that cannot run is `SYN0201` and changes nothing. The splices are made on a clone, in job order, and a job comes before every job it reads from: splicing a producer first would kill the node that its consumer's job names as an input. Jobs run through `sc_kernel::try_map`, one child `Job` and one job directory (`m<module>-j<index>`) each; results are used in job order. The exporter writes an XOR as three ANDs and the splice builds ANDs only, so a changed job has no `xor` node: the estimate finds an XOR again by its shape (`census`). ABC exits with 0 when a command fails; the missing `out.aig` is the sign (`WRK0104`, wrapped as `SYN0201`).
