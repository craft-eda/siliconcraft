---
title: Timing-driven placement
---

## Decision

`place.global` with `place.timing.enabled` weights each net of the wirelength term by its timing criticality, with the momentum-based net weighting of DREAMPlace 4.0: P. Liao, S. Liu, Z. Chen, W. Lv, Y. Lin, B. Yu, "DREAMPlace 4.0: Timing-driven Global Placement with Momentum-based Net Weighting", DATE 2022, pp. 939-944, doi 10.1145/3539845.3540064 (DP4-22 below), and P. Liao, D. Guo, Z. Guo, S. Liu, Y. Lin, B. Yu, "DREAMPlace 4.0: Timing-Driven Placement With Momentum-Based Net Weighting and Lagrangian-Based Refinement", IEEE TCAD 42(10), 2023, pp. 3374-3387, doi 10.1109/TCAD.2023.3240132 (DP4-23). The Lagrangian detailed placement of DP4-23 is not implemented. The knob is off by default; with it on, a design with no constraints is `PLC0801`.

**The weight of a net.** At a timing iteration the timer gives the setup slack `s_e` at the driver of every net `e` and the worst slack `s_wns`. The criticality momentum of a net is 0 for every net when `s_wns >= 0`, otherwise `max(0, s_e / s_wns)` (DP4-22 Eq. 8, p. 941; DP4-23 Eq. 8, p. 3378). It is transformed to `c = ln(1 + c_mom)` (DP4-22 p. 942; DP4-23 Eq. 11, p. 3378). The log weight `ln w` of a net moves by a velocity `v`: `ln w += v` (DP4-22 Eq. 9, p. 942) and `v = alpha v + (1 - alpha) c` (Eq. 11; `eta = 1 - alpha`, DP4-23 p. 3379). The weight is `exp(ln w)`, so it is at least 1. `sc_place::weights::MomentumWeights` holds `v` and `ln w`; `momentum` is the velocity update and `criticality` is Eq. 8. A net with no constrained path has the slack infinity and the criticality 0.

**The preconditioner.** With weights, the wirelength term of the diagonal of the Hessian is the sum of the weights of the nets of an object instead of their number (DP4-22 Eqs. 13 to 15, p. 942; DP4-23 Eq. 16, p. 3379). The solver swaps it in whenever it takes new weights (`incident_weight`, one count per net however many pins the object has on it, no net of one pin, as `|E_i|` of ePlace15 Eq. 31). With every weight 1 the numbers are those of the unweighted preconditioner.

**When.** The papers evaluate timing and update the weights "every 15 iterations after the 500th iteration of the global placement", when the cells "roughly even out by density forces" (DP4-22 section IV-B, p. 943; DP4-23 section V-B, p. 3383), with `alpha = 0.5` (DP4-23 p. 3383). These are `place.timing.start_iter` (500), `place.timing.interval` (15) and `place.timing.alpha` (0.5), with literature provenance. The paper counts iterations of DREAMPlace, which runs about 1000. A design that converges before `start_iter` is never timed: `PLC0803` says so and the run equals one with the knob off. Iterations count from 1 in each phase of a mixed-size run, which weights in mGP and cGP.

**The solver.** `NetWeigher` is called before the first gradient (`iter` 0) and at each iteration its `due(iter)` accepts; between calls the solver keeps the last weights. The preconditioned gradient and the wirelength use the same weights, so a run is a function of the weights.

**The timer.** `sc-app` `place/timing_weights.rs` builds one `Timer` with `Timer::with_source` before any work, on a `PlacedSource`: the netlist source, with pin locations read from a `PositionBuf` that the weigher fills. At a due iteration the weigher writes the positions of the solver, rounded to DBU, plus the pin offsets of the model (rounded down to a DBU as the netlist source does, tested against it), then calls `Timer::locations_changed` and `Timer::update`, and reads `pin_slack_all` and `wns_tns` (setup, scenario 0). The buffer is written only between timer calls. `locations_changed` marks every net, so an update re-evaluates every wire and propagates everything it reaches; it saves the graph build, the constraint resolution and the library packing, not the propagation. The timer uses the Steiner wire model whatever `timing.wire` says: with no wire model the slacks do not depend on the positions. `timing.delay_calc` and the other `timing.*` and `wire.*` knobs apply and are in the step hash. The paper builds an RC tree from a FLUTE tree and uses Elmore delay with a pi model (DP4-22 section III-A and III-B, pp. 941-942); the timer's Steiner trees and effective capacitance take the place of that.

**Where this reads the paper, and where it is ours.**

- The slack of a net is the minimum of the slacks of its pins. Every path through a sink of a net passes its driver, so this is the slack at the driver.
- Eq. 9 uses the velocity `v^(m)` and Eq. 11 builds `v^(m+1)` from the criticality of iteration `m`, so a literal reading applies the criticality of a timing iteration one update late, and the first update (`w~(0) = c~(0)`, Eq. 10 as printed) uses the first criticality as the velocity. Here the first update takes `v = c` of the first timing iteration and every later one takes `v = alpha v + (1 - alpha) c` of its own iteration, then `ln w += v`. A net at criticality 1 has the weight 2, 4, 8, ... at the first updates (`weights_follow_the_log_velocity`).
- When `s_wns >= 0` the weights are not frozen: Eq. 8 gives criticality 0, so the velocity decays by `alpha` per update and the log weight keeps rising by that tail, as Eq. 11 says; DP4-23 p. 3378 says the weights "remain unchanged". A run starts with every weight 1, so a design that meets timing at every update has weight 1 everywhere (`enabled_with_no_violations_matches_off`, bit for bit).
- **The bound `place.timing.weight_max` is ours.** The papers put no bound on a weight ("acceptable as long as no value overflow is reported", DP4-22 p. 942), and a net that stays critical doubles per update. The log weight stops at `ln(weight_max)`, and `place.timing.capped` counts the nets at it. When a few paths violate the bound is never reached and changes nothing (the sweep below: 100, 1000 and no bound give the same bits). When most of the design violates, the weights of most nets run away, the wirelength force swamps the density force and the run does not converge (3000 iterations, worse slack and wirelength than off, table). The default 10 is `proposed`: it is below the runaway on the generated design and above the weights that the few-violations case needs; the pinned design (#16) is to confirm it.

**Determinism.** The weights are a function of timer values, which are bit-identical at any thread count, and of `libm` `exp`, `log` and `log1p`. The solver's sums are fixed trees. `timing_driven_bits_1_8_16` compares the committed positions, the slack series and the HPWL at 1, 8 and 16 threads on a 3000-cell sky130 design.

**Codes.** `PLC0801` (no constraints, error, before any work), `PLC0802` (no constrained endpoint: every weight stays 1, warning), `PLC0803` (global placement ended before the first timing update, warning). Metrics per update, tagged with the iteration: `place.timing.wns`, `place.timing.tns`, `place.timing.weighted` (nets above 1) and `place.timing.capped`.

## Evidence

**What was measured, and what was not.** The pinned design (#16) does not exist yet. The numbers below are on a generated sky130 design, not the pinned one; the measurement on the pinned design waits for #16. They come from `nix develop -c cargo nextest run -p sc-app --run-ignored only measure_timing_driven --no-capture` (`crates/sc-app/tests/timing_driven.rs`; the variables `SC_TD_CELLS`, `SC_TD_PERIOD` and `SC_TD_CONFIGS` set the size, the clock and the knobs), run on the commit of this change on top of `73ba200d`. Run times are not recorded (the machine was shared).

*Design.* `sky130_fd_sc_hd`, corner `tt_025C_1v80` (`SC_SKY130_HD`). A generated netlist (seed 20261027) of N cells: one in ten `dfxtp_1`, the rest `inv_1`, `buf_1`, `nand2_1`, `nor2_1`, `and2_1`, `xor2_1` and `a21oi_1` in 20 levels between the flops. A gate reads a net of the level before, 70 % of the time near its own relative place (give or take 8) and otherwise any; 200 input ports, 50 output ports, one clock. Constraints: clock period P with 50 % duty, input delay 100 ps, input transition 30 ps, output delay 150 ps, output load 10 fF. Floorplan: `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`. Flow: `place.global` (`init = center`), `place.legalize` (`scope = all`), `place.detailed` (defaults). WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner` and `timing.delay_calc = estimate`; HPWL is the one `place.detailed` reports. The netlist is random, so it is a stress for the code and not a statement about real designs. Where it is not said, `start_iter` is 100 (the default 500 is past the end of these runs), `interval` 15, `alpha` 0.5 and `weight_max` 10.

*Few violating paths (P = 4800 ps).* 6000 cells; off: WNS -400.5 ps, TNS -20 024 ps, HPWL 144 575 942 DBU, 457 iterations. A positive change of WNS or TNS is an improvement.

| Setting | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| `weight_max` 2 | 24 | 454 | +57.0 % | +72.2 % | +0.79 % |
| `weight_max` 3 | 24 | 459 | +68.8 % | +91.1 % | +0.95 % |
| `weight_max` 5 | 24 | 457 | +88.8 % | +97.7 % | +1.20 % |
| `weight_max` 10 (default) | 25 | 473 | +77.4 % | +94.9 % | +2.52 % |
| `weight_max` 30 | 26 | 477 | +61.2 % | +92.2 % | +3.34 % |
| `weight_max` 100, 1000 and no bound | 26 | 480 | +66.6 % | +94.5 % | +3.48 % |
| `alpha` 0.2 | 25 | 466 | +85.9 % | +96.4 % | +2.10 % |
| `alpha` 0.8 | 26 | 480 | +69.6 % | +91.8 % | +3.39 % |
| `interval` 5 | 75 | 471 | +84.9 % | +97.7 % | +2.67 % |
| `start_iter` 50 | 29 | 473 | +83.4 % | +96.0 % | +2.19 % |
| `start_iter` 200 | 19 | 473 | +81.1 % | +91.5 % | +2.83 % |
| `start_iter` 300 | 12 | 472 | +60.7 % | +93.4 % | +3.21 % |

Other sizes at the default knobs, P chosen so that a few paths violate:

| Cells | P (ps) | Off: WNS, TNS, HPWL | On: WNS, TNS, HPWL | WNS | TNS | HPWL |
|---|---|---|---|---|---|---|
| 3000 | 4800 | -459.2 ps, -11 933 ps, 53 637 762 | -258.5 ps, -1567 ps, 55 933 680 | +43.7 % | +86.9 % | +4.28 % |
| 6000 | 4800 | -400.5 ps, -20 024 ps, 144 575 942 | -90.4 ps, -1020 ps, 148 213 618 | +77.4 % | +94.9 % | +2.52 % |
| 12 000 | 5600 | -209.4 ps, -1769 ps, 377 464 792 | -3.9 ps, -11.5 ps, 378 035 352 | +98.1 % | +99.4 % | +0.15 % |

With P = 6000 ps the 12 000-cell design meets timing (WNS +190.6 ps) and the run with the knob on gives the same HPWL and the same slacks as off.

*Most paths violate.* Where the clock is so tight that most endpoints fail, the weights of most nets reach the bound and the run slows down: 6000 cells at P = 4000 ps, off: WNS -1200.5 ps, TNS -456 298 ps, HPWL 144 575 942, 457 iterations; on (default knobs): WNS -1387.3 ps (-15.6 %), TNS -544 146 ps (-19.3 %), HPWL 193 207 908 (+33.64 %), 1543 iterations. 12 000 cells at P = 4800 ps (WNS -1009.4 ps off, TNS -436 382 ps, 1441 iterations): on gives WNS -764.4 ps (+24.3 %), TNS -283 640 ps (+35.0 %), HPWL +23.10 %, 3000 iterations (the limit). 3000 cells at P = 4000 ps, off WNS -1259.2 ps, TNS -241 970 ps, HPWL 53 637 762, 266 iterations:

| `weight_max` | Updates | Iterations | WNS | TNS | HPWL |
|---|---|---|---|---|---|
| 3 | 14 | 299 | +3.0 % | +2.8 % | +1.97 % |
| 10 (default) | 17 | 348 | +7.4 % | +7.1 % | +6.19 % |
| 100 | 24 | 457 | +10.2 % | +9.1 % | +12.13 % |
| 1000 | 31 | 558 | +7.8 % | +6.4 % | +16.95 % |
| no bound | 194 | 3000 (limit) | -7.4 % | -35.1 % | +117.57 % |

*Preconditioner.* The same run (6000 cells, P = 4800 ps) with the number of nets in place of the sum of their weights in the preconditioner: at `weight_max` 10, WNS +80.5 %, TNS +96.4 %, HPWL +2.66 %, 462 iterations (the weighted one: +77.4 %, +94.9 %, +2.52 %, 473); at `weight_max` 1000, WNS +68.6 %, TNS +85.7 %, HPWL +6.50 %, 514 iterations (the weighted one: +66.6 %, +94.5 %, +3.48 %, 480). The weighted sum is neutral for small weights and keeps the large ones from costing wirelength, which is the reason the paper gives for it (DP4-22 section III-D, p. 942).

What this shows: with few violating paths the scheme closes most of the violation for 0.2 % to 4 % more wirelength, the papers' values of `alpha` and `interval` are as good as any other tried, and the bound is not reached from 100 up. With most of the design violating the weights say that everything is critical, and the gain shrinks or turns into a loss; the bound keeps the unbounded case (-35 % TNS, +118 % HPWL, no convergence) from happening. One design family and one seed: differences of a few percent between rows are not distinguishable. The paper reports 46.83 % TNS and 30.27 % WNS improvement on ICCAD 2015 designs against DREAMPlace (DP4-22 Table II, p. 944), for about 5 times the run time (p. 944); this is not a reproduction of that.

## Revisit when

- The pinned design (#16) exists: measure WNS, TNS and HPWL with the knob off and on there, set `weight_max` (and `start_iter` for its iteration count) from it, and rewrite the table.
- A full flow has a better source for the iteration to start at than the paper's count (the overflow at which the cells are even enough).
- The detailed placement of DP4-23 (Lagrangian refinement, section IV) is wanted.
- The timer gets a cheaper update for a bulk move than `locations_changed` plus a full propagation.
