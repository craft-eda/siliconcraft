# sc-synth

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the synthesis passes. It holds:

- the pass runner (`runner.rs`): one runner for every pass. It verifies the input, runs the pass, verifies the result, self-checks the result against the input, records metrics and charges the job;
- the Word IR side of the runner (`word.rs`): `WordSubject` and `WordRefinement`, which compare on care bits with `sc_word::refines`;
- the knob sets (`knobs.rs`): `SynthKnobs` (registered by `sc-app`), and `DatapathKnobs`, `HierKnobs`, `MapKnobs` and `LogicOptKnobs` (registered by the command that first reads them);
- the usable library (`matchlib/`): `MatchLib` (usable combinational cells by NPN class with `matches`, the inverter, flops, latches, clock gates, three-state and tie cells, `estimate`), `npn.rs` (canonical form and transforms of truth tables up to 6 inputs) and `dont_use.rs` (`DontUse` from the knob `synth.dont_use`, `usable`, `unusable_reason`) and `tie.rs` (`tie_cell`, `best_tie`, `tie_output`: the one tie rule, shared with `synth.insert_ties`);
- the codes (`codes.rs`), prefix `SYN`, in `CODES`. `SYN00xx` belong to the runner; `SYN01xx` lowering, `SYN02xx` logic optimisation, `SYN03xx` library and dont_use, `SYN04xx` mapping, `SYN05xx` netlist, import and check.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-io` (the wildcard matcher `sc_io::glob`), `sc-kernel` and `sc-word`.
- Test: `nix develop -c cargo nextest run -p sc-synth`.

## Invariants

- Every pass runs through `runner::run_pass`. A pass never verifies or self-checks on its own.
- The self-check is a check of our own work and never the verdict. Sign-off is the external checker.
- One pairing key per comparison kind. The Word IR comparison pairs modules by name, inputs and outputs by port name, and registers, latches and clock gates by (kind, name, result or operand index), and instance values by (kind, ordinal among the instances, result or operand index). A pass that adds or removes a state op or an instance has no pairing key for it and is refused with `SYN0003`.
- A value is compared on the care bits of the value before the pass only (`sc_word::refines`). A pass may fix a don't-care bit; it may not drop a care bit.
- A failed pass leaves its subject as it was before the call.
- Patterns come from `Env::rng`, so they are fixed by the run seed and the step path. The first two patterns are all zeros and all ones.
- No `HashMap` order in any output; no clock in a limit or a metric. Work units are the cost measure.
- A cell is usable when its Liberty `dont_use` flag is off and no pattern of `synth.dont_use` matches its name (`usable`). Every place that chooses a cell calls `usable`; never test `Master::dont_use` alone.
- The NPN canonical form is the smallest `u64` table of the class, and `npn::apply` is the definition that every fast step is tested against. A `Match` gives the leaf, the negation of each cell input and the output negation as `Match` documents them; a change to `npn::between` is checked by the tests that evaluate a match row by row.
- A new comparison kind plugs in through the `Refinement` trait. The Bit IR comparator is added there, not in the runner.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- An explicit choice wins over the Liberty flag: a cell that the RTL instantiates stays, whatever `dont_use` says, and `MatchLib` never replaces it or chooses it for another function. `SYN0302` is the note for it; no pass raises it yet.
- A library is never refused for lacking a function class: `AreaEstimate` fields are `Option`, and `MatchLib::require` raises `SYN0301` for a function a caller needs.
- Do not read the runner knobs again inside a pass. The runner reads them once.
