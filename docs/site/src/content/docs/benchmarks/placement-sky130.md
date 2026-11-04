---
title: Placement on sky130 designs
description: Global placement convergence and timing-driven placement on the pinned and generated sky130 designs.
sidebar:
  order: 9
---

The [method page](/benchmarks/placement-sky130-method/) gives the inputs and the commands. Every table below was written by hand from the log of the command named with it; no result file is recorded for this suite. The build is the commit a section names; a section that names none gave none where it was first written.

## Convergence and the reference length of global placement

*Convergence on sky130 and the unit of `Delta HPWL_ref`.* `nix develop -c cargo nextest run --cargo-profile release -p sc-app --run-ignored only measure_convergence --no-capture` (`crates/sc-app/tests/it/timing_driven.rs`; `SC_GP_CONFIGS` sets `place.global` knobs per run, `SC_TD_NETLIST` and `SC_TD_SDC` the design, `SC_TD_CELLS` the generated one). Inputs: the netlists of `cargo xtask bench ref-synth` (`out/designs/<name>/netlist.v`, `sky130_fd_sc_hd`, 1000 DBU per micron), `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`; `place.global` (`init = center`, no timing weights), `place.legalize` (`scope = all`), `place.detailed` (defaults); release build of `76a0ff1e` plus the commit that takes the reference in microns. The reference is given in DBU (`hpwl_ref_um` times 1000); 3.5e5 DBU is the reading of the papers' number as DBU. `ibex-small` (14 019 cells):

| Reference (DBU) | Iterations | Final overflow | HPWL after GP | After LG | After DP |
| --- | --- | --- | --- | --- | --- |
| 3.5e5 | 3000 (`PLC0401`) | 0.664 | 402 086 922 | 856 270 662 | 658 150 385 |
| 3.5e6 | 311 | 0.0997 | 460 865 299 | 483 836 555 | 478 314 322 |
| 3.5e7 | 276 | 0.0998 | 460 261 178 | 481 063 568 | 476 755 035 |
| 7.93e7 | 271 | 0.0988 | 460 093 150 | 480 188 028 | 476 451 080 |
| 1.61e8 | 269 | 0.0999 | 460 229 356 | 481 279 615 | 476 895 345 |
| 3.5e8 (default, 3.5e5 um) | 268 | 0.0998 | 460 072 502 | 481 024 522 | 476 647 955 |
| 3.5e9 | 271 | 0.0989 | 460 039 527 | 480 639 938 | 476 680 942 |
| 3.5e10 | 269 | 0.0999 | 459 958 642 | 481 246 318 | 476 717 115 |

At 3.5e5 DBU the overflow falls to 0.68 by iteration 700 and stays between 0.65 and 0.68 to iteration 3000, with `lambda` between 2e-13 and 3e-13 from iteration 700 on: an iteration that lengthens the wire by more than 3.5e5 DBU (0.35 mm, on a wire of 4e8 DBU) multiplies `lambda` by less than 1, and by `mu_min` above about 7.2e5 DBU, so the density force never wins. With the default `lambda` grows from 4.8e-13 at iteration 100 to 1.3e-9 at iteration 268. 7.93e7 and 1.61e8 are the papers' number converted by the row height (12 Bookshelf units on adaptec1, 2720 DBU on sky130) and by the site width (1 and 460). From 3.5e6 to 3.5e10 the HPWL after detailed placement lies within 0.4 percent, so the choice inside the band does not matter on this design; 3.5e5 is 38 percent longer and not converged. `cdc-fifo-gray` (306 cells) converges at every value: 211 iterations and 5 732 265 DBU after DP at 3.5e5, 208 and 5 773 625 at the default (+0.7 percent; 202 to 208 iterations and 5 763 748 to 5 780 542 at 7.93e7, 1.61e8 and 3.5e8). The generated design of `timing-driven-placement` (period 10 ns, 3000, 6000 and 12 000 cells) takes 266, 457 and 1441 iterations at 3.5e5 DBU and 207, 225 and 258 at the default, with the HPWL after DP +0.22, +0.61 and +0.12 percent. `sky130_reference_change_is_in_microns` (`crates/sc-app/tests/it/timing_driven.rs`) pins the 6000-cell case at most 300 iterations; with the DBU factor dropped it fails at 457. On ISPD 2005 the default is 3.5e5 DBU (one DBU per micron) and the gate holds with the numbers of [ISPD 2005 placement results](/benchmarks/ispd2005-placement/#gate). Logs: `.scratch/experiments/place-convergence/`.

## Timing-driven placement on the pinned designs

**What was measured.** Two sets of runs: the pinned designs `ibex-small` and `cdc-fifo-gray` ([pinned designs](/design/frontend-and-synthesis/pinned-designs/)), and a generated sky130 design for the sweeps that need many runs. Both come from `nix develop -c cargo nextest run --cargo-profile release -p sc-app --run-ignored only measure_timing_driven --no-capture` (`crates/sc-app/tests/it/timing_driven.rs`). The variables `SC_TD_CELLS`, `SC_TD_PERIOD` and `SC_TD_CONFIGS` set the generated design and the knobs (`start_iter:start_overflow:interval:weight_max:alpha`); `SC_TD_NETLIST` and `SC_TD_SDC` replace the generated design by a netlist and a constraint file; `SC_TD_DELAY_CALC` sets `timing.delay_calc`; `SC_GP_KNOBS` (`knob=value` pairs, `,` between them) sets `place.global` knobs (not set in these runs). The overflow per iteration comes from `measure_convergence` in the same file (`SC_GP_EVERY=10`). All runs: release build of `6971f508` plus the change of that experiment (its commit is not recorded), `place.global` knobs at their defaults, one host; logs in `.scratch/experiments/td-start/`.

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

The time of `place.global` with the weights is in "Timing-driven placement runtime" below. The slacks stay far from the wire-free slacks of the pinned designs page (-0.27 ns worst): most endpoints are late with or without the weights.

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

## Timing-driven placement runtime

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

The rows at 1024 and 256 are one run each. The grain is the whole gain; the full update is 0.2 s faster than the incremental one at every grain (about 20 ms per update: the frontier bookkeeping of 51 714 vertices, with no early stop to pay for it). `timing.grain` is 4, the largest grain on the flat part of the curve (1 is as fast; see [Timing engine](/design/timing/timing-engine/)), and the weigher runs `update_full`. Neither changes a bit: the passes are grain-invariant and the incremental update equals the full one.

*Before and after.* `place.global` at the defaults (`start_overflow` 0.5, `weight_max` 3, `interval` 15), release builds of `b31114c5` (before: the incremental update at `timing.grain` 1024) and of the current code (after), `measure_timing_driven` with `SC_TD_DELAY_CALC=correlate`. The host was shared and its load went from 9 to 145 during the runs, so each figure is the best of 15 runs per design and side (`before-after-2dp.log`: 60 runs with the weights on and 60 with them off); the slower runs are load, not the method.

| Design | Updates | Off | On, before | On, after | Per update, before | Per update, after |
|---|---|---|---|---|---|---|
| `ibex-small` | 10 | 1.01 s | 12.76 s (12.6 times off) | 2.72 s (2.7 times off) | 1.18 s | 0.17 s |
| `cdc-fifo-gray` | 10 | 0.07 s | 0.36 s (5.1 times off) | 0.14 s (2.0 times off) | 29 ms | 7 ms |

All 60 runs with the weights on gave the same WNS, TNS, HPWL and iterations per design before and after. DREAMPlace 4.0 reports about 5 times the runtime of placement without timing ("we roughly take 5 times runtime", [@dp4-23, p. 3384]); here it is 2.7 times on `ibex-small` and 2.0 times on `cdc-fifo-gray`. At about 0.17 s per update on `ibex-small`, an earlier start (18 updates at iteration 1) or `interval` 5 (29 updates) now costs a few seconds, not tens.

## Timing-driven placement on a generated design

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
