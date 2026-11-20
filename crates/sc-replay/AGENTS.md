# sc-replay

## Purpose

Layer 3 (see `xtask/layers.toml`), beside `sc-power`, which it may use. The replay of a simulation trace on a netlist: the activity of every net that a trace of the ports and registers determines, exact for zero delay.

- `mapping.rs`: the pairing of the flops and ports of a netlist with the bits of a trace (`map_names`), the one copy that `power.replay` and `bench timing-correlate --rtl-trace` call. The register name rule is `sc_core::reg_name`; every class is counted with its first names.
- `trace.rs`: the bits of a trace under a scope (`read_trace`).
- `netlist.rs`: the flat top module (nets, instances of library cells, pins, ports, flops and other sequential cells). A hierarchical top is `RPL0004`.
- `plan.rs`: the graph. A net is simulated when its value is known in every cycle (a port or a matched flop of the trace, a combinational cell whose inputs are all simulated, a constant); every other net is in one class (`NetClass`). The clock network is never simulated.
- `run.rs`: `replay` samples the trace at the rising edge of the clock (`sc_wave`), evaluates the graph per block of `64 x W` cycles (`sc_sim`) and counts toggles and the cycles at 1 of every node.
- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel`, `sc-power`, `sc-sim` and `sc-wave`. Never on `sc-app`; the command is registered there.
- Codes use the prefix `RPL`, in `codes.rs`; `sc-app` registers them.
- Test: `nix develop -c cargo nextest run -p sc-replay`.

## Invariants

- Counts are integers and equal at any thread count and for any `W` (`sc_sim`'s invariant); blocks come from the sampler in the order of the cycles.
- Memory: one block in flight (`nodes x W x 8` bytes of values, 24 bytes per node of counts) and the sampler's bound. `W` is lowered when the values exceed the memory knob.
- No silent skipping: every flop, sequential cell, trace bit, port bit and net ends in a class with a count and its first names. A new way to end is a new class.
- Serial parts, stated in `plan.rs` and `run.rs`: the passes over the design tables, the dependency order, `Builder::build`, the copy of the inputs of a block. They are integer work in proportion to the design, once per replay or a fraction of the evaluation per block.

## Recurring mistakes

- The first cycle of a run is no toggle. The sample of a cycle is the value just before its edge.
- A clock net is never simulated: the replay samples once per cycle.
