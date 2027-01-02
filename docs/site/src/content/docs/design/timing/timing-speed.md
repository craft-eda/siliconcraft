---
title: Timing speed
---

## Decision

The speed of the timer is measured through its Rust API by `cargo xtask bench timing` on two designs, against four targets, and the numbers that set a knob default are recorded here with their inputs. The measurement is our own; no held source gives targets for a timer. The targets are the speed requirement of the platform specification (section 10), on 16 threads:

| Target | Value |
| --- | --- |
| Full update, `correlate` delay mode with the effective capacitance (Ceff) | at most 8 s |
| One resize, then one lazy slack query (median) | at most 100 us |
| `Timer::evaluate` (median) | at most 10 us |
| Memory per pin per scenario, the database and the packed library excluded | at most 320 bytes |

The memory budget is 320 bytes. `timing.f32` is not registered: it would be registered only if f32 value arrays were measured faster with acceptable error, and the timer stores f64 values.

### Designs

- `ibex.minimal`, a corpus variant: the netlist of the ORFS Yosys synthesis stage (`pnr::synth_run`), placed in process by the commands of `bench/flows/timing-correlate.toml`. It has 14 789 cells and 116 079 pins and ports. The pinned table below is measured on it; the sweeps further down were measured on the former pinned design `ibex-small` (14 019 cells, 109 746 pins and ports) and are not repeated.
- `synth-1m`, a generated netlist of 1 000 000 cells (2 870 683 pins and ports). The platform has no 1M-instance design in a performance set: the largest generator the repository has is the one of this command (`xtask-stack/src/timing/design.rs`), so the trace is built on it. It makes a layered random netlist of sky130 cells: one cell in ten a flop on one clock, the others gates in 20 levels, each gate reading nets of the level before it at indices near its own (a few from lower levels), cells placed on a raster that covers the die at each level, 200 input ports and 100 output ports, a clock period of 2400 ps. `synth-<n>k` makes a smaller one. The seed is 20261025.

### Method

- A release build: `cargo xtask bench timing` runs `cargo run --release -p xtask-stack -- bench timing` with the same arguments when it was built with debug assertions, and ends with its exit code. 16 threads (`--threads`), delay mode `correlate` with Steiner wires unless the line says otherwise, `timing.grain` at its default.
- Each time is the best of `--repeat` runs: a full update is timed on one timer repeatedly; a trace replay is undone and run again, and the best of the medians counts. The load average is read before and after each design and printed with its numbers. The machine is shared and its load was between 15 and 80 on 16 cores during the runs below, so a time is an upper bound on what a quiet machine gives, and two runs of one setting differ by a factor of up to 4 (the full update of the 200 000 cell netlist took 1.0 s and 3.8 s at grain 4 in two runs).
- Bytes per pin are the live bytes of the counting allocator of `craft-alloc-probe` (`Live`) after a first timer built and updated in full (the FLUTE tables are static and are loaded by that first timer) minus before, less the packed library, divided by the pins and ports of the design. The packed library (`PackedLib`, the timing data of the library set in flat arrays) comes from the library set, not the design, and is the same for every design of the set, so it is not per-pin state; it is reported as its own row, measured as the allocator delta around one build. "Timer memory" in the output is the whole live delta with the library included.
- After each replay the incremental timer must give the worst slack and the total negative slack of a fresh timer bit for bit, or the command fails.

### Trace format

A trace is JSON lines, one object per step: an edit of the design and one query of the timer after it, in the style of the operations of the TAU 2015 contest [@tau15]. The format is our own.

```text
{"edit":{"resize":{"inst":"g17","to":"sky130_fd_sc_hd__nand2_2"}},"query":{"slack":"f9/D"}}
{"edit":{"insert_buffer":{"pin":"g5/A","cell":"sky130_fd_sc_hd__buf_2","name":"tbuf0","at":[1000,2000]}},"query":{"slack":"f3/D"}}
{"edit":{"remove_buffer":{"inst":"tbuf0"}},"query":{"slack":"f3/D"}}
{"edit":{"move":{"inst":"g3","at":[500,700]}},"query":{"slack":"out4"}}
```

Names are flat names (`inst`, `inst/pin`, port); positions are database units; unknown fields and operations are errors. `--trace gen --seed S --steps N` generates a trace from a design: the instance of each step comes from the seed (a combinational instance), and the pin of the query is the end of a random walk from it along its fan-out cone to a register pin, so the query asks about something the edit can change. The mix is 60 percent resizes within the cell family, 15 percent moves (up to 40 um), 20 percent buffer insertions in front of a gate input and the rest removals of a buffer an earlier step inserted. The same design, seed and step count give the same bytes. `--trace FILE` replays a file, `--write-trace FILE` saves the generated one.

A step is committed to the database as one change, then `Timer::sync`, then one `Timer::slack` of the queried pin: the median of the steps that resize is "resize then one lazy slack". A second replay calls `Timer::update` and times `Timer::evaluate` of each resize before it commits it, then reads `Timer::cone_stats`. A third runs a fresh timer and a full update after each of the first three steps.

## Evidence

### Targets

Measured at 16 threads in `correlate` mode, `--repeat` 3 (`ibex.minimal`, 1000 steps, load average 5.8 before and 7.7 after; `synth-1m`, 300 steps, 47.1 before and 64.8 after). The load was high, so the times are upper bounds. The timer, the parasitics estimator and the placement view are three stores with cursors; an edit is committed to the database, then `Timer::sync` brings the estimator and the timer up to date.

| Target | `ibex.minimal` | met | `synth-1m` | met |
| --- | --- | --- | --- | --- |
| Full update, `correlate` (target 8 s) | 0.217 s | yes | 7.687 s | yes |
| Resize then one lazy slack, median | 2144 us | no | 3808 us | no |
| `Timer::evaluate`, median | 2097 us | no | 7211 us | no |
| Bytes per pin (timer and estimator, library excluded) | 238.1 | yes | 369.7 | no |
| Packed library (fixed, reported apart) | 35.14 MB | | 35.14 MB | |

The same build at a load of 18 to 22 gave a full update of 0.169 s on `ibex-small` (former design) and 5.90 s on `synth-1m`, so the full update target has about 30 percent headroom there. The numbers are pinned in `bench/reference/timing-speed.toml` with the load average of the run. A time above its pinned value times 2, or bytes per pin above 1.02 times, fails `cargo xtask bench timing`, and so does a target missed that the design does not list under `known_misses`; both factors are `proposed`, and the time factor is wide because of the load. The regression check runs in `cargo xtask bench timing` only, and only for the generated trace of the default seed at 16 threads with the default knobs; any other run (a trace file, given steps, another seed, `--set`, `--sweep`, other threads) prints that the reference was not checked. The benchmark job of the continuous integration does not exist, so no job runs it. The load decides the time: a run of the same build at a load of 22 to 23 gave 2.0 s for the full update of `ibex-small`, thirteen times the run above, so the numbers here are the ones taken at load below `4 + threads`.

### Cost of an edit against a full update

One edit is committed to the database, then `Timer::sync`, then one lazy `Timer::slack`. The sync alone is the work of marking the changed nets, asking the estimator for their wire models and finding the dirty frontier. Medians over the steps that resize; "full update per edit" is the time of a fresh timer and a full update after the same step, measured on the first three steps. Each row lists the load average before and after the design.

| Threads | Design | Load | Edit, sync and slack (us) | Sync alone (us) | Full update per edit | Ratio |
| --- | --- | --- | --- | --- | --- | --- |
| 16 | `ibex-small` | 9.7, 10.4 | 2268 | 67.7 | 0.168 s | 74 |
| 16 | `synth-1m` | 9.6, 19.8 | 1213 | 49.5 | 5.37 s | 4400 |
| 1 | `ibex-small` | 5.1, 10.3 | 3484 | 59.6 | 1.30 s | 373 |
| 1 | `synth-1m` | 10.3, 6.2 | 1445 | 43.3 | 48.8 s | 33800 |

The sync is 2 to 4 percent of the edit at both thread counts and is independent of the design size (43 to 68 us from 110 000 to 2.9 million pins). The rest is the lazy propagation (437 vertices forward and 86 backward on `ibex-small`, 135 forward on `synth-1m`) and the wire models of the nets of the changed cell. The edit cost does not grow with the design: `synth-1m` has 26 times the pins of `ibex-small` and a cheaper edit, so the cost follows the cone of the edit. At 16 threads a topology edit costs 1.5 ms (insertion) and 2.8 ms (removal) on `ibex-small`, 2.8 ms and 42 ms on `synth-1m`, where the removal is the slowest step of the trace.

Full updates in `correlate` mode at one thread (load 18 to 22): `ibex-small` 0.652 s and `synth-1m` 36.2 s. The 16 thread update is 3.9 times faster on `ibex-small` and 6.1 times on `synth-1m`.

### Profile of the misses

- **Full update on `synth-1m`.** 5.90 s in `correlate` mode at a load of 18 to 22 for 2.87 million pins, 2.1 us per pin; `ibex-small` takes 1.5 us per pin. The cost is linear in the pins. Building the timer takes 1.1 s at that load (0.048 s on `ibex-small`).
- **Resize then one lazy slack.** See the table above: the sync is not the cost; the lazy propagation and the wire model are. A resize alone costs about 1.1 ms against 100 us.
- **`Timer::evaluate`.** 1.5 to 2.2 ms at 16 threads; the cones agree with the commits on every endpoint they reached (1839 compared on `ibex-small`, 543 on `synth-1m`, 0 disagreed), so the cost is the size of the cone and the work per vertex, not a failed cut. The work per vertex is 18 to 22 us on `ibex-small`, 77 percent of it in the effective capacitance solve and the sink waveform. Three changes leave every bit as it was (the digest of all answers of the `--evaluate-only` run is equal before and after: `b7b0e40c52a11bed` on `ibex-small`, 300 steps, and `7b1f97f0ea95d6e0` on `synth-1m`, 60 steps): the Newton solve of the ramp stops at a bit fixed point or a 2-cycle of its step (a step is a function of its input, so the later steps repeat the bits); a vertex of the cone that is no seed and whose fan-in slews kept their bits reads the stored delays, as the commit does; the walk keeps its buffers between calls. Measured with `cargo xtask bench timing --evaluate-only 3 --steps 300` on `ibex-small`, 1 thread, 600 calls, back to back at a load average of 21 to 27 (two rounds): the median call fell from 5.4 and 4.8 ms to 2.4 and 2.6 ms, the mean from 38.7 and 36.0 ms to 6.7 and 8.0 ms (the large cones gain most), the fastest call from 171 to 134 us. On `synth-1m`, 8 threads, 99 calls at a load of 35 to 41, the median fell from 4.6 ms to 2.0 ms. Each change measured on its own at a load of 32 to 48 (medians, so only the order is firm): the solve stop took `ibex-small` (1 thread) from 10.6 to 9.4 ms and `synth-1m` (8 threads) from 4.6 to 3.8 ms; the stored delays took them to 5.2 and 3.1 ms; the three together to 3.5 and 2.0 ms; the buffers alone were inside the noise (3.1 to 3.5 ms and 2.8 to 2.0 ms). The target of 10 us stays out of reach for an exact cone: it needs 0.05 to 0.2 us per vertex.
- **Memory.** 238.1 bytes per pin on `ibex.minimal` and 369.7 on `synth-1m`, the timer and its estimator with the database and the packed library excluded: the graph, the value arrays with their tag slots, the per-net wire models and the arc delays. The packed library is 35.14 MB for the sky130 set, the same in every design, so it is 320 bytes per pin on `ibex-small` and 12 on `synth-1m` if it were counted. The target of 320 is met on `ibex-small` and missed by 16 percent on `synth-1m`. On pulp_c910 (10,285,796 pins, 11,572,244 vertices, 4,922,817 tag slots, `estimate` without wires, loaded from a flat checkpoint) the timer holds 205 bytes per pin after the full update and peaks at 214 during it: slews 36, arc delays 24, arrival and required times 15 each, the slot offsets 9, the per-vertex counts of the notes 10, tag slots 2, the rest the graph, the resolved constraints and the loads. The build peaks at 184 bytes per pin above the database. The update peak is 9 bytes per pin above the arrays it leaves and is the same with pieces of 65,536 and 8,192 vertices, so the buffer of the largest level at its barrier (5,463,623 vertices: a slot count per vertex and a tag per new slot) is not the peak.

### The timer in the stage `buffer` repair rounds

The stage `buffer` keeps one placement, one estimator and one timer for the whole command; each repair round syncs the timer and runs `design_rules`, which runs the forward frontier to the end and then one pass over every net. On the sky130 `snitch_cluster.minimal` after `uniquify` (replay of the `buffer` step from the `drc_before` checkpoint, release build, 1 thread, load average 3.6 before and 8.1 after), seconds per round:

| Round | `sync` | `design_rules` | Vertices computed forward | Nets rebuilt |
| --- | --- | --- | --- | --- |
| 1 | 29.1 | 54.2 | 2,962,891 | 105,626 |
| 2 | 8.7 | 70.8 | 3,335,110 | 47,443 |
| 3 | 4.5 | 56.6 | 2,515,637 | 5,391 |
| 4 | 0.8 | 19.3 | 868,245 | 604 |
| 5 | 0.1 | 0.9 | 19,542 | 18 |

The build of the first timer takes 90.8 s. `design_rules` is 80 percent of the timer work of the rounds (202 against 43 s) and it follows the vertices computed (22 us per vertex in round 4), so it is the forward propagation of the slews that the buffers changed. The pass over the nets costs the same in every round and is bounded by round 5, which does both for 19,542 vertices in 0.9 s: at most 0.9 s a round, 4.5 s of the 202 s. A report kept per net would save that, not the propagation, and does not change the sync.

### `timing.grain`

Release build, edit trace and full updates, two runs per setting in opposite orders; the lazy resize median (us) and the full update (s), each the best of the two orders.

| grain | `ibex-small` resize | `ibex-small` full | 200k resize | 200k full | `synth-1m` resize | `synth-1m` full |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1578 | 0.129 | 838 | 0.98 | 1062 | 4.72 |
| 2 | 2077 | 0.150 | | | | |
| 4 | 3635 | 0.152 | 1231 | 1.03 | 1309 | 4.41 |
| 8 | 2728 | 0.147 | | | | |
| 16 | | | 1585 | 1.08 | | |

The default stays 4, `measured` on the weight updates of timing-driven placement, which are full updates. A grain of 1 makes the lazy update faster by 19 to 57 percent on the three designs in both orders and the full update the same within the noise on `ibex-small` and the 200 000 cell netlist, and 7 percent slower on `synth-1m` (4.72 s against 4.41 s; the other pair, at load 36 to 45, gave 15.1 s against 12.1 s). The two uses disagree, so no value is changed here.

### `timing.level_spare` and `timing.overflow_rebuild`

`level_spare`: `ibex-small`, 1000 steps (200 buffer insertions, about 50 removals), best of 3 replays, each setting run in two opposite orders, with a timer that built itself again when the overflow passed `overflow_rebuild` 0.01 (3 syncs at every setting). A median cannot show the cost that a few steps pay, so the table gives the total time of the replay (commits, syncs and queries of all steps; the mean per step is the total divided by 1000). Load average 17 to 99.

| `level_spare` | total, ascending run (ms) | total, descending run (ms) |
| --- | --- | --- |
| 0 | 8279 | 7879 |
| 0.0625 | 13252 | 8460 |
| 0.125 | 6811 | 7784 |
| 0.25 | 8863 | 7515 |

The totals do not tell the spare fraction apart: the two runs of one setting differ by up to 60 percent, more than the settings differ. `level_spare` stays `proposed`.

`overflow_rebuild`: `synth-200k` (574 318 pins), 1000 steps of the generated trace (233 topology edits), one replay per setting in ascending order, release build, 16 threads, the timer that renumbers in place past the bound. No sync built the timer again at any setting. Load average 9.0 to 12.9.

| `overflow_rebuild` | total (ms) | insertion, median (us) | removal, median (us) |
| --- | --- | --- | --- |
| 0.001 | 6614 | 4319 | 14322 |
| 0.01 | 2986 | 1957 | 9712 |
| 0.2 | 2382 | 2271 | 10316 |

At 0.001 the syncs renumber often, and a renumbering passes the whole layout, more than an edit costs, so the total is twice that of 0.01 (the bench does not print the count of renumberings). Between 0.01 and 0.2 the totals differ by 25 percent in one run each, less than the two runs of one setting differed in the `level_spare` measurement, so the trace does not show what carrying a larger overflow costs the passes. `overflow_rebuild` stays `proposed` at 0.01 for that reason.

### `timing.cone_limit`

255 resizes of `ibex-small` (400 steps) and of the 200 000 cell netlist, each evaluated, then committed; "truncated" counts the evaluations cut at the limit, "disagreed" the compared endpoints of the cones that differ from the commit in some bit.

| limit | `ibex-small` truncated | median (us) | 200k truncated | median (us) |
| --- | --- | --- | --- | --- |
| 100 | 150 (59 %) | 1814 | | |
| 500 | 49 (19 %) | 2502 | 7 (2.7 %) | 1240 |
| 2000 | 24 (9.4 %) | 2738 | 1 (0.4 %) | 1326 |
| 10000 | 3 (1.2 %) | 2583 | 0 | 1623 |
| 50000 | | | 0 | 1972 |

No cone disagreed with its commit on the endpoints it reached (762 compared on `ibex-small`, 765 on the 200 000 cell netlist, 3065 in the 1000 step trace). The median does not follow the limit on `ibex-small`; on the 200 000 cell netlist the runs were at a load of 36 to 83 and the medians rise with it. The default is 10 000: the share of truncated answers is 1.2 percent on a real design.

### `CHANGE_LOG_LEN`

`ibex-small`, load average 51.0, a fresh timer and full update 0.216 s. Batches of resizes and moves, one commit each, are synced and read in full (the best of two); a batch is as many epochs as the timer is behind.

| epochs behind | incremental (s) | against a new timer |
| --- | --- | --- |
| 1 | 0.0015 | 0.01 |
| 4 | 0.0080 | 0.04 |
| 16 | 0.0917 | 0.42 |
| 64 | 0.0830 | 0.38 |
| 128 | 0.1121 | 0.52 |
| 256 | 0.1356 | 0.63 |
| 384 | 0.1568 | 0.73 |
| 512 | 0.2270 | 1.05 |
| 768 | 0.2019 | 0.94 |

The column is not monotonic at this load (16 epochs 0.42, 64 epochs 0.38; 768 epochs 0.94, 512 epochs 1.05), so the crossover lies between about 384 and 768 epochs, and 512 is a round value inside that range. The log keeps 512 epochs (`CHANGE_LOG_LEN`), at most as many as the undo limit. A reader further back gets `None` and rebuilds, which costs about the same.

### `timing.f32`

The value arrays are `f64`. Storing them as `f32` was measured by rounding every stored arrival, required time, slew and arc delay to `f32` (the arithmetic between stays `f64`) and comparing with `f64`. The rule to adopt it: on pulp_c910, ibex.minimal and cva6 the largest slack difference is below 0.1 ps, the order of the 1,000 worst endpoints and the critical path are unchanged, and the agreement with OpenSTA is at least as good. It fails, so the arrays stay `f64`:

| Design | Mode, constraints | Setup pin slack, largest difference (ps) | p50 / p99 (ps) | Hold, largest (ps) | 1,000 worst endpoints, positions that differ | Worst endpoint | Mean distance to OpenSTA, f64 / f32 (ps) |
|---|---|---:|---:|---:|---:|---|---|
| ibex.minimal | `correlate`, period 10 000 ns | 6.71 | 0.51 / 3.59 | 0.0007 | 333 | same | 4.895 / 4.969 |
| cva6 | `correlate`, period 10 000 ns | 10.51 | 0.60 / 7.11 | 0.0052 | 12 | same | 205.546 / 205.579 |

The setup error follows the size of the required times: these constraints use clock periods of 10^7 to 10^9 ps, where one unit in the last place of an `f32` is 1 to 64 ps. Hold slacks, which compare arrivals of a few ns, differ by less than 0.006 ps.

## What would change it

- A per-net design-rule report, kept between rounds, would cost the pass over the nets, which is at most 0.9 s of 202 s above; it would be worth building only if the propagation became cheaper than that pass.
- A quiet machine, or the benchmark job, would replace the loaded numbers and let the regression factor be tightened.
- A different performance set (a 1M-instance design that the platform adopts) would replace the generated netlist.
- A grain chosen by the width of the level, or a different default, would follow from the table above.
