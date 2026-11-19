# sc-power

## Purpose

Layer 3, see `xtask/layers.toml`; same layer as `sc-timing`, whose timer it reads. Owns the power analysis: the activity of every net (`activity.rs`, `prob.rs`), and later the power of every instance. The commands (`power.*`) are in `sc-app`, which registers the codes and knobs.

- Depends on `sc-api`, `sc-core`, `sc-db`, `sc-kernel`, `sc-saif` and `sc-timing`. Never on `sc-app`.
- `prob.rs`: `Table`, a truth table of at most 12 variables from a `Function` (a larger one is `None`), with the signal probability and the transition density for independent inputs (Najm 1993). `signal_prob` and `transition_density` are the public forms and return `None` for a larger function; `propagate` raises `PWR0003`.
- `power.rs`: `analyse` gives the leakage, internal and switching power of every instance (`InstPower`, nW) and the totals by `Group` (`report.rs`). The rules (cells without Liberty, the rewrite of conditions over input pins and the register state, supply pins that add up, leakage states, the share of an output pin's transitions between its groups and related pins, input pins, switching, the groups) are in its module comment and on the design page. Work per instance runs in parallel by cost (`try_map`, tasks cut by `cost_ranges`), the sums are made serially in instance order. Codes `PWR0017` (no voltage, error) to `PWR0027` (notes that count the cases the library leaves open); `PWR0020` is retired (the build reports a group with one edge table, `LB0123`).
- `saif.rs`: `annotate` matches the entries of a backward SAIF file under a scope to the nets of the top module (rules in its module comment; every entry and net in one counted `Class`/`NetClass`, codes `PWR0031` to `PWR0052`), and `SaifAnnotation` (extension `saif`, by net name) stores the result. `ActivitySource::Annotated` is its source. Every new way an entry or net can end is a new `Class` and a new code, never a wider old one. The only read of the header time scale is `timescale_fs`.
- `rules.rs` (the model and the rule of each kind of net), `solve.rs` (components and sweeps).
- `activity.rs`: `propagate` gives `Activities` (by net of the timing graph, and by design net through `Activities::get`) from the clocks of the mode of the timer, the defaults of `PowerKnobs`, user values and the cell functions. The rules for inputs, clocks, registers, latches and clock gates are in its module comment and on the design page.
- Codes use the prefix `PWR`, in `codes.rs`. Knobs `power.*` in `knobs.rs`. `sc-app` registers both.
- Test: `nix develop -c cargo nextest run -p sc-power`. The ignored tests in `tests/it/measure.rs` measure the cost (`SC_POWER_IBEX` is the folder of the plain netlist and SDC of `bench/reference/ibex-routed`).

## Invariants

- Output is identical at any thread count. The order is the condensation of the graph of the nets (`solve.rs`): same-cycle reads are forward arcs, register data and next-state reads (and the enable of a gate that latches it) are back arcs. A read is of a value fixed before its level, chunk, wave or sweep; a back read inside a component is of the last sweep (Jacobi) and is tested against the stamps of finished sweeps only. No hash order reaches an output.
- Serial parts: `sc_kernel::tarjan` on what the forward-backward steps leave of the core (at most `TARJAN_BOUND` nodes unless the core is many comparable components), the copy of a finished component into the design, the cut of a wave of few nets, and the users' values and clock sources. Each is small beside the evaluation; a serial part that grows with the design is a bug. A sweep reads one word of a bit map for 64 members; the evaluations follow the changes.
- Memory: arrays by net (`Class` 48 bytes, forward level, component, position, activity 24 bytes), per register its composed next-state table, and per component a slot of 72 bytes by net, the last sweep (24 bytes), three bit maps and the readers; a chunk holds its output until its batch is appended (`4 * threads` chunks of `TASK_COST` cost units at most, or one big component).
- A register output is not the combinational function of its data. With a = P(next = 1 | q = 0) and b = P(next = 0 | q = 1): p = a / (a + b), changes per capture 2ab / (a + b), times the capture rate (half the clock density). Our own bound applies only when the register cannot toggle by itself. A latch and a clock gate have rules of their own (module comment of `activity.rs`). Do not replace these by the combinational rule.
- A register that reads the component through its next state takes the value of its rule (substitution) until its step changes sign between two evaluations, then the mean of the old and the new value (Mann 1953); it is evaluated again while it is open. One that reads nothing of the component is exact at once. A net signals its readers when it is more than the event tolerance from the value it last signalled. The stop estimate is made per net from the larger of its last two ratios; a net that is open keeps the sweeps going (a net not evaluated is not open).
- No silent defaults: a net that takes the default is counted in `PWR0001`; an output without a usable function is `PWR0002`, `PWR0003` or `PWR0013`; loops are `PWR0005`; an unsettled component is `PWR0004`; silent choices are notes (`PWR0014` to `PWR0016`, `PWR0024`).
- Never read the OpenSTA source to copy it (GPL-3.0); the differences from its rules are recorded on the design page.

## Recurring mistakes

- Energy in fJ times a density in 1/ns is uW: the factor is `NW_PER_UW`. A test with a literal value guards the unit.
- A supply pin is bidirectional in the library (`PinUse::Power`, `Ground`) and is no output: it must not decide a group.
- The timer has data slews only on timed paths. `analyse` reads the slews of the design-rule check (`Timer::untimed_slews_ready`) for the pins no launch reaches, so an input with no input delay still gives its cone internal power. A pair with no slew at either edge (a constant net) is left out of the shares, never counted as 0 energy. The clock network has no data slew: `analyse` takes it from `Timer::clock_pin_times`, 0 for an ideal clock and a note (`PWR0027`).
- A group names its supply pin (`related_pg_pin`): groups of different pins add up, in the leakage and in the internal power, and the shares of an output pin are split per supply pin. Do not take the first group that holds over all supply pins.
- Fill and tap cells have no Liberty cell: they are left out before the pass (`PWR0025`), not given `PWR0018`.

- Slow settling is not a bug: a pipeline of registers moves information one register per sweep. `power.max_passes` and `PWR0004` are the limit; do not raise the tolerance to hide it.
- A stamp that a sweep overwrites while other chunks still read it makes the result depend on the batch size; the ring test in `tests/it/activity.rs` fails on it.
