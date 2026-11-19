# sc-power

## Purpose

Layer 3, see `xtask/layers.toml`; same layer as `sc-timing`, whose timer it reads. Owns the power analysis: the activity of every net (`activity.rs`, `prob.rs`), and later the power of every instance. The commands (`power.*`) are in `sc-app`, which registers the codes and knobs.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel` and `sc-timing`. Never on `sc-app`.
- `prob.rs`: `Table`, a truth table of at most 12 variables from a `Function` (a larger one is `PWR0003`), with the signal probability and the transition density for independent inputs (Najm 1993). `signal_prob` and `transition_density` are the public forms.
- `activity.rs`: `propagate` gives `Activities` (by net of the timing graph, and by design net through `Activities::get`) from the clocks of the mode of the timer, the defaults of `PowerKnobs`, user values and the cell functions. The rules for inputs, clocks, registers, latches and clock gates are in its module comment and on the design page.
- Codes use the prefix `PWR`, in `codes.rs`. Knobs `power.*` in `knobs.rs`. `sc-app` registers both.
- Test: `nix develop -c cargo nextest run -p sc-power`. The ignored tests in `tests/it/measure.rs` measure the cost (`SC_POWER_IBEX` is the folder of the plain netlist and SDC of `bench/reference/ibex-routed`).

## Invariants

- Output is identical at any thread count: levels from `sc_kernel::levels`, passes with `sc_kernel::run_waves` cut by the cost of the cell functions, a chunk reads only earlier levels and the last pass, and no hash order reaches an output.
- Serial parts: the append of each chunk (a copy of its values and the change check) and the users' values and clock sources (a few entries). The library records are made per library cell, not per net.
- Memory: the arrays of the model are by net, vertex and instance, the activities are 24 bytes per net, and a chunk holds its output until its batch is appended (`4 * threads` chunks of `TASK_COST` cost units at most).
- A register output is not the combinational function of its data: probability of the data, density at most the data density and at most `2 p (1 - p)` times the capture rate. A clock gate output is the clock density times the probability of the enable. Do not replace these by the combinational rule.
- No silent defaults: a net that takes the default input activity is counted in the `PWR0001` note, an output without a usable function is `PWR0002` or `PWR0003`, loops are `PWR0005`.
- Never read the OpenSTA source to copy it (GPL-3.0); the differences from its rules are recorded on the design page.

## Recurring mistakes

- A pass that settles slowly is not a bug: counters ripple one bit per pass. `power.max_passes` and `PWR0004` are the limit; do not raise the tolerance to hide it.
