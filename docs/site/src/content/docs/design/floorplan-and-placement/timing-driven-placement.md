---
title: Timing-driven placement
---

## Decision

`place.global` with `place.timing.enabled` weights each net of the wirelength term by its timing criticality, with the momentum-based net weighting of DREAMPlace 4.0 [@dp4-22] (the DATE paper; "DP4-22" in knob provenance) and its journal version [@dp4-23] ("DP4-23"). The Lagrangian detailed placement of the journal version is not implemented. The knob is off by default; with it on, a design with no constraints is `PLC0801`.

**The weight of a net.** At a timing iteration the timer gives the setup slack `s_e` at the driver of every net `e` and the worst slack `s_wns`. The criticality momentum of a net is 0 for every net when `s_wns >= 0`, otherwise `max(0, s_e / s_wns)` (Eq. 8, [@dp4-22, p. 941]; [@dp4-23, p. 3378]). It is transformed to `c = ln(1 + c_mom)` ([@dp4-22, p. 942]; [@dp4-23, p. 3378]). The log weight `ln w` of a net moves by a velocity `v`: `ln w += v` (Eq. 9, [@dp4-22, p. 942]) and `v = alpha v + (1 - alpha) c` (Eq. 11; `eta = 1 - alpha`, [@dp4-23, p. 3379]). Fig. 4 ([@dp4-22, p. 942]) draws one update as the actual step from `ln w(m)` to `ln w(m+1)` made of a history step (the old velocity, weighted by `alpha`) and a momentum step (the new criticality, weighted by `1 - alpha`): the velocity takes the new criticality first, then the log weight moves by it. `MomentumWeights::update` does the same in one call, in that order. The weight is `exp(ln w)`, so it is at least 1. `sc_place::weights::MomentumWeights` holds `v` and `ln w`; `momentum` is the velocity update and `criticality` is Eq. 8. A net with no constrained path has the slack infinity and the criticality 0.

**The preconditioner.** With weights, the wirelength term of the diagonal of the Hessian is the sum of the weights of the nets of an object instead of their number (Eqs. 13 to 15, [@dp4-22, p. 942]; Eq. 16, [@dp4-23, p. 3379]). The solver swaps it in whenever it takes new weights (`incident_weight`, one count per net however many pins the object has on it, no net of one pin, as `|E_i|` of ePlace15 Eq. 31). With every weight 1 the numbers are those of the unweighted preconditioner. `the_preconditioner_divides_by_the_weight_sum` pins it on the four-object model of `incident_weight_hand_values` (weights 1 to 5 give the sums 1, 8, 5 and 11), and that the sums are taken again at the next call after a change of variables (`relive`); with the net count in their place it fails.

**When.** The papers evaluate timing and update the weights "every 15 iterations after the 500th iteration of the global placement", when the cells "roughly even out by density forces" (section IV-B, [@dp4-22, p. 943]; section V-B, [@dp4-23, p. 3383]), with `alpha = 0.5` ([@dp4-23, p. 3383]). These are `place.timing.start_iter` (500), `place.timing.interval` (15) and `place.timing.alpha` (0.5), with literature provenance. The paper counts iterations of DREAMPlace, which runs about 1000. A design that converges before `start_iter` is never timed: `PLC0803` says so and the run equals one with the knob off. A mixed-size run weights in mGP and cGP (not in the filler-only phase), and each phase counts its iterations from 1 and starts its own schedule: `NetWeigher::phase(prefix)` tells the weigher which phase begins, and the weights and velocities carry over from mGP into cGP. `PLC0803` is raised only when no phase reached `start_iter`, and its message gives the iterations of each phase. The metrics of the second phase have `cgp` in the name (`place.timing.cgp.wns`, as `place.global.cgp.overflow`), and `mixed_size_updates_per_phase` pins the iterations of both phases.

**The solver.** `NetWeigher` is called before the first gradient (`iter` 0) and at each iteration its `due(iter)` accepts; between calls the solver keeps the last weights. The preconditioned gradient and the wirelength use the same weights, so a run is a function of the weights.

**The timer.** `sc-app` `place/timing_weights.rs` builds one `Timer` with `Timer::with_source` before any work, on a `PlacedSource`: the netlist source, with pin locations read from a `PositionBuf` that the weigher fills. At a due iteration the weigher writes the positions of the solver, rounded to DBU, plus the pin offsets of the model (rounded down to a DBU as the netlist source does, tested against it), then calls `Timer::locations_changed` and `Timer::update`, and reads `pin_slack_all` and `wns_tns` (setup, scenario 0). The buffer is a `RwLock` around the array of locations: the weigher replaces the whole array between timer calls, while the timer is idle, so the wire model sees one consistent set. `locations_changed` marks every net, so an update re-evaluates every wire and propagates everything it reaches; it saves the graph build, the constraint resolution and the library packing, not the propagation. The timer uses the Steiner wire model whatever `timing.wire` says: with no wire model the slacks do not depend on the positions. `timing.delay_calc` and the other `timing.*` and `wire.*` knobs apply and are in the step hash. The paper builds an RC tree from a FLUTE tree and uses Elmore delay with a pi model (sections III-A and III-B, [@dp4-22, p. 941]); the timer's Steiner trees and effective capacitance take the place of that.

**Where this reads the paper, and where it is ours.**

- The slack of a net is the minimum of the slacks of its pins. Every path through a sink of a net passes its driver, so this is the slack at the driver.
- Eq. 9 uses the velocity `v^(m)` and Eq. 11 builds `v^(m+1)` from the criticality of iteration `m`, so a literal reading applies the criticality of a timing iteration one update late, and the first update (`w~(0) = c~(0)`, Eq. 10 as printed) uses the first criticality as the velocity. Here the first update takes `v = c` of the first timing iteration and every later one takes `v = alpha v + (1 - alpha) c` of its own iteration, then `ln w += v`. A net at criticality 1 has the weight 2, 4, 8, ... at the first updates (`weights_follow_the_log_velocity`).
- When `s_wns >= 0` an update changes nothing, neither the weights nor the velocities: [@dp4-22, p. 941] and [@dp4-23, p. 3378] say the weights stay unchanged when the worst slack is not negative, and the criticality of Eq. 8 is 0 for every net then (`weights_stay_while_timing_is_met`). The velocity is not decayed either, so a later violation continues from the velocity of before. A run starts with every weight 1, so a design that meets timing at every update has weight 1 everywhere (`enabled_with_no_violations_matches_off`, bit for bit).
- **The bound `place.timing.weight_max` is ours.** The papers put no bound on a weight ("acceptable as long as no value overflow is reported", [@dp4-22, p. 942]), and a net that stays critical doubles per update. The log weight stops at `ln(weight_max)`, and `place.timing.capped` counts the nets at it. When a few paths violate the bound is never reached from 100 up and changes nothing (the sweep below: 100, 1000 and no bound give the same bits). When most of the design violates, the weights of most nets run away, the wirelength force swamps the density force and the run does not converge well (more iterations, worse wirelength than off; table). The default 5 is `proposed`, taken from the sweep below ("The choice of `weight_max`"): it costs about half the wirelength of 10 on the generated designs and on `ibex-small` (+5.16 % against +9.14 %).

**Work.** The timer charges its work units to the job of the solver: the build once (a charge per graph phase) and every update (a charge per level and pass). `place.global.work` and the work budget include them, `place.timing.work` is the part that is the timer's (build and updates), and `place.global.work` minus it is the solver's. The expected total that progress reports (`work_per_iter` times `max_iters`) is the solver's alone, so with `place.timing.enabled` the work done can pass it; the timer's share is not estimated.

**Determinism.** The weights are a function of timer values, which are bit-identical at any thread count, and of `libm` `exp`, `log` and `log1p`. The solver's sums are fixed trees. `timing_driven_bits_1_8_16` compares the committed positions, the slack series and the HPWL at 1, 8 and 16 threads on a 3000-cell sky130 design.

**Codes.** `PLC0801` (no constraints, error, before any work), `PLC0802` (no constrained endpoint: every weight stays 1, warning), `PLC0803` (no phase of global placement reached the first timing update, warning), `PLC0804` (`timing.wire` is not `steiner` and is not used, note; the message names its value, and the default `none` raises it). Metrics per update, tagged with the iteration: `place.timing.wns`, `place.timing.tns`, `place.timing.weighted` (nets above 1) and `place.timing.capped`; in the second phase of a mixed-size run `place.timing.cgp.` replaces `place.timing.`. `place.timing.work` is one value for the run.

## Evidence

**What was measured.** Two sets of runs: the pinned designs `ibex-small` and `cdc-fifo-gray` ([pinned designs](/design/frontend-and-synthesis/pinned-designs/)), and a generated sky130 design for the sweeps that need many runs. Both come from `nix develop -c cargo nextest run -p sc-app --run-ignored only measure_timing_driven --no-capture` (`crates/sc-app/tests/timing_driven.rs`). The variables `SC_TD_CELLS`, `SC_TD_PERIOD` and `SC_TD_CONFIGS` set the generated design and the knobs (`start_iter:interval:weight_max:alpha`); `SC_TD_NETLIST` and `SC_TD_SDC` replace the generated design by a netlist and a constraint file; `SC_TD_DELAY_CALC` sets `timing.delay_calc`; `SC_GP_KNOBS` (`knob=value` pairs, `,` between them) sets `place.global` knobs.

### Pinned designs

The netlists are those of `cargo xtask bench ref-synth` (`out/designs/<name>/netlist.v`) and the SDC files of `bench/designs/` as they are (the clock groups of `cdc-fifo-gray` are resolved, so the paths between its two clocks are not timed). Floorplan: `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`. Flow: `place.global` (`init = center`), `place.legalize` (`scope = all`), `place.detailed` (defaults). WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner` and `timing.delay_calc = correlate` (the mode that matches OpenSTA in the pinned designs page); the weights use the same mode. HPWL is the one `place.detailed` reports. A change is given as a share of the absolute value of the figure with the weights off; a positive change of WNS or TNS is an improvement, and a positive change of HPWL is a longer wirelength. `alpha` 0.5 and `interval` 15 throughout. Release build of `76a0ff1e` plus the commit that takes `place.global.hpwl_ref_um` in microns; logs `td-ibex.log` and `td-cdc.log` in `.scratch/experiments/place-convergence/`.

*`ibex-small`* (14 019 cells, one clock of 17.5 ns). `place.global` converges in 268 iterations with the knob off, before the default `start_iter` of 500, so with the defaults no update runs (`PLC0803`) and the result equals off: WNS -4874.0 ps, TNS -583 046 ps, HPWL 476 647 955 DBU. With the start moved into the run:

| `start_iter`:`interval` | `weight_max` | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|
| 100:15 | 3 | 12 | 266 | -3630.3 ps (+25.5 %) | -323 218 ps (+44.6 %) | +3.00 % |
| 100:15 | 5 | 12 | 268 | -3455.5 ps (+29.1 %) | -308 214 ps (+47.1 %) | +5.16 % |
| 100:15 | 10 | 12 | 273 | -3152.9 ps (+35.3 %) | -302 482 ps (+48.1 %) | +9.14 % |
| 20:5 | 5 | 50 | 266 | -3380.1 ps (+30.7 %) | -276 222 ps (+52.6 %) | +6.74 % |

`place.global` took 25 s off and 21 s to 163 s on, on a host with other jobs running; a due iteration costs a full timing propagation of 14 019 cells. The slacks stay far from the wire-free slacks of the pinned designs page (-0.27 ns worst): most endpoints are late with or without the weights.

*`cdc-fifo-gray`* (306 cells, two clocks of 2.4 and 3.0 ns in separate clock groups). The solver stops after 208 iterations with the knob off, so with the defaults no update runs (`PLC0803`) and the result equals off (WNS -444.9 ps, TNS -24 066.2 ps, HPWL 5 773 625 DBU). With the start moved into the run:

| `start_iter`:`interval` | `weight_max` | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|
| 100:15 | 3 | 8 | 208 | -369.7 ps (+16.9 %) | -19 002 ps (+21.0 %) | +2.39 % |
| 100:15 | 5 | 8 | 217 | -361.3 ps (+18.8 %) | -18 516 ps (+23.1 %) | +3.10 % |
| 100:15 | 10 | 9 | 232 | -319.2 ps (+28.3 %) | -16 872 ps (+29.9 %) | +13.00 % |
| 20:5 | 5 | 38 | 206 | -321.1 ps (+27.8 %) | -16 639 ps (+30.9 %) | +9.64 % |

The wirelength cost grows fast above 5 on this small design (+13 % at 10).

*What the pinned designs say about the defaults.* On both designs the slack gain and the wirelength cost grow with `weight_max` from 3 to 10; 5 sits between them (`ibex-small`: +29.1 % WNS for +5.16 % HPWL; `cdc-fifo-gray`: +18.8 % for +3.10 %). The default stays 5 and `proposed`: two designs, one seed each. With the defaults the weights do not act on either design: both converge in fewer than 300 iterations, before the default `start_iter` of 500 (`PLC0803`), so they act only when `start_iter` is moved into the run.

### Generated design

*Design.* `sky130_fd_sc_hd`, corner `tt_025C_1v80` (`SC_SKY130_HD`). A generated netlist (seed 20261027) of N cells: one in ten `dfxtp_1`, the rest `inv_1`, `buf_1`, `nand2_1`, `nor2_1`, `and2_1`, `xor2_1` and `a21oi_1` in 20 levels between the flops. A gate reads a net of the level before, 70 % of the time near its own relative place (give or take 8) and otherwise any; 200 input ports, 50 output ports, one clock. Constraints: clock period P with 50 % duty, input delay 100 ps, input transition 30 ps, output delay 150 ps, output load 10 fF. Floorplan: `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`. Flow: `place.global` (`init = center`), `place.legalize` (`scope = all`), `place.detailed` (defaults). WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner` and `timing.delay_calc = estimate` (the default); HPWL is the one `place.detailed` reports. The netlist is random, so it is a stress for the code and not a statement about real designs. `place.global.hpwl_ref_um` is 350 in all runs of this section (`SC_GP_KNOBS=hpwl_ref_um=350`, a reference of 3.5e5 DBU; with the default these designs converge in fewer iterations, see `global-placement`). Where it is not said, `start_iter` is 100 (the default 500 is past the end of the runs of 3000 and 6000 cells), `interval` 15, `alpha` 0.5 and `weight_max` 5.

*Few violating paths (P = 4800 ps).* 6000 cells; off: WNS -400.5 ps, TNS -20 024 ps, HPWL 144 575 942 DBU, 457 iterations. A positive change of WNS or TNS is an improvement. The `weight_max` rows have `start_iter` 100, `interval` 15 and `alpha` 0.5; the `alpha`, `interval` and `start_iter` rows have `weight_max` 10.

| Setting | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| `weight_max` 2 | 24 | 454 | +57.0 % | +72.2 % | +0.79 % |
| `weight_max` 3 | 24 | 459 | +68.8 % | +91.1 % | +0.95 % |
| `weight_max` 5 (default) | 24 | 457 | +74.9 % | +87.3 % | +1.06 % |
| `weight_max` 10 | 25 | 469 | +79.3 % | +93.1 % | +2.39 % |
| `weight_max` 30 | 26 | 483 | +71.1 % | +89.4 % | +3.83 % |
| `weight_max` 100, 1000 and no bound | 27 | 499 | +69.5 % | +92.3 % | +5.18 % |
| `alpha` 0.2 | 25 | 470 | +87.4 % | +97.9 % | +2.32 % |
| `alpha` 0.8 | 25 | 473 | +73.6 % | +91.9 % | +2.90 % |
| `interval` 5 | 75 | 473 | +91.2 % | +98.8 % | +2.16 % |
| `start_iter` 50 | 28 | 462 | +66.6 % | +93.1 % | +2.06 % |
| `start_iter` 200 | 18 | 469 | +82.1 % | +91.0 % | +2.51 % |
| `start_iter` 300 | 12 | 473 | +78.8 % | +96.4 % | +2.85 % |

Other sizes with `start_iter` 100 (the default 500 is past the end of the runs of 3000 and 6000 cells), `interval` 15, `alpha` 0.5 and `weight_max` 5 (the default), P chosen so that a few paths violate:

| Cells | P (ps) | Off: WNS, TNS, HPWL | On: WNS, TNS, HPWL | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|
| 3000 | 4800 | -459.2 ps, -11 933 ps, 53 637 762 | -289.3 ps, -1565 ps, 55 592 415 | +37.0 % | +86.9 % | +3.64 % |
| 6000 | 4800 | -400.5 ps, -20 024 ps, 144 575 942 | -100.6 ps, -2536 ps, 146 107 392 | +74.9 % | +87.3 % | +1.06 % |
| 12 000 | 5600 | -209.4 ps, -1769 ps, 377 464 792 | +26.0 ps, 0 ps, 378 061 968 | meets | meets | +0.16 % |

With P = 6000 ps the 12 000-cell design meets timing (WNS +190.6 ps) and the run with the knob on gives the same HPWL and the same slacks as off, through 90 updates in which no weight changes.

*Most paths violate.* Where the clock is so tight that most endpoints fail, the weights of most nets reach the bound and the run slows down: 6000 cells at P = 4000 ps, off: WNS -1200.5 ps, TNS -456 298 ps, HPWL 144 575 942, 457 iterations; on (`weight_max` 5): WNS -1361.3 ps (-13.4 %), TNS -547 596 ps (-20.0 %), HPWL 191 689 895 (+32.59 %), 1459 iterations. 12 000 cells at P = 4800 ps (WNS -1009.4 ps off, TNS -436 382 ps, 1441 iterations): on gives WNS -853.2 ps (+15.5 %), TNS -317 230 ps (+27.3 %), HPWL +20.75 %, 3000 iterations (the limit). 3000 cells at P = 4000 ps, off WNS -1259.2 ps, TNS -241 970 ps, HPWL 53 637 762, 266 iterations:

| `weight_max` | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| 3 | 14 | 299 | +3.0 % | +2.8 % | +1.97 % |
| 5 (default) | 15 | 316 | +6.1 % | +6.2 % | +3.85 % |
| 10 | 17 | 348 | +7.4 % | +7.1 % | +6.19 % |
| 100 | 24 | 457 | +10.2 % | +9.1 % | +12.13 % |
| 1000 | 31 | 558 | +7.8 % | +6.4 % | +16.95 % |
| no bound | 113 | 1780 | +6.4 % | -1.2 % | +37.75 % |

*Preconditioner.* The same run (6000 cells, P = 4800 ps) with the number of nets in place of the sum of their weights in the preconditioner: at `weight_max` 5, WNS +72.1 %, TNS +94.4 %, HPWL +1.39 %, 457 iterations (the weighted one: +74.9 %, +87.3 %, +1.06 %, 457); at `weight_max` 1000, WNS +53.1 %, TNS +58.3 %, HPWL +7.00 %, 527 iterations (the weighted one: +69.5 %, +92.3 %, +5.18 %, 499). The weighted sum is neutral for small weights and keeps the large ones from costing slack and wirelength, which is the reason the paper gives for it (section III-D, [@dp4-22, p. 942]).

*The choice of `weight_max`.* In the few-violations sweep the slack rows of 3 to 30 lie within the spread of the `alpha`, `interval` and `start_iter` rows (WNS +66.6 % to +91.2 % at 10), so single runs on one design do not separate them; the wirelength cost does: it grows with the bound (+0.95 % at 3, +1.06 % at 5, +2.39 % at 10, +5.18 % from 100 up). In the most-violating case the slack gain also grows with the bound up to 100, and so does the cost (+1.97 %, +3.85 %, +6.19 %, +12.13 %), with 3 the cheapest and 10 the better of the cheap ones on slack. The default 5 is the middle: about half the wirelength cost of 10 in both cases (+1.06 % against +2.39 %, +3.85 % against +6.19 %) for slack that is within the spread in the first and 1.3 points lower in the second. On `ibex-small` (start moved to 100) it costs +5.16 % wirelength for +29.1 % WNS, against +9.14 % for +35.3 % at 10. It stays `proposed`.

What this shows: with few violating paths the scheme closes most of the violation for 0.2 % to 4 % more wirelength (and meets timing where the violation is small), and the papers' values of `alpha` and `interval` are within the spread of the other values tried (0.2 and an interval of 5 close more, at the same wirelength cost). With most of the design violating the weights say that everything is critical, and the gain shrinks or turns into a loss; the bound keeps the unbounded case (-1.2 % TNS, +38 % HPWL, 1780 iterations) from getting worse. One design family and one seed: differences of a few percent between rows are within the spread of the other settings and are not distinguishable. The paper reports 46.83 % TNS and 30.27 % WNS improvement on ICCAD 2015 designs against DREAMPlace (Table II, [@dp4-22, p. 944]), for about 5 times the run time ([@dp4-22, p. 944]); this is not a reproduction of that.

## Revisit when

- More pinned designs are placed: repeat the pinned-design measurement there, set `weight_max` from it and take it off `proposed`.
- The timer update costs less than a full propagation per due iteration.
- A full flow has a better source for the iteration to start at than the paper's count (the overflow at which the cells are even enough): repeat the pinned-design and generated-design measurements with it (the generated-design sweeps use `hpwl_ref_um` 350).
- The detailed placement of [@dp4-23] (Lagrangian refinement, section IV) is wanted.
