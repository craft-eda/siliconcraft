# sc-replay

## Purpose

Layer 3 (see `xtask/layers.toml`), beside `sc-power`, which it may use. The replay of a simulation trace on a netlist: the activity of every net that a trace of the ports and registers determines, exact for zero delay.

- `mapping.rs`: the pairing of the flops and ports of a netlist with the bits of a trace (`map_names`), the one copy that `power.replay` and `bench timing-correlate --rtl-trace` call. The register name rule is `sc_core::reg_name`; every class is counted with its first names.
- `trace.rs`: the bits of a trace under a scope (`read_trace`).
- `netlist.rs`: the flat top module (nets, instances of library cells, pins, ports, flops and other sequential cells). A hierarchical top is `RPL0004`.
- `counted.rs`: the counters of the counted instances (`Counters`): after each block the program of every counted instance (`sc_power::counted::Program`, the parts of its library cell merged) runs over the rows of the block in a scratch of one task and adds to the counters; `Replay::cell_counts`, `cell_rows`, `counted_report` read them.
- `plan.rs`: the graph. A net is simulated when its value is known in every cycle (a port or a matched flop of the trace, a combinational cell whose inputs are all simulated, a constant); every other net is in one class (`NetClass`). The clock network is never simulated, but the nets that carry a pulse (the clock port, what buffers carry, the output of a latch-based clock gate for rising-edge registers whose enable pins are simulated: `tick(clock) & prev(enable)`) have a tick row, so the registers and clock cells behind them are counted. The graph holds the nets (one table node per cell function of up to 6 inputs, operations for the rest) and the pulse nodes of the clock gates, not the counts. For each instance the plan decides which parts are counted (`sc_power::counted`: the cycles of each leakage state, the units of each internal power group) and which are in a `PartClass` (`RPL0050` to `RPL0054`, `RPL0057`, `RPL0058`); the class of a part is the lowest class of what it cannot read. The graph is built with `sc_sim::Graph::placed`: numbers of the nodes by scan, levels by waves, order by a stable parallel sort. `Plan::new` takes the memory check and calls it with the exact sizes (nodes, bytes of the counts, the largest program) before it allocates the graph.
- `run.rs`: `replay` samples the trace at the rising edge of the clock (`sc_wave`), evaluates the graph per block of `64 x W` cycles (`sc_sim`), counts toggles and the cycles at 1 of every node and adds the block to the counters of the cells before the carry moves on.
- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel`, `sc-power`, `sc-sim` and `sc-wave`. Never on `sc-app`; the command is registered there.
- Codes use the prefix `RPL`, in `codes.rs`; `sc-app` registers them.
- Test: `nix develop -c cargo nextest run -p sc-replay`.

## Invariants

- Counts are integers and equal at any thread count and for any `W` (`sc_sim`'s invariant); blocks come from the sampler in the order of the cycles.
- Memory: one block in flight (`nodes x W x 8` bytes of values, 24 bytes per node of counts), 20 bytes, 4 per variable and 8 per counter for each counted instance, 5 bytes per part of every instance while the plan is built, per thread `ops x W x 8` bytes of scratch for the programs, the sampler's bound per bit and the budget `G` of the sampler's groups. The replay gives `G` to the sampler (`SampleOptions::group_bytes`), so the bound and the sampler use one number; never charge the sampler per thread without passing it. `G` starts at the sampler's default (`threads x GROUP_BYTES`) and `W` at 16; when the bound exceeds the memory knob, `G` is halved down to `MIN_GROUP_BYTES`, then `W` down to 1 (`fit`). A bound over the limit at both floors is `RPL0009`, raised before the graph is allocated.
- No silent skipping: every flop, sequential cell, trace bit, port bit and net ends in a class with a count and its first names. A new way to end is a new class.
- Serial parts, stated in `plan.rs` and `run.rs`: the loops over the waves of the arcs (the depth of the logic, two passes) and the merge of the parts of the folds. Everything that grows with the design is parallel.
- A `prev` node needs `Values::finish_block` after every block (`Run::flush`), after the counters have read the block (they read the carry of the rows), and the row of the clock changes (`Plan::tick`) is filled before each evaluation.
- An event count is in units of `sc_power::counted::SPLIT` per event, so that the share of a change over its decisive pins is an integer: equal at any thread count.

## Recurring mistakes

- The first cycle of a run is no toggle. The sample of a cycle is the value just before its edge.
- A clock net is never simulated: the replay samples once per cycle.
