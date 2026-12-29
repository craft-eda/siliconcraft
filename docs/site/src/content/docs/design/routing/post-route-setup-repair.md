---
title: Post-route setup repair
description: route.repair_setup, the rounds of setup repair, ECO routing and extraction on the routed design, the rule that keeps a round, and the measurements.
---

## Decision

Routing adds wire delay that placement timing did not see, so setup slack is lost after `route.detailed`. `route.repair_setup` wins part of it back on the routed design. It is part of the flow, after the extraction of the routed design and before the antenna repair, and on by default in the corpus flow.

It is a command of its own and not a stage `routed` of `optimize`. The setup repair lives in `sc-cmd-timing` (layer 4) and the ECO routing and extraction live in `sc-app` (the route commands, layer 5), and a layer 4 crate cannot call a layer 5 command. The command in `sc-app` calls the repair through one function of `sc-cmd-timing` (`run_setup_final`: `optimize` at the stage `final`, the phase `setup`, `legalize_changed`), so there is one setup search and the knobs of `optimize` apply. It shares the ECO step (`route_eco_step`), the extraction command and the mark of the database with `route.repair_antennas`.

Decisions are made on extracted wires. Inside a round the repair judges its own moves with the estimate for the changed nets and the stored extraction for the others, as `optimize` does after any extraction; the round is judged after `route.eco` and `route.extract`.

## Rounds and the rule that keeps one

A round runs under a mark of the database: setup repair (the changed cells go to free sites), `route.eco` with the number of rule violations of the state the round started from as the bound, `route.extract`, then the timer on the extracted wires. The round is kept when, in this order:

1. no net is open and the rule violations are no more than at the start of the round;
2. hold is no worse than at the start of the step in the sense below;
3. the worst setup slack is higher, or equal and the total negative slack is higher.

A round that fails the rule is taken back with the mark and ends the step; the result is the state of the last kept round, or the start. The step also ends when setup is met, when a round changes no cell, or at `max_rounds` (3 in the corpus flow). A design that meets setup at the start is timed once and nothing else runs. Only the saved state of the round and the current one exist at any time (one mark).

The hold rule has no tolerance. A start with the worst hold slack at or above 0 must stay at or above 0, so a design with clean hold never ends with a hold violation. A start below 0 must not get worse, in its worst hold slack and in its total negative hold slack (both come from the one timer read that gives the setup figures). The floor is that of the start of the step, not that of the last kept round.

A non-improving round ends the step. In three of the six runs of the gate below the last round was worse than the one before it in the worst setup slack and was taken back (ibex.minimal at 7960 ps: -212.6 ps after round 2 against -183.8 ps after round 1; ibex.minimal at 8000 ps: -167.2 ps after round 3 against -91.7 ps after round 2; cv32e40p.default at 8000 ps: -106.2 ps after round 2 against -75.7 ps after round 1). Rounds after a taken-back round are not run, so the data do not say whether one would have gained.

## Evidence

The gate is the corpus flow (`bench corpus pnr --kit sky130`, 4 threads, `run.self_check` on) on the sky130 designs below, one run per row. "Routing-free" is the worst setup slack after `timing_hold`, before routing. "Before" is `timing_pre_antenna`, the routed and extracted design before the step. "After" is `timing_route`, after the step and the antenna repair. Slack in ps, TNS in ns, "fail" is the number of endpoints with a negative setup slack, "share" is the part of the routing loss (routing-free less before) that the step wins back (after less before). Hold stays at or above 111 ps in every row.

Six tight points, each with the rounds (K: kept, B: taken back) and the worst setup slack after each:

| design, period (ps) | routing-free WNS | before WNS / TNS / fail | rounds | after WNS / TNS / fail | share |
| --- | --- | --- | --- | --- | --- |
| ibex.minimal 7960 | -45.9 | -264.1 / -24.5 / 417 | -183.8 K, -212.6 B | -190.4 / -12.5 / 293 | 34 % |
| ibex.minimal 8000 | -37.9 | -179.6 / -21.9 / 488 | -114.1 K, -91.7 K, -167.2 B | -91.8 / -5.2 / 169 | 62 % |
| ibex.minimal 8040 | -24.4 | -175.2 / -38.3 / 638 | -79.8 K, -76.0 K, -71.4 K | -71.3 / -0.5 / 50 | 69 % |
| cv32e40p.default 7960 | -15.2 | -114.2 / -2.3 / 55 | -64.9 K, -8.4 K, -2.3 K | -3.6 / -0.0 / 2 | 112 % |
| cv32e40p.default 8000 | -44.2 | -195.6 / -3.8 / 62 | -75.7 K, -106.2 B | -75.7 / -0.4 / 20 | 79 % |
| cv32e40p.default 8040 | +1.1 | -296.8 / -5.5 / 104 | -23.4 K, +5.3 K | +4.8 / 0.0 / 0 | 101 % |

The median share is 74 %, and 5 of 6 points are at 50 % or more. No point ends below its slack before the step, in WNS or in TNS. The failing endpoints and the worst hold slack after each round are in the run record; the worst hold slack falls by at most 5.2 ps from its value before the step in any round (ibex.minimal at 8040 ps, round 3), and the total negative hold slack is 0 in all six runs.

Area and cost of the step against the detailed routing (CPU in s, wall in s, peak memory in MiB):

| design, period (ps) | cell area before, after (um2) | `setup_repair` CPU / wall / memory | `droute` CPU / wall / memory |
| --- | --- | --- | --- |
| ibex.minimal 7960 | 127004.31, 127902.67 (+0.71 %) | 883.1 / 295.6 / 1653 | 670.7 / 192.4 / 1050 |
| ibex.minimal 8000 | 132594.67, 134072.34 (+1.11 %) | 608.1 / 222.4 / 1948 | 716.7 / 204.4 / 1383 |
| ibex.minimal 8040 | 128858.59, 129914.60 (+0.82 %) | 442.8 / 134.3 / 1310 | 681.4 / 186.7 / 988 |
| cv32e40p.default 7960 | 168113.73, 168550.40 (+0.26 %) | 155.7 / 48.0 / 1844 | 488.1 / 130.3 / 1048 |
| cv32e40p.default 8000 | 170214.50, 170440.97 (+0.13 %) | 178.5 / 53.0 / 1288 | 564.4 / 159.0 / 1416 |
| cv32e40p.default 8040 | 167284.19, 167364.27 (+0.05 %) | 107.5 / 32.3 / 1167 | 521.9 / 137.0 / 1005 |

At the corpus period of each design (`sky130_period_ps`):

| design, period (ps) | routing-free WNS | before WNS / TNS / fail | rounds | after WNS | `setup_repair` CPU / wall / memory | `droute` CPU / wall / memory |
| --- | --- | --- | --- | --- | --- | --- |
| ibex.minimal 13000 | +3.2 | -471.5 / -3.6 / 37 | +7.6 K | +3.8 | 51.2 / 18.2 / 1649 | 804.4 / 237.8 / 1284 |
| cv32e40p.default 14000 | +479.4 | +358.1 / 0.0 / 0 | none | +349.7 | 1.5 / 0.8 / 277 | 582.2 / 154.9 / 1000 |
| spi_host.default 11000 | +92.6 | +198.2 / 0.0 / 0 | none | +198.3 | 0.9 / 0.5 / 235 | 251.0 / 67.8 / 790 |
| serial_link.default 4800 | +9.3 | +154.1 / 0.0 / 0 | none | +154.2 | 0.6 / 0.4 / 204 | 161.0 / 43.0 / 609 |
| cvfpu.fp32_fma 28000 | +93.8 | +650.7 / 0.0 / 0 | none | +650.7 | 0.7 / 0.5 / 181 | 87.8 / 25.5 / 633 |

The four designs that meet setup at the start run no round: the cell area is the same before and after, and the step costs one timing update (0.6 to 1.5 s CPU). The change of their slack from before to after (cv32e40p.default -8.4 ps) is that of the antenna repair, which runs after the step. spi_host.default has a hold violation before routing (-630.6 ps routing-free, -587.2 ps before the step, 12 failing hold endpoints at the end); the step runs no round on it, and the antenna repair moves its worst hold slack by -1.1 ps.

In all 11 runs the final routing has 0 rule violations, 0 open nets and 0 antenna violations, read from the output of the detailed routing, the antenna repair (rule violations and open nets of its last round) and the antenna check.

### Comparison with a setup margin before routing

Final setup WNS in ps from runs made before the gate, from the state after `route.detailed`. "Margin" is a setup margin in `timing_cts` (the way to ask for more slack before routing).

| design, period | nothing | margin 100 ps | margin 200 ps | repair, 3 rounds |
| --- | --- | --- | --- | --- |
| ibex.minimal 7960 | -242 | -163 | -178 | -89 |
| ibex.minimal 8000 | -432 | -343 | -376 | -272 |
| ibex.minimal 8040 | -112 | -268 | -201 | -55 |
| cv32e40p.default 7960 | -245 | -189 | -166 | -116 |
| cv32e40p.default 8000 | -253 | -173 | -92 | -5 |
| cv32e40p.default 8040 | -223 | -131 | -182 | -10 |

A margin does not win reliably (ibex.minimal 8040 gets worse with it); the repair on the routed design wins in all six, so the slack is won back after routing, where the loss is known, and not asked for before it.

## What would change it

- A design where a kept round is followed by a better one after a worse one: the rule would try one more round before it stops.
- A hold loss that routing makes: hold repair after routing is not built; the hold rule only keeps it from falling.
- A flow that routes with a setup-aware router: the lost slack would be smaller and the step would find nothing to do (it then costs one timing update).
