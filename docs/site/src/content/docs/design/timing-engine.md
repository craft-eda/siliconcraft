---
title: Timing engine crate
---

## Decision

The timer is the crate `sc-timing` (layer 3). It depends on `sc-api`, `sc-core`, `sc-db`, `sc-io` and `sc-kernel` and on no engine. It holds the core types (IDs, early/late and rise/fall indices, the scenario), the delay calculation (see "Delay calculation"), the timing sources and the levelised graph (see "Timing graph"), the Steiner trees of net wiring (see [Steiner trees](/design/steiner-trees/)), the knobs `timing.grain`, `timing.delay_calc`, `timing.pd_degree` and `timing.pd_alpha`, and the codes `TIM0001` (internal invariant broken), `TIM0002` (timer state belongs to another design generation), `TIM0101` to `TIM0108` (graph and sources), `TIM0302` to `TIM0306` (delay calculation) and `TIM0402` (FLUTE table data malformed). Values are plain `f64` in ps, fF and kOhm, the units of `.sclib`.

It also holds the propagation (`prop/`: tags, the forward and the backward pass), the checks (`checks/`: the setup and hold relation of clock edges and the required times at endpoints) and the `Timer`, which owns a graph with its resolved constraints and the values of one scenario. The codes of this part are `TIM0274`, `TIM0276`, `TIM0277` and `TIM0278` (the clock network), `TIM0109` (a source model the timer cannot evaluate) and `TIM0501` to `TIM0505` (checks and propagation).

Parallel work is split into chunks of `timing.grain` items and uses only `sc-kernel` building blocks. `sc_kernel::for_chunks_mut(out, grain, f)` calls `f(start, chunk)` on `out.chunks_mut(grain)` in parallel. Each element has one writer, and the cut depends on the grain and never on the thread count. `f` must be grain-invariant (each element depends on its own index only), so the result is the same at any grain too. Reductions use `tree_reduce` with its fixed grain, never `timing.grain`.

`timing.grain` is 1024, `proposed`, and not semantic; it has not been measured.

`kernel.backend.sta` is registered in `sc-app` with the default `cpu`. No command reads it yet.

### The timer

`Timer::new(snapshot, knobs, wire_knobs, job)` builds a timer for the design of a snapshot and its stored constraints; `Timer::with_source` takes any `TimingSource`. Both return the diagnostics of the build: the arc kinds not timed (`TIM0304`), loops broken (`TIM0103`), the notes of constraint resolution, the findings on the clock network, `TIM0501` and `TIM0502`. `update_full(job)` runs the forward and the backward pass over the whole graph with one charge of the job per level and pass; it is the only update. The readers (`slack`, `arrival`, `required`, `slew`, `wns_tns`) run it when the state is stale. They take a `Scenario`, and anything but `Scenario(0)` is `TIM0001`. `notes()` holds the notes of the last update: `TIM0303` (estimate queries outside the fit range), the wire fallbacks (`TIM0405` to `TIM0410`), `TIM0503` (endpoints with a setup check or a hold check only), `TIM0504` (input delays dropped) and `TIM0505`.

A cell arc given as a line in gain (`ArcModel::Line`) has no input capacitance to take the gain from; the timer refuses it (`TIM0109`). Library arcs are the only arcs it times.

### Clock edges, latency and uncertainty

The clock network is ideal. A register clock pin has the arrival `edge time + source latency + network latency` and slew 0; the pins between the clock source and the register carry no data arrival and add no delay. Edge times come from the waveform: the even positions are rising edges, the odd positions falling edges, and the first edge of a kind is the launch time `t0` that arrivals start from. A clock whose period is not positive and finite, or whose waveform is not an even number of finite, strictly increasing times, is `TIM0277`; a waveform whose second edge is not before the first edge plus the period (a pulse with no width, such as `{0 1000}` at period 1000) is `TIM0277` too; a waveform with more than two edges (more than one pulse per period) is `TIM0278`, since the setup and hold relation below assumes one rising and one falling edge.

A launch tag is the launch clock and the edge of the clock at its source that made the data. Through an inverter the edge at a flop is the opposite of the edge at the source (`ClockNet` keeps this polarity per clock pin); through a non-unate arc a pin has both polarities (`TIM0276`).

Latency is looked up per clock pin: a latency set on the pin wins over one set on the clock, a later command wins over an earlier one, and none is 0, the value of an ideal clock. A source latency adds to it. Uncertainty is subtracted from the setup requirement and added to the hold requirement; an inter-clock uncertainty (`-from`, `-to`) that matches the launch and capture clock and edge replaces every simple one, and a simple one on the capture pin wins over one on the capture clock. SDC 2.2 (pp19, 20, 23) gives the syntax of `set_clock_latency`, `set_clock_uncertainty` and `set_output_delay`, not their meaning, so the lookup rules above are the timer's reading and no held source states them.

### Setup and hold edges

For a launch edge and a capture clock, the setup edge is the nearest capture edge strictly after the launch edge, and the hold edge is the setup edge minus one capture period. When the periods differ, every launch edge counts: the setup relation is the smallest distance from a launch edge to its setup edge, the hold relation the smallest distance from a launch edge back to its hold edge, which is one capture period minus the largest setup distance. These have a closed form. With first edges `e` (launch) and `c` (capture) and `g` the greatest common divisor of the two periods (taken in femtoseconds), every difference between a capture and a launch edge is `c - e` plus a multiple of `g`, so the setup relation is `(c - e) mod g`, or `g` when that is 0, and the hold relation is `(e - c) mod g`. No launch edge is left out, however long the least common period is (1 ps against 5000.001 ps gives 0.001 ps). Two clocks whose least common period is more than 1000 times the larger period (so that the shorter period is more than 1000 times the closest spacing of their edges; the factor is ours, `proposed`, not measured) get a note naming them, the common period and the spacing (`TIM0506`), since every path between them is checked against that small spacing, for example 3.333 ns against 10 ns, 1 ps apart. A property test checks the form against the definition for periods up to 13 ps. A register whose check arc is `setup_falling` or `hold_falling` captures on the falling edge of its clock pin (Liberty Reference Manual R-2020.09 p332: the check arc designates the rising or falling edge of the related pin; p331: `rising_edge` and `falling_edge` arcs launch on that edge of the clock pin).

At the endpoint the required time is, for a launch with nominal edge time `t0` and capture latency `lat`:

- setup (late): `t0 + setup relation + lat(early) - setup value - uncertainty`;
- hold (early): `t0 - hold relation + lat(late) + hold value + uncertainty`.

The setup and hold values come from the constraint table of the check arc at the data slew and a clock slew of 0. An output port with output delay `d` is checked against the clock of the delay (its falling edge with `-clock_fall`) with setup value `d` for late and `-d` for early.

**This is the timer's rule; no held source states it.** SS92 (T. G. Szymanski and N. Shenoy, "Verifying clock schedules", ICCAD 1992, pp124 to 131, doi 10.1109/ICCAD.1992.279387) gives the single-clock case in Figure 2 (p125): the time from the start of phase `i` to the next phase `j` is `e_j - e_i` when `i < j` and `T + e_j - e_i` otherwise, so the next edge of the same phase is a full period away and never zero (the strict "after"). It says nothing about clocks of different periods, falling-edge registers or the hold edge, and the held course slides on static timing analysis (Vidhyadharan, lecture 5) cover setup and hold basics only. The rule is tested against hand values (`checks::tests`, `timer::tests`) and stands until a textbook source is supplied.

### Endpoints and unconstrained paths

Endpoints are the data pins of flops (`FlopD`), latches (`LatchD`) and clock gates (`IcgEnable`), the pins that a check arc ends at, and the output ports (`Output`). An endpoint with no capture clock (a register whose clock pin no clock reaches, an output port without output delay) is `TIM0501`; one with a capture clock that no launch reaches is `TIM0505`. Neither has a slack and neither enters the worst or the total negative slack, which `wns_tns` sums as the worst edge of each constrained endpoint. A latch has no time borrowing (#203). Its data pin is checked on both sides against the pessimistic edge. Setup is checked against the edge that opens it: the setup relation to the closing edge less the time the latch stays open, so the data must arrive before the latch opens. Hold is checked against the closing edge that follows the launch, the latest hold edge, so data that arrives while the latch is open is too early. Its output starts a path at the opening edge and its data-to-output arcs carry no arrival. With the clock high from 0 to 500 ps, data at 450 ps and a path of 900 ps behind the latch, the setup slack at the latch is negative (about -471 ps) and so is the hold slack (about -55 ps). Both are pessimistic, and the timer says so with one warning that names the latches (`TIM0502`). An endpoint that has a slack for setup and none for hold, or the other way round (an output port with a maximum output delay only, a register whose library cell has no hold arc), is reported per kind (`TIM0503`).

An input delay for an edge on which the driving cell has no delay table is dropped, and the ports are named (`TIM0504`).

## Evidence

Maintained crates checked on 2026-10-27:

| Need | Candidate | Verdict |
|---|---|---|
| Steiner trees | `steiner-tree` 0.0.5 (GPL-3.0-or-later) | fails cargo-deny |
| STA | `klayout-sta` 0.0.1 (GPL-3.0-only) | fails cargo-deny |
| Graph | `petgraph` 0.8.3 (MIT OR Apache-2.0) | no level-renumbered CSR or structure-of-arrays values |
| 2-D interpolation | `ndarray-interp` 0.6.0 (MIT), `interp` 2.1.2 (MIT OR Apache-2.0) | the first pulls in `ndarray`, the second is 1-D only |
| Sparse matrices | `sprs` 0.11.6 (MIT OR Apache-2.0) | Elmore delay is two tree passes; not needed |
| Union-find | `union-find` 0.4.4 (MIT OR Apache-2.0) | a rank-based root cannot give the joined net the lowest ID |
| Wildcards | `globset` 0.4.20 (Unlicense OR MIT) | path-oriented |

The result of `for_chunks_mut` is tested at grains 1, 7, 1024, 10 000 and 20 000, and at 1, 2 and 8 threads.

Own tests of the timer:

- The library of `timer::tests` has linear tables, so a bilinear lookup gives the formula exactly. Arrival, required time, slew and slack are checked against values computed from the formulas in the test: a chain of three inverters, a flop to flop path through an inverter (setup, hold, falling-edge capture), two clocks of periods 10 and 4 ps, uncertainty, latency and output delay.
- A random netlist of 20 000 sky130 cells (fixed seed, one in ten a flop, placed at random) gives bit-identical arrivals, required times, slews, slacks, tag IDs, WNS and TNS at 1, 8 and 16 threads in estimate and in correlate mode (`tests/determinism.rs`), and with a grain of 3 and of 100 000.
- `tests/golden.rs` holds a regression pin: the endpoint slacks of a 12-cell sky130 design bit for bit, recorded from the timer itself (it says nothing changed, not that the numbers are right). The same file computes one sky130 endpoint slack by hand from stored table values.
- Mutations: setting the setup relation to 0 where `(c - e) mod g` is 0 (instead of `g`, the strict "after") fails 12 tests and swapping the sign in the hold relation fails 3; dropping the latch opening edge fails `a_latch_is_checked_at_its_opening_edge_and_the_timer_warns`; treating every combinational arc as clock-transparent fails `a_clock_through_a_gate_is_data_behind_it`; a flipped sign of the output delay fails 7 tests including the hand-computed sky130 endpoint of `tests/golden.rs`.

## Revisit when

A maintained crate with a compatible licence offers a levelised timing graph with structure-of-arrays values, or a benchmark shows 1024 is a poor chunk size.

A textbook source for the setup and hold edges is supplied, or a comparison with a reference timer (#15) shows the rule is wrong for clocks of different periods or for falling-edge registers. Time borrowing for latches (no issue yet), propagated clocks (#121), exceptions (#200), generated clocks and clock groups (#201), case analysis (#127) and ideal networks (#130) change the clock side of the checks; recovery and removal (#123) and minimum pulse width (#124) add checks.
