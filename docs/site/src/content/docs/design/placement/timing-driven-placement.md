---
title: Timing-driven placement
---

## Decision

`place.global` with `place.timing.enabled` weights each net of the wirelength term by its timing criticality, with the momentum-based net weighting of DREAMPlace 4.0 [@dp4-22] (the DATE paper; "DP4-22" in knob provenance) and its journal version [@dp4-23] ("DP4-23"). The Lagrangian detailed placement of the journal version is not implemented. The knob is on by default; with it on, a design with no constraints is placed without weights, with the note `PLC0807`. On the corpus flow it closes the setup of `ibex.minimal` and costs wire length and first-pass routing violations, and it gains nothing on `ibex.full` (section "Corpus flow"). It is on because a leave-one-out run of the synthesis and placement knobs (32 runs on `ibex.minimal`, `cvfpu.fp32_fma` and `serial_link.default`) gave a small period gain and less area on every design with it on.

**The weight of a net.** At a timing iteration the timer gives the setup slack `s_e` at the driver of every net `e` and the worst slack `s_wns`. The criticality momentum of a net is 0 for every net when $s_{wns} \ge 0$, otherwise $\max(0, s_e / s_{wns})$ (Eq. 8, [@dp4-22, p. 941]; [@dp4-23, p. 3378]). It is transformed to $c = \ln(1 + c_{mom})$ ([@dp4-22, p. 942]; [@dp4-23, p. 3378]). The log weight `ln w` of a net moves by a velocity `v`: $\ln w \mathrel{+}= v$ (Eq. 9, [@dp4-22, p. 942]) and $v = \alpha v + (1 - \alpha)\, c$ (Eq. 11; $\eta = 1 - \alpha$, [@dp4-23, p. 3379]). Fig. 4 ([@dp4-22, p. 942]) draws one update as the actual step from `ln w(m)` to `ln w(m+1)` made of a history step (the old velocity, weighted by `alpha`) and a momentum step (the new criticality, weighted by $1 - \alpha$): the velocity takes the new criticality first, then the log weight moves by it. `MomentumWeights::update` does the same in one call, in that order. The weight is `exp(ln w)`, so it is at least 1. `sc_place::weights::MomentumWeights` holds `v` and `ln w`; `momentum` is the velocity update and `criticality` is Eq. 8. A net with no constrained path has the slack infinity and the criticality 0.

**The preconditioner.** With weights, the wirelength term of the diagonal of the Hessian is the sum of the weights of the nets of an object instead of their number (Eqs. 13 to 15, [@dp4-22, p. 942]; Eq. 16, [@dp4-23, p. 3379]). The solver swaps it in whenever it takes new weights (`incident_weight`, one count per net however many pins the object has on it, no net of one pin, as `|E_i|` of ePlace15 Eq. 31). With every weight 1 the numbers are those of the unweighted preconditioner. `the_preconditioner_divides_by_the_weight_sum` pins it on the four-object model of `incident_weight_hand_values` (weights 1 to 5 give the sums 1, 8, 5 and 11), and that the sums are taken again at the next call after a change of variables (`relive`); with the net count in their place it fails.

**When.** The papers evaluate timing and update the weights "every 15 iterations after the 500th iteration of the global placement", because "cell locations at the earlier stages are highly overlapped, and thus unreliable for timing analysis" and "a possibly appropriate time to perform timing analysis is when the cells are roughly even out by density forces" (section IV-B, [@dp4-22, p. 943]). The journal version gives the same schedule for the same reason: "reliable timing analysis results cannot be given until cells are approximately uniform out by density forces" (section V-B, [@dp4-23, p. 3383]), with `alpha = 0.5` ([@dp4-23, p. 3383]). Their start is an iteration count of DREAMPlace; the reason given for it is how even the cells are, and neither paper gives the overflow at iteration 500 or the length of its runs. Here the start follows the reason: the first update of a phase is at the first iteration, at or after `place.timing.start_iter`, that starts at a density overflow ([@eplace15, Eq. 37, p. A:22]) of at most `place.timing.start_overflow`, then one every `place.timing.interval` iterations. The overflow is the one the weigher is asked with: that of the start at iteration 1, then the one the iteration before ended with. Once found, the start is kept: an overflow that rises again does not stop the updates. Defaults: `start_overflow` 0.5 (measured, below), `start_iter` 1 (the iteration form of the papers, kept as a knob; 1 leaves the start to the overflow, ours), `interval` 15 and `alpha` 0.5 (literature).

**Inside routability passes.** The schedule of the papers is by iterations of a solver that runs once; the passes of [global placement](/design/placement/global-placement/#decision) restart the solver after each inflation and run about 6 iterations each, so an interval of 15 iterations gives one update in two or three passes (13 updates in 193 iterations on ibex.full, against 52 in 853 for the passes that restart from a snapshot). No paper schedules updates over restarts, so the rule is ours: the first iteration of a pass updates (the cells have new sizes and the weights are taken for them) and a pass updates every 3 iterations from there (`PASS_INTERVAL`, `NetWeigher::pass`). The knob `interval` keeps its meaning for the descents that are not passes. ibex.full, from the same netlist, setup slack of the timer on the placement after detailed placement and before the repair (`timing_legal` start), and at the start of the clock tree repair (`timing_cts` start, propagated clocks):

| Schedule | Updates | `timing_legal` start WNS / TNS (ns), violators | `timing_cts` start WNS / TNS (ns), violators |
| --- | --- | --- | --- |
| `gpl` rule, restart from a snapshot (main) | 52 | -0.44 / -21.2, 175 | -0.29 / -0.33, 2 |
| interval 15 (no rule for passes) | 13 | -1.00 / -115.6, 212 | -0.39 / -25.2, 191 |
| a pass updates at its first iteration, interval 15 | 26 | -0.73 / -49.7, 211 | -0.46 / -24.0, 133 |
| interval 3 for the whole run | 65 | -0.29 / -0.82, 17 | -0.08 / -0.16, 3 |
| a pass updates at its first iteration and every 3 (the rule) | 49 | -0.28 / -18.9, 167 | -0.08 / -0.17, 7 |

The rule beats the placement of main on both starts for 49 updates; the interval 3 over the whole run is better still on TNS but costs 5 more updates in descents that are not passes (the timer takes about 6 s of CPU per update on ibex.full) and changes the plain run. Routability does not move with the schedule (iteration 0 violations 188 004 against 183 733 with 13 updates).

The overflow is a proxy for how even the cells are, and it depends on the design: a small design can be below 0.5 after its first iteration, so its weights start almost at once (the 12-cell test design of `the_first_update_follows_the_overflow` is, which is why that test takes 0.3). That is a known effect of the proxy, not of the papers' rule.

How 500 relates to an overflow: the overflow of ePlace falls "in a linear rate" ([@eplace15, Fig. 10, p. A:23]) from about 100 % to the stop at 10 % ([@eplace15, p. A:23]). The figure of [@dp4-22, Fig. 5, p. 943] plots superblue18 from iteration 300 to 700, and the text says that "from the 300th iteration, the cells have begun repelling each other". If that run ends near 700, iteration 500 is at about 0.35 overflow; that is a reading of a plot axis, not a number of the papers, so the default does not rest on it. On our pinned designs, iteration 100 is at overflow 0.61 on `ibex-small` (of 268 iterations) and 0.36 on `cdc-fifo-gray` (of 208); 0.5 is reached at iteration 126 and 64.

A phase that never reaches `start_iter` is `PLC0803`; one that reaches it but never starts an iteration at `start_overflow` is `PLC0805`, whose message gives the lowest overflow an iteration from `start_iter` on started at. Both mean the run equals one with the knob off. A phase stops once its overflow is at most `place.global.overflow_stop`, so a `start_overflow` at or below the stop is never reached. A mixed-size run weights in mGP and cGP (not in the filler-only phase), and each phase counts its iterations from 1 and looks for its own start: `NetWeigher::phase(prefix)` tells the weigher which phase begins and clears the start, and the weights and velocities carry over from mGP into cGP. `PLC0803` and `PLC0805` are raised only when no phase updated, and their messages give the iterations of each phase. The metrics of the second phase have `cgp` in the name (`place.timing.cgp.wns`, as `place.global.cgp.overflow`), and `mixed_size_updates_per_phase` pins the iterations of both phases; `mixed_size_each_phase_finds_its_overflow_start` pins that with an overflow start each phase finds its own first update. `weigher_schedule_hand_values` pins the start (iteration and overflow, kept once found, cleared per phase) and `the_first_update_follows_the_overflow` the first update of a run against its overflow metric.

**The solver.** `NetWeigher` is called before the first gradient (`iter` 0) and at each iteration its `due(iter, overflow)` accepts; `due` is asked once per iteration, in order, and may keep state. Between calls the solver keeps the last weights. The preconditioned gradient and the wirelength use the same weights, so a run is a function of the weights.

**The timer.** `sc-app` `place/timing_weights.rs` builds one `Timer` with `Timer::with_source` before any work, on a `PlacedSource`: the netlist source, with pin locations read from a `PositionBuf` that the weigher fills. At a due iteration the weigher writes the positions of the solver, rounded to DBU, plus the pin offsets of the model (rounded down to a DBU as the netlist source does, tested against it), then calls `Timer::locations_changed` and `Timer::update_full`, and reads `pin_slack_all` and `wns_tns` (setup, scenario 0). The buffer is a `RwLock` around the array of locations: the weigher replaces the whole array between timer calls, while the timer is idle, so the wire model sees one consistent set. `locations_changed` builds the load and the wire model (Steiner tree, RC tree, pi model, Elmore delays) of every net again; the graph, the constraint resolution and the library packing are kept from the build. Between two updates every cell moves, so every net changes and the dirty frontier of the incremental update (`Timer::update`, see [Incremental timing](/design/timing/incremental-timing/)) is the whole graph: on `ibex-small` it computes all 51 714 vertices the change marks (7.5 % give their old values bit for bit, too few to save work) and is slower than the full passes by the cost of its frontier, so the weigher runs `update_full`. Both give the same values bit for bit (the invariant of the incremental update), and `full_update_equals_the_incremental_update` checks the weights and the placement against it (see "Runtime" below). The timer uses the Steiner wire model whatever `timing.wire` says: with no wire model the slacks do not depend on the positions. `timing.delay_calc` and the other `timing.*` and `wire.*` knobs apply and are in the step hash. The paper builds an RC tree from a FLUTE tree and uses Elmore delay with a pi model (sections III-A and III-B, [@dp4-22, p. 941]); the timer's Steiner trees and effective capacitance take the place of that.

**The wire model of the timer.** The weights are the slacks of the timer, and the timer reads the `timing` and `wire` knobs of the step: `timing.delay_calc` and the unit resistance and capacitance of `wire.*`. A step without them times the nets with the library layer average, which on `ibex.minimal` at 13 ns is a worst setup slack of +1.4 to +2.0 ns at every update; every update is then the no-op of $s_{wns} \ge 0$ and the run equals the run with the knob off, bit for bit. With the knobs of the steps that judge the placement (`correlate`, the kit RC) the same updates see -4.4 to -5.6 ns. `PLC0806` warns when every update saw a worst slack of zero or more, with the count of updates and the lowest slack; `enabled_with_no_violations_matches_off` pins the warning and `violations_change_the_placement` that it is absent when the slack is negative. The corpus flow gives its second global placement the timer knobs of its repair steps.

**Pins.** The timer needs a place for every pin, and a port with no I/O pin has none (the model leaves it out, note `PLC0006`), so timing needs the pins placed: with unplaced ports the run is `TIM0401` before any work (`ports_without_an_io_pin_are_tim0401`). The first global placement of the corpus flow runs before the pin steps and stops at an overflow of 0.5, the default `start_overflow`, so no iteration of it starts at or below the start (`PLC0805`); timing belongs to the second global placement, which starts from the cells of the first and the pins placed by them.

**With routability.** The inflation rounds of `place.routability` pause the solver at the check overflow and restart from that state in every round. The state of the pause holds the weights in force and the state of the weigher (`NetWeigher::save` and `restore`: velocities, last weights, the schedule), so a resume is the plain weighted run bit for bit, also after rounds that reached no stop (`a_run_with_a_weigher_that_needs_no_rounds_is_the_plain_weighted_run_bit_for_bit`, `rounds_that_reach_no_stop_leave_the_plain_weighted_run_bit_for_bit`). Every round starts a phase of the weigher, which times again at the restored positions and goes on from the weights and velocities it keeps (`a_weigher_runs_with_the_rounds`); its metrics are numbered `place.global` iterations plus the iterations of the descents before (`NetWeigher::iter_base`). The result is the same at 1, 8 and 16 threads (`a_weigher_with_rounds_gives_the_same_bits_at_any_thread_count`). A mixed-size run has no rounds.

**Where this reads the paper, and where it is ours.**

- The slack of a net is the minimum of the slacks of its pins. Every path through a sink of a net passes its driver, so this is the slack at the driver.
- Eq. 9 uses the velocity $v^{(m)}$ and Eq. 11 builds $v^{(m+1)}$ from the criticality of iteration `m`, so a literal reading applies the criticality of a timing iteration one update late, and the first update (`w~(0) = c~(0)`, Eq. 10 as printed) uses the first criticality as the velocity. Here the first update takes `v = c` of the first timing iteration and every later one takes $v = \alpha v + (1 - \alpha)\, c$ of its own iteration, then $\ln w \mathrel{+}= v$. A net at criticality 1 has the weight 2, 4, 8, ... at the first updates (`weights_follow_the_log_velocity`).
- When $s_{wns} \ge 0$ an update changes nothing, neither the weights nor the velocities: [@dp4-22, p. 941] and [@dp4-23, p. 3378] say the weights stay unchanged when the worst slack is not negative, and the criticality of Eq. 8 is 0 for every net then (`weights_stay_while_timing_is_met`). The velocity is not decayed either, so a later violation continues from the velocity of before. A run starts with every weight 1, so a design that meets timing at every update has weight 1 everywhere (`enabled_with_no_violations_matches_off`, bit for bit).
- **The bound `place.timing.weight_max` is ours.** The method sets no bound on a weight ("acceptable as long as no value overflow is reported", [@dp4-22, p. 942]), and a net that stays critical doubles per update. The journal version suggests one: "one may explicitly set an upper bound to prevent net weights from becoming too large if required so that the wirelength quality loss could be limited" ([@dp4-23, p. 3384]), with no value; the value is ours. The log weight stops at `ln(weight_max)`, and `place.timing.capped` counts the nets at it. When a few paths violate the bound is never reached from 100 up and changes nothing (the generated-design sweep below: 100, 1000 and no bound give the same bits). When most of the design violates, the weights of most nets run away, the wirelength force swamps the density force and the run does not converge well (more iterations, worse wirelength than off; see the [pinned-design table](#pinned-designs)). The default 3 is measured on the pinned designs ("The choice of `weight_max`"): it gives the most slack per percent of wirelength. Against 5 it gives up 5.3 points WNS and 6.5 points TNS on `ibex-small` for 2.87 % HPWL in place of 5.46 %, and 8.1 points WNS and 10.9 points TNS on `cdc-fifo-gray` for 3.29 % in place of 11.00 %. Two designs and one seed each: neighbouring rows are within the spread.

**Work.** The timer charges its work units to the job of the solver: the build once (a charge per graph phase) and every update (a charge per level and pass). `place.global.work` and the work budget include them, `place.timing.work` is the part that is the timer's (build and updates), and `place.global.work` minus it is the solver's. The expected total that progress reports (`work_per_iter` times `max_iters`) is the solver's alone, so with `place.timing.enabled` the work done can pass it; the timer's share is not estimated.

**Determinism.** The weights are a function of timer values, which are bit-identical at any thread count, and of `libm` `exp`, `log` and `log1p`. The solver's sums are fixed trees. `timing_driven_bits_1_8_16` compares the committed positions, the slack series and the HPWL at 1, 8 and 16 threads on a 3000-cell sky130 design. `full_update_equals_the_incremental_update` (unit test of `place/timing_weights.rs`) runs global placement on the generated design at 1500 cells (clock 3.5 ns) twice at one thread, once with the full update at `timing.grain` 4 and once with the incremental update at `timing.grain` 1024, and compares the weights of every call, the updates and the positions bit for bit; `timing_driven_bits_1_8_16` covers the thread count. A net that `locations_changed` missed would hit both paths alike; `an_update_after_a_move_equals_a_fresh_timer` covers that.

**After global placement.** Legalisation and detailed placement can weight cells and nets by a timer of their own (`place.lg.timing`, off by default, and `place.dp.timing`, on by default) with the weight $1 + c$ of the first update here, from the slacks at the positions the step starts from. The weights of global placement are not carried over, because the repair and rebuffer steps in between change the nets. The decision and the measurements are on [Legalisation](/design/placement/legalisation/) and [Detailed placement](/design/placement/detailed-placement/).

**Codes.** `PLC0807` (no constraints: the run is placed without weights, note), `PLC0808` (connected ports without a placed I/O pin: the timer has no place for their pins, so the run is placed without weights, note), `PLC0802` (no constrained endpoint: every weight stays 1, warning), `PLC0803` (no phase of global placement reached `place.timing.start_iter`, warning), `PLC0805` (a phase reached `start_iter` but no iteration from there on started at an overflow of at most `place.timing.start_overflow`, warning), `PLC0806` (every update saw a worst setup slack of zero or more, so no net was weighted, warning), `PLC0804` (`timing.wire` is not `steiner` and is not used, note; the message names its value, and the default `none` raises it). Metrics per update, tagged with the iteration: `place.timing.wns`, `place.timing.tns`, `place.timing.weighted` (nets above 1) and `place.timing.capped`; in the second phase of a mixed-size run `place.timing.cgp.` replaces `place.timing.`. `place.timing.work` is one value for the run.

## Evidence

**What was measured.** Two sets of runs: the pinned designs `ibex-small` and `cdc-fifo-gray` ([pinned designs](/design/frontend-and-synthesis/pinned-designs/)), and a generated sky130 design for the sweeps that need many runs. Both come from `nix develop -c cargo nextest run --cargo-profile release -p sc-app --run-ignored only measure_timing_driven --no-capture` (`crates/sc-app/tests/it/timing_driven.rs`). The variables `SC_TD_CELLS`, `SC_TD_PERIOD` and `SC_TD_CONFIGS` set the generated design and the knobs (`start_iter:start_overflow:interval:weight_max:alpha`); `SC_TD_NETLIST` and `SC_TD_SDC` replace the generated design by a netlist and a constraint file; `SC_TD_DELAY_CALC` sets `timing.delay_calc`; `SC_GP_KNOBS` (`knob=value` pairs, `,` between them) sets `place.global` knobs (not set in these runs). The overflow per iteration comes from `measure_convergence` in the same file (`SC_GP_EVERY=10`). All runs: release build of `6971f508` plus this change, `place.global` knobs at their defaults, one host; logs in `.scratch/experiments/td-start/`.

### Pinned designs

The netlists are those of `cargo xtask bench ref-synth` (`out/designs/<name>/netlist.v`) and the SDC files of `bench/designs/` as they are (the clock groups of `cdc-fifo-gray` are resolved, so the paths between its two clocks are not timed). Floorplan: `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`. Flow: `place.global` (`init = center`), `place.legalize` (`scope = all`), `place.detailed` (defaults). WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner` and `timing.delay_calc = correlate` (the mode that matches OpenSTA in the pinned designs page); the weights use the same mode. HPWL is the one `place.detailed` reports. A change is given as a share of the absolute value of the figure with the weights off; a positive change of WNS or TNS is an improvement, and a positive change of HPWL is a longer wirelength. `start_iter` 1, `interval` 15 and `alpha` 0.5 unless the row says otherwise. "First" is the iteration of the first update.

*`ibex-small`* (14 019 cells, one clock of 17.5 ns). Off: 268 iterations, 0.9 s, WNS -4874.0 ps, TNS -583 046 ps, HPWL 476 647 955 DBU. The overflow is 0.87 at iteration 10, 0.61 at 100, 0.47 at 130, 0.31 at 170, 0.20 at 210 and 0.0998 at the end. With `start_iter` 500 (the papers' count) and `start_overflow` 1 no update runs (`PLC0803`) and the result equals off.

| `start_overflow` | `weight_max` | First | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|---|
| 1 (iteration 1) | 3 | 1 | 18 | 265 | +30.6 % | +42.9 % | +2.83 % |
| 0.6 | 3 | 103 | 12 | 269 | +26.8 % | +45.7 % | +2.94 % |
| 0.6 | 5 | 103 | 12 | 268 | +28.6 % | +47.7 % | +5.45 % |
| 0.6 | 10 | 103 | 12 | 271 | +35.4 % | +49.0 % | +9.43 % |
| 0.55 | 3 | 115 | 11 | 272 | +26.4 % | +46.6 % | +3.10 % |
| 0.55 | 5 | 115 | 11 | 271 | +29.8 % | +49.1 % | +5.46 % |
| **0.5** | **3** | 126 | 10 | 271 | +26.5 % | +44.9 % | +2.87 % |
| 0.5 | 5 | 126 | 10 | 270 | +31.8 % | +51.4 % | +5.46 % |
| 0.5 | 10 | 126 | 11 | 276 | +35.8 % | +53.2 % | +9.92 % |
| 0.45 | 3 | 138 | 9 | 272 | +22.7 % | +41.7 % | +2.87 % |
| 0.45 | 5 | 138 | 9 | 272 | +28.5 % | +46.7 % | +5.73 % |
| 0.4 | 3 | 150 | 9 | 271 | +17.6 % | +38.8 % | +2.85 % |
| 0.4 | 5 | 150 | 9 | 272 | +23.2 % | +42.8 % | +5.60 % |
| 0.4 | 10 | 150 | 9 | 276 | +26.3 % | +44.8 % | +9.46 % |
| 0.3 | 3 | 176 | 7 | 274 | +23.8 % | +43.2 % | +2.30 % |
| 0.3 | 5 | 176 | 7 | 276 | +26.4 % | +46.5 % | +4.69 % |
| 0.3 | 10 | 176 | 8 | 282 | +24.4 % | +44.6 % | +8.42 % |
| 0.2 | 3 | 213 | 5 | 276 | +18.7 % | +35.1 % | +1.36 % |
| 0.2 | 5 | 213 | 5 | 281 | +22.2 % | +39.4 % | +2.77 % |
| 0.2 | 10 | 213 | 5 | 287 | +23.1 % | +41.4 % | +4.85 % |
| 0.5, `interval` 5 | 3 | 126 | 29 | 270 | +27.0 % | +47.4 % | +3.74 % |
| 1, `start_iter` 100 | 5 | 100 | 12 | 269 | +28.7 % | +48.4 % | +5.09 % |

The time of `place.global` with the weights is in "Runtime" below. The slacks stay far from the wire-free slacks of the pinned designs page (-0.27 ns worst): most endpoints are late with or without the weights.

*`cdc-fifo-gray`* (306 cells, two clocks of 2.4 and 3.0 ns in separate clock groups). Off: 208 iterations, 0.1 s, WNS -444.9 ps, TNS -24 066.2 ps, HPWL 5 773 625 DBU. The overflow is 0.71 at iteration 10, 0.51 at 60, 0.36 at 100, 0.20 at 150 and 0.099 at the end. With `start_iter` 500 no update runs (`PLC0803`).

| `start_overflow` | `weight_max` | First | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|---|
| 1 (iteration 1) | 3 | 1 | 15 | 217 | +22.5 % | +24.3 % | +0.80 % |
| 0.6 | 3 | 39 | 12 | 208 | +24.1 % | +27.1 % | +4.00 % |
| 0.6 | 5 | 39 | 12 | 210 | +30.9 % | +32.2 % | +7.55 % |
| 0.6 | 10 | 39 | 13 | 222 | +35.3 % | +36.2 % | +14.88 % |
| 0.55 | 3 | 52 | 11 | 210 | +24.4 % | +27.2 % | +2.59 % |
| 0.55 | 5 | 52 | 11 | 213 | +31.9 % | +35.9 % | +8.82 % |
| **0.5** | **3** | 64 | 10 | 205 | +23.4 % | +24.1 % | +3.29 % |
| 0.5 | 5 | 64 | 11 | 223 | +31.5 % | +35.0 % | +11.00 % |
| 0.5 | 10 | 64 | 11 | 224 | +28.1 % | +29.9 % | +13.95 % |
| 0.45 | 3 | 75 | 10 | 212 | +23.6 % | +25.4 % | +0.74 % |
| 0.45 | 5 | 75 | 10 | 222 | +20.4 % | +26.9 % | +8.03 % |
| 0.4 | 3 | 89 | 9 | 214 | +17.6 % | +18.4 % | +2.63 % |
| 0.4 | 5 | 89 | 10 | 227 | +25.5 % | +26.9 % | +3.83 % |
| 0.4 | 10 | 89 | 10 | 224 | +28.0 % | +31.0 % | +12.84 % |
| 0.3 | 3 | 120 | 7 | 216 | +13.8 % | +14.1 % | +0.40 % |
| 0.3 | 5 | 120 | 7 | 221 | +14.4 % | +18.4 % | +2.48 % |
| 0.3 | 10 | 120 | 8 | 229 | +25.3 % | +27.0 % | +11.63 % |
| 0.2 | 3 | 153 | 4 | 211 | +10.2 % | +14.1 % | -0.84 % |
| 0.2 | 5 | 153 | 5 | 220 | +12.9 % | +14.1 % | +6.44 % |
| 0.2 | 10 | 153 | 6 | 233 | +19.7 % | +19.2 % | +6.17 % |
| 0.5, `interval` 5 | 3 | 64 | 30 | 212 | +18.1 % | +19.1 % | +3.43 % |
| 1, `start_iter` 100 | 5 | 100 | 8 | 217 | +18.8 % | +23.1 % | +3.10 % |

*The choice of `start_overflow`.* On both designs the slack gain is about flat from a start at iteration 1 down to 0.5 (`weight_max` 3: `ibex-small` WNS +26.4 % to +30.6 %, TNS +42.9 % to +46.6 %; `cdc-fifo-gray` WNS +22.5 % to +24.4 %, TNS +24.1 % to +27.2 %); the best WNS of the `weight_max` 3 rows is `ibex-small` at iteration 1 (+30.6 %). 0.45 is not distinguishable from 0.5 (`ibex-small` +22.7 % WNS, `cdc-fifo-gray` +23.6 %), and the gain drops from 0.4 down (`weight_max` 3: `ibex-small` WNS +17.6 % to +23.8 %, `cdc-fifo-gray` +10.2 % to +17.6 %). An earlier start costs time (18 updates at iteration 1 against 10 at 0.5 on `ibex-small`) and does not change the wirelength cost. 0.5 is a late start that keeps the gain of the earliest on both designs, so it is the default. Two designs and one seed each: neighbouring rows are within the spread, so the measurement places the start between 0.6 and 0.45, not at 0.5 exactly. This agrees with the reason of the papers: the start waits until the cells are spread, and the overflow says when that is, whatever the length of the run. `interval` 5 in place of 15 gives about the same slack on `ibex-small` (+27.0 % WNS, +47.4 % TNS) and less on `cdc-fifo-gray` (+18.1 %, +19.1 %) for three times the updates, so the papers' 15 stays.

*The choice of `weight_max`.* At 0.5, 5 in place of 3 gives `ibex-small` +5.3 points WNS and +6.5 points TNS for +2.6 points HPWL (+5.46 % against +2.87 %), and `cdc-fifo-gray` +8.1 and +10.9 points for +7.7 points HPWL (+11.00 % against +3.29 %); 10 costs +9.9 % and +14.0 % HPWL. 3 gives the most slack per percent of wirelength on both designs at every start from 0.6 to 0.2, so it is the default. Two designs and one seed each: neighbouring rows are within the spread of the starts. The generated design below gains more from a higher bound at a low wirelength cost; it is a random netlist, and the default follows the pinned designs.

### Runtime

The logs of this section are in `.scratch/experiments/td-runtime/`.

*Where one update spends its time.* One update on `ibex-small` at the defaults, timed by hand in a dev build (stopwatch around each step, CPU time summed over the threads inside the forward pass), with the incremental update and `timing.grain` 1024:

| Step | Time |
|---|---|
| Timer build (once per run: graph, constraints, library, wire model) | 49 ms |
| Positions into the buffer | 1 ms |
| `locations_changed`: loads of 14 540 nets | 5 ms |
| `locations_changed`: wire model of every net (Steiner trees, RC trees, pi models, Elmore delays) | 12 ms |
| Forward pass (51 714 vertices in 113 levels) | 1.26 s |
| Endpoint checks (2482 endpoints) | 1 ms |
| Backward pass | 13 ms |
| Net slack and criticality | 1 ms |

The forward pass is all of it, and it ran on one thread: the CPU time inside its vertex evaluations (1.42 s, half in the effective-capacitance solves of the cell arcs, 149 696 of them, and half in the sink delays of the net arcs) was the wall time. A level has about 460 vertices on average and `timing.grain` was 1024, so most levels were one chunk. The Steiner trees and the wire model are parallel per net and cost 1 % of the update.

*The choice of the update and the grain.* `place.global` on `ibex-small` at the defaults (dev build, best of three runs, logs `grain-sweep-ibex-small.log` and `grain-mode-reps-ibex-small.log`), with the incremental update and with the full update after `locations_changed`:

| `timing.grain` | Incremental | Full |
|---|---|---|
| 1024 | 13.8 s | 13.5 s |
| 256 | 9.8 s | 9.6 s |
| 64 | 5.0 s | 4.8 s |
| 16 | 3.3 s | 3.1 s |
| 4 | 3.0 s | 2.8 s |
| 1 | 3.0 s | 2.8 s |

In the grain table, the rows at 1024 and 256 are one run each (3.0 s at grain 1 and 4 against 13.8 s at 1024, incremental). The grain is the whole gain; the full update is 0.2 s faster than the incremental one at every grain (about 20 ms per update: the frontier bookkeeping of 51 714 vertices, with no early stop to pay for it). `timing.grain` is 4, the largest grain on the flat part of the curve (1 is as fast; see [Timing engine](/design/timing/timing-engine/)), and the weigher runs `update_full`. Neither changes a bit: the passes are grain-invariant and the incremental update equals the full one.

*Before and after.* `place.global` at the defaults (`start_overflow` 0.5, `weight_max` 3, `interval` 15), release builds of `b31114c5` (before: the incremental update at `timing.grain` 1024) and of the current code (after), `measure_timing_driven` with `SC_TD_DELAY_CALC=correlate`. The host was shared and its load went from 9 to 145 during the runs, so each figure is the best of 15 runs per design and side (`before-after-2dp.log`: 60 runs with the weights on and 60 with them off); the slower runs are load, not the method.

| Design | Updates | Off | On, before | On, after | Per update, before | Per update, after |
|---|---|---|---|---|---|---|
| `ibex-small` | 10 | 1.01 s | 12.76 s (12.6 times off) | 2.72 s (2.7 times off) | 1.18 s | 0.17 s |
| `cdc-fifo-gray` | 10 | 0.07 s | 0.36 s (5.1 times off) | 0.14 s (2.0 times off) | 29 ms | 7 ms |

All 60 runs with the weights on gave the same WNS, TNS, HPWL and iterations per design before and after. DREAMPlace 4.0 reports about 5 times the runtime of placement without timing ("we roughly take 5 times runtime", [@dp4-23, p. 3384]); here it is 2.7 times on `ibex-small` and 2.0 times on `cdc-fifo-gray`. At about 0.17 s per update on `ibex-small`, an earlier start (18 updates at iteration 1) or `interval` 5 (29 updates) now costs a few seconds, not tens.

### Generated design

*Design.* `sky130_fd_sc_hd`, corner `tt_025C_1v80` (`SC_SKY130_HD`). A generated netlist (seed 20261027) of N cells: one in ten `dfxtp_1`, the rest `inv_1`, `buf_1`, `nand2_1`, `nor2_1`, `and2_1`, `xor2_1` and `a21oi_1` in 20 levels between the flops. A gate reads a net of the level before, 70 % of the time near its own relative place (give or take 8) and otherwise any; 200 input ports, 50 output ports, one clock. Constraints: clock period P with 50 % duty, input delay 100 ps, input transition 30 ps, output delay 150 ps, output load 10 fF. Floorplan and flow as for the pinned designs. WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner` and `timing.delay_calc = estimate` (the default); HPWL is the one `place.detailed` reports. The netlist is random, so it is a stress for the code and not a statement about real designs. Where it is not said, the knobs are the defaults (`start_iter` 1, `start_overflow` 0.5, `interval` 15, `alpha` 0.5, `weight_max` 3).

*Few violating paths (P = 4800 ps).* 6000 cells; off: WNS -431.7 ps, TNS -25 615.9 ps, HPWL 145 457 988 DBU, 225 iterations. The first update is at iteration 106 at `start_overflow` 0.5 (53 at 0.7, 144 at 0.3, 172 at 0.2).

| Setting | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| `weight_max` 2 | 9 | 226 | +22.1 % | +77.4 % | +1.33 % |
| `weight_max` 3 (default) | 9 | 229 | +47.5 % | +88.1 % | +2.08 % |
| `weight_max` 5 | 9 | 229 | +42.9 % | +86.6 % | +3.22 % |
| `weight_max` 10 | 9 | 231 | +60.5 % | +95.2 % | +4.17 % |
| `weight_max` 30 | 9 | 234 | +64.3 % | +95.1 % | +4.97 % |
| `weight_max` 100, 1000 and no bound | 9 | 236 | +84.4 % | +98.9 % | +5.18 % |
| `alpha` 0.2 | 9 | 229 | +47.5 % | +87.5 % | +1.93 % |
| `alpha` 0.8 | 9 | 229 | +48.6 % | +87.9 % | +2.63 % |
| `interval` 5 | 25 | 228 | +45.0 % | +88.1 % | +2.57 % |
| `start_overflow` 1 (iteration 1) | 16 | 228 | +50.0 % | +85.8 % | +1.45 % |
| `start_overflow` 0.7 | 12 | 227 | +37.7 % | +76.1 % | +1.54 % |
| `start_overflow` 0.3 | 6 | 229 | +11.8 % | +69.4 % | +2.02 % |
| `start_overflow` 0.2 | 5 | 233 | +14.5 % | +63.8 % | +1.56 % |

Other sizes with the defaults, P chosen so that a few paths violate:

| Cells | P (ps) | Off: WNS, TNS, HPWL, iterations | On: WNS, TNS, HPWL, iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|
| 3000 | 4800 | -411.2 ps, -7856 ps, 53 756 345, 207 | -319.8 ps, -2044 ps, 54 758 190, 213 | +22.2 % | +74.0 % | +1.86 % |
| 6000 | 4800 | -431.7 ps, -25 616 ps, 145 457 988, 225 | -226.8 ps, -3053 ps, 148 485 642, 229 | +47.5 % | +88.1 % | +2.08 % |
| 12 000 | 5600 | -264.1 ps, -3741 ps, 377 900 140, 258 | +51.1 ps, 0 ps, 378 207 802, 260 | meets | meets | +0.08 % |

With P = 6000 ps the 12 000-cell design meets timing (WNS +135.9 ps) and the run with the knob on gives the same HPWL and the same slacks as off, through 9 updates in which no weight changes.

*Most paths violate.* Where the clock is so tight that most endpoints fail, the weights say that everything is critical. 6000 cells at P = 4000 ps, off: WNS -1231.7 ps, TNS -472 080 ps, 225 iterations; on: WNS -5.0 %, TNS +1.1 %, HPWL +2.18 %, 249 iterations. 12 000 cells at P = 4800 ps, off: WNS -1064.1 ps, TNS -434 983 ps, 258 iterations; on: WNS +21.0 %, TNS +35.3 %, HPWL +4.86 %, 274 iterations. 3000 cells at P = 4000 ps, off: WNS -1211.2 ps, TNS -226 539 ps, HPWL 53 756 345, 207 iterations:

| `weight_max` | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| 3 (default) | 10 | 231 | -1.5 % | +1.9 % | +2.08 % |
| 5 | 11 | 245 | +1.8 % | +3.2 % | +4.08 % |
| 10 | 12 | 264 | +4.1 % | +5.0 % | +6.60 % |
| 100 | 16 | 329 | +7.0 % | +6.3 % | +11.64 % |
| 1000 | 19 | 373 | +11.0 % | +9.9 % | +17.67 % |
| no bound | 34 | 586 | -3.8 % | -26.0 % | +81.09 % |

*Preconditioner.* The 6000-cell design at P = 4800 ps with the number of nets in place of the sum of their weights in the preconditioner (a build with `Solver::weights` passing no weights to `incident_weight`, log `gen6000-4800-netcount-precond.log`): at `weight_max` 3, WNS +48.0 %, TNS +85.7 %, HPWL +2.25 %, 232 iterations (the weighted one: +47.5 %, +88.1 %, +2.08 %, 229); at `weight_max` 1000, WNS +69.2 %, TNS +95.5 %, HPWL +6.16 %, 251 iterations (the weighted one: +84.4 %, +98.9 %, +5.18 %, 236). The weighted sum is neutral for small weights and keeps the large ones from costing slack and wirelength, which is the reason the paper gives for it (section III-D, [@dp4-22, p. 942]).

What this shows: with few violating paths the scheme closes most of the violation for 0.1 % to 2.1 % more wirelength at the defaults (and meets timing where the violation is small); a higher bound closes more on this random netlist (+84.4 % WNS from 100 up, +5.18 % HPWL), which the pinned designs do not show at the same cost. The papers' `alpha` and `interval` are within the spread of the other values tried. A start at 0.3 or later gives less on this design too (TNS +69.4 % and +63.8 % against +88.1 %), and a start at 0.7 or at iteration 1 gives no more. With most of the design violating the gain shrinks or turns into a loss; the bound keeps the unbounded case (-26.0 % TNS, +81 % HPWL, 586 iterations) from getting worse. One design family and one seed: differences of a few percent between rows are not distinguishable. The paper reports 46.83 % TNS and 30.27 % WNS improvement on ICCAD 2015 designs against DREAMPlace (section IV-B and Table II, [@dp4-22, pp. 943 and 944]), for about 5 times the run time ([@dp4-23, p. 3384]); this is not a reproduction of that.

### Corpus flow

`bench corpus pnr --kit sky130 --variant V --threads 8` (clock 13 ns for `ibex.minimal`, 20 ns for `ibex.full`), the flow of the [benchmark method](/benchmarks/corpus-method/) with the timer knobs on the second global placement. Off and on were run back to back, on with `--set place.timing.enabled=true` (a `place.timing.*` set is a step knob of the second global placement only; every other knob as the flow has it: the second placement runs `place.routability` too, which reads RC below its target on `ibex.minimal`, so there are no rounds there). The weights come from the second global placement. Each row is one run: the placement is the same function of its inputs at any thread count, but the CPU and wall times were taken on a box with a load average of 55 to 240 on 28 cores (62 GB, no swap, 16 to 25 GB used), so they are an order of magnitude, not a measurement. The setup figures are those of the phase `setup` of `optimize` at the start of each timing step: after the first design-rule repair of the global placement (`timing_gp`, ideal clocks), after the legal placement (`timing_legal`, ideal clocks) and at the clock tree (`timing_cts`, propagated clocks), and the last row is the end of `timing_cts`.

*`ibex.minimal`* (17 639 cells). `weight_max` 3 is the default, 2 an extra run.

| | Off | On, `weight_max` 3 | On, `weight_max` 2 |
|---|---|---|---|
| After global placement: WNS, TNS, violators | -5676 ps, -4 749 047 ps, 1711 | -4620 ps, -2 946 738 ps, 1460 | -4942 ps, -3 642 007 ps, 1567 |
| After legalisation: WNS, TNS, violators | -2257 ps, -695 695 ps, 700 | -1079 ps, -103 551 ps, 270 | -1258 ps, -248 953 ps, 458 |
| At CTS: WNS, TNS, violators | -1682 ps, -476 527 ps, 648 | -191 ps, -3620 ps, 32 | -1158 ps, -257 675 ps, 459 |
| After the CTS repair: WNS, violators | -1661 ps, 546 | +33 ps, 0 | -147 ps, 34 |
| HPWL, global placement (DBU) | 445 746 015 | 467 037 828 (+4.78 %) | 453 712 568 (+1.79 %) |
| HPWL, after CTS (DBU) | 463 377 233 | 484 253 971 (+4.51 %) | 471 129 705 (+1.67 %) |
| First-pass detailed routing violations | 31 145 | 39 048 (+25.4 %) | 33 369 (+7.1 %) |
| Global routing wire length (um), overflow | 897 172, 0 | 922 222, 0 | 903 770, 0 |
| CPU of `place.global` (second / first), `place.legalize`, `place.detailed` | 3.6 s / 4.1 s, 0.2 s, 3.4 s | 18.6 s / 4.2 s, 0.2 s, 4.7 s | 17.0 s / 3.8 s, 0.2 s, 4.0 s |

The weights close the timing of `ibex.minimal` at the default bound: the legal placement starts the repair 1.2 ns better, and after the clock tree the repair ends at +33 ps with no violator where the flow without weights ends 1.7 ns short with 546. The price is 4.8 % wire length, a quarter more first-pass violations of the detailed router and five times the CPU of the second global placement (the timer runs 10 updates). Bound 2 costs a third of the wire length and a fifth of the violations, and gets 1.5 ns of the 1.7 ns.

*`ibex.full`* (20 ns). The flow is far from timing: after the global placement the worst slack is -21.8 ns with 60 136 violators, and the weights do not change that. The off run's detailed router stopped at the CPU budget of its stage and the on run's CTS stage did too, so neither has a routing count; the load made both slower than the budgets assume.

| | Off | On, `weight_max` 3 |
|---|---|---|
| After global placement: WNS, TNS, violators | -21 762 ps, -952 988 723 ps, 60 136 | -21 996 ps, -1 031 019 734 ps, 59 100 |
| After legalisation: WNS, TNS, violators | -15 451 ps, -766 907 347 ps, 60 116 | -19 172 ps, -869 463 043 ps, 58 577 |
| At CTS: WNS, TNS, violators | -11 945 ps, -609 206 009 ps, 60 012 | -12 557 ps, -601 467 602 ps, 57 408 |
| HPWL, global placement (DBU) | 11 058 667 438 | 11 904 548 803 (+7.65 %) |
| CPU of the second `place.global` | 84 s | 421 s |
| Peak memory of the second `place.global` | 801 MiB | 1575 MiB |

*Reading.* The weights change nothing when the timer lacks the kit's wire resistance and capacitance (see the wire model of the timer above); with them it sees the same -4.4 to -5.6 ns that the repairs see. On the smaller design the weights then do what the papers say, and on the larger one they do not, because most of its endpoints are late by far more than a bounded weight can move.

## Revisit when

- The first-pass detailed routing violations at the setup gain of `weight_max` 3 come within the flow without weights (a lower bound costs part of the gain: 2 gets 1.5 ns of the 1.7 ns on `ibex.minimal` for +7.1 % violations), or a design of the size of `ibex.full` closes its setup with the weights on: the knob is then on by default in the corpus flow, which sets the knob and not the library default. The timer-bound CPU of the second global placement (5 times off on both designs) is part of that measurement.

- More pinned designs are placed: repeat the pinned-design sweep of `start_overflow` and `weight_max` there and check that 0.5 keeps the gain of the earliest start and that 3 keeps the best slack per wirelength.
- An update costs little next to the solver (0.17 s on `ibex-small`, 2.7 times the time of `place.global` without weights at the defaults): repeat the sweep of `start_overflow` and `interval` with the time as a cost, since an earlier start or a shorter `interval` gives about the same slack today and could move once more designs say otherwise.
- Only part of the cells move between updates (an incremental placer, or the detailed placement of [@dp4-23]): the incremental update then stops early on most of the graph, so measure it against `update_full` again.
- A release sweep of `timing.grain`, and designs with other level widths (few vertices per level against the threads, or far more): measure the grain there.
- A design runs much longer than these (thousands of iterations, or a stall above the stop): check that the overflow start still falls where the cells are spread, against the papers' iteration 500.
- The detailed placement of [@dp4-23] (Lagrangian refinement, section IV) is wanted.
