---
title: Corners, modes and scenarios
description: One timer for several libraries and constraint sets, and what it costs.
---

## Decision

A design has corners, modes and scenarios, and the timer analyses all scenarios together.

- A **corner** is a library set. The first corner is the reference. The other corners are loaded beside it by `lib.load` and their cells are matched to the first by name: pins and arcs by name (an arc by its pins, kind, sense and `when` condition, with the condition normalised for spaces). A cell that two corners share must have the same pins and arcs, and table values may differ. A cell that a corner lacks is not usable and an instance of it is an error.
- A **mode** is a named set of constraint files, the `mode` of `io.read_sdc`. Files without a mode are in `default`. Modes live in optional checkpoint sections.
- A **scenario** is a corner, a mode and the checks it covers (setup, hold or both). `timing.scenarios` declares them and the database stores them. A change that would leave a scenario without its corner or its mode is refused (`DB0220` for a constraint file, `DB0215` and `DB0216` for a name that is not a corner or a mode). Without a declaration the design has one implicit scenario: the first corner, the one mode, both checks.

A design with one corner and one mode writes the same checkpoint, byte for byte, as before: the corner sections, the mode section and the scenario sections are written only when needed (see the [checkpoint format](/reference/checkpoint-format/)). Optional sections keep the format version.

### The timer

```mermaid
flowchart TD
  g["Timing graph, levels, constraint structure (shared)"] --> s0["Scenario state 0"]
  g --> s1["Scenario state 1"]
  p0["Packed library, corner A"] --> s0
  p1["Packed library, corner B"] --> s1
  s0 --> w["Worst: kept figures of each scenario"]
  s1 --> w
```

One timer holds one graph. The levels and the structure of the constraints (clocks, relations, endpoints, I/O delays) are held once. Each corner has one packed library (`PackedLib`), built in the cell, pin and arc order of the first corner, so numbers of the graph stay valid. Everything that depends on a value is held per scenario in a `ScenarioState`: net loads, arrival and required times, arc delays, tags, clock times, latch state, the kept figures and notes.

- **Full run.** One pass over the levels updates all scenarios: inside each level task the loop over the scenarios runs per vertex, so the levels are the units of parallel work, as with one scenario. Latch rounds run in lockstep and a scenario that has settled leaves the rounds.
- **After an edit.** A sync patches every scenario state (loads, arc delays, renumbering). The incremental passes that follow (forward from the frontier, latch settling, endpoint refresh, backward) run for one scenario after the other, in scenario order, each parallel inside. This part is serial over scenarios. It is allowed because each pass is edit-sized: its cost is in proportion to the edit times the number of scenarios, and it does not grow with the design. Fusing the passes over scenarios would need an environment per scenario in the frontier code; the measurements below do not show a tail that needs it.
- **Readers** take a scenario (`Scenario(i)`). `WORST` is the minimum over the scenarios whose checks cover the side, read from the kept figures of each scenario, so the cost follows the violators and not endpoints times scenarios. WNS is the least of the scenario WNS. TNS is the sum over the endpoints of the smallest slack of each endpoint over the scenarios that cover the check, so an endpoint counts once. Readers that have no minimum (an arrival, a required time, a slew, a path) refuse `WORST`; the commands pick the scenario with the worst slack for a path and name it.
- **Cursor.** Code of one scenario runs with the timer's cursor on that scenario. The cursor is set by a guard that puts it back, on every path including a panic, and the public entries assert that it is at rest.

Output is identical at any thread count. The memory bound: scenarios run inside the level task one after the other, so a piece of a level is the level piece divided by the number of scenarios, and the records of a piece are as many as for one scenario, times the threads. What grows with scenarios is the state of each, plus one packed library for each extra corner.

### Commands

`timing.summary`, `timing.slack`, `timing.paths`, `timing.report`, `timing.clock_latency`, `timing.clock_skew` and `timing.drc` take `scenario`. Without it the figures are the worst and a report adds the figures of each scenario. The optimisers read the worst slack over the scenarios (arrival: the largest, required time: the smallest). Steps that use one scenario say so in a note: DRC repair, clock tree synthesis and the estimates of optimisation (`APP1426`), and the latency of `timing.set_io_latency` for the first corner (`APP1427`).

### Limits

- **One mode per timer** (`TIM0803`). Case analysis disables arcs in the graph, which is shared, so two modes with different constants need different graphs. A scenario list that names two modes is refused. Extension: one mask of disabled arcs per mode over the shared graph.
- **Wire models with a second corner** (`TIM0805`). The steiner wire model, the buffered net model and the gain mode are built from one library and are refused with more than one corner. This limits placed flows with steiner wires, and the correlation to the steps before placement.
- **Single-scenario steps**: those of the note above use scenario 0 and say so.
- **Pins and arcs.** Two corners whose cell has other pins or arcs are refused (`DB0208`).

## Evidence

Inputs: the timer alone, no wire; the corners are sky130 `sky130_fd_sc_hd` libraries.

**Memory** (inverter chain of 5000 cells, all scenarios read, live bytes of a counting allocator; the second corner is the same library under another name):

| scenarios | corners | bytes |
|---|---|---|
| 1 | 1 | 10,976,570 |
| 2 | 1 | 13,201,420 |
| 2 | 2 | 19,128,758 |

The graph is not copied. A second scenario adds 2.2 MB (about 20 percent of the timer): its value arrays, arc delays, loads and tags. A second corner adds one packed library, about 5.9 MB.

**Run time** (the routed reference netlist of Ibex, 39,098 instances, `flow.sdc`; build plus one full update; two scenarios are two corners; best wall of four runs; NAS with 28 cores at a load of 10 to 14, so the numbers are noisy; the runs last 0.1 to 0.3 s and were not compared with `main`; efficiency is CPU time over wall time times threads):

| scenarios | threads | wall s (build, update) | CPU s | efficiency | peak MiB |
|---|---|---|---|---|---|
| 1 | 1 | 0.162 (0.114, 0.048) | 0.170 | 1.05 | 133 |
| 1 | 8 | 0.072 (0.038, 0.034) | 0.310 | 0.54 | 135 |
| 2 | 1 | 0.253 (0.130, 0.123) | 0.240 | 0.95 | 162 |
| 2 | 8 | 0.125 (0.039, 0.085) | 0.410 | 0.41 | 160 |

The update with two scenarios costs about 2.5 times that of one at 1 and at 8 threads, and 8 threads gain about 1.5 times on the update. Peak memory grows by 29 MiB (22 percent). The share of wall time with one thread busy was not sampled. A design of millions of gates is needed for numbers about parallel efficiency.

**Correlation per corner** ([timing correlation](/design/timing/timing-correlation/)): `cargo xtask bench timing-correlate --design serial_link.default --corner ss --corner ff` (the numbers below are for `ibex.minimal` and `serial_link.default`), OpenSTA at `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf`, before placement, with `report_checks -corner` per corner on the OpenSTA side. Each corner is compared by name against its own limit of 1 ps. Two endpoints of `ibex.minimal` are only in OpenSTA (the latch enable and the enable pin of the clock gate), 2482 setup and 2489 hold endpoints per corner are compared on `serial_link.default`; the 8 outputs `slink_o[*]` of the setup check and the hold check at the divider flop are the known divergence of the generated clock launch (listed in `bench/reference/timing.toml`, left out of the maximum). Differences in ps:

| design | corner | check | max | median |
|---|---|---|---|---|
| `ibex.minimal` | ss | setup | 0.0104 | 0.0013 |
| `ibex.minimal` | ss | hold | 0.0165 | 0.0001 |
| `ibex.minimal` | ff | setup | 0.0154 | 0.0003 |
| `ibex.minimal` | ff | hold | 0.4120 | 0.0000 |
| `serial_link.default` | ss | setup | 0.0019 | 0.0003 |
| `serial_link.default` | ss | hold | 0.0006 | 0.0001 |
| `serial_link.default` | ff | setup | 0.0009 | 0.0001 |
| `serial_link.default` | ff | hold | 0.0004 | 0.0000 |

The checks of the timer are tests: each scenario equals a timer of its corner alone (values, arc delays, latch rounds, notes), a sync equals a fresh timer in every scenario, the full run and the incremental run are identical at 1 and 8 threads.

## Extension points

| Point | Today | What keeps it open | What it takes |
|---|---|---|---|
| Several modes in one timer | one mode (`TIM0803`) | graph and scenario states are separate | a mask of disabled arcs per mode |
| Wire models with several corners | refused (`TIM0805`) | the library of a corner is a value of the scenario | a model built per corner library |
| Incremental passes over scenarios | one scenario after the other | per scenario state, frontier per scenario | an environment per scenario in the frontier code |
| Steps with one scenario | scenario 0, with a note | `scenario` param on the commands | a view of the step per scenario, worst taken over them |
| Cells in another order | matched by name | packing by name | none |

## Revisit when

- A design with several modes that differ in case analysis needs them in one run: add the mask per mode.
- A placed flow needs steiner wires with more than one corner: the model per corner.
- A large design shows a tail in the incremental passes of several scenarios: fuse them over scenarios.
- Measurements on a design of millions of gates give a parallel efficiency with two or more scenarios that is far below one scenario: change the split.
