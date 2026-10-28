# sc-synth

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the synthesis passes. It holds:

- the pass runner (`runner.rs`): one runner for every pass. It verifies the input, runs the pass, verifies the result, self-checks the result against the input, records metrics and charges the job;
- the Word IR side of the runner (`word.rs`): `WordSubject` and `WordRefinement`, which compare on care bits with `sc_word::refines`;
- the knob sets (`knobs.rs`): `SynthKnobs` (registered by `sc-app`), and `DatapathKnobs`, `HierKnobs`, `MapKnobs` and `LogicOptKnobs` (registered by the command that first reads them);
- the codes (`codes.rs`), prefix `SYN`, in `CODES`. `SYN00xx` belong to the runner; `SYN01xx` lowering, `SYN02xx` logic optimisation, `SYN03xx` library and dont_use, `SYN04xx` mapping, `SYN05xx` netlist, import and check.

- Depends on `sc-api`, `sc-db`, `sc-kernel` and `sc-word`.
- Test: `nix develop -c cargo nextest run -p sc-synth`.

## Invariants

- Every pass runs through `runner::run_pass`. A pass never verifies or self-checks on its own.
- The self-check is a check of our own work and never the verdict. Sign-off is the external checker.
- One pairing key per comparison kind. The Word IR comparison pairs modules by name, inputs and outputs by port name, and registers, latches and clock gates by (kind, name, result or operand index), and instance values by (kind, ordinal among the instances, result or operand index). A pass that adds or removes a state op or an instance has no pairing key for it and is refused with `SYN0003`.
- A value is compared on the care bits of the value before the pass only (`sc_word::refines`). A pass may fix a don't-care bit; it may not drop a care bit.
- A failed pass leaves its subject as it was before the call.
- Patterns come from `Env::rng`, so they are fixed by the run seed and the step path. The first two patterns are all zeros and all ones.
- No `HashMap` order in any output; no clock in a limit or a metric. Work units are the cost measure.
- A new comparison kind plugs in through the `Refinement` trait. The Bit IR comparator is added there, not in the runner.

## Recurring mistakes

- Do not widen a code. A new case gets a new code.
- Do not read the runner knobs again inside a pass. The runner reads them once.
