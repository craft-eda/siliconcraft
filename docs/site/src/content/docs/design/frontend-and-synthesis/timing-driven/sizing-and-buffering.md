---
title: Sizing and buffering
description: Buffer trees for high-fanout nets on a trial placement (built), and the design of design-rule repair, gain-based sizing, greedy upsizing and area recovery (not built).
---

`opt.buffer` is built. `opt.size`, the repair of the other design-rule violations and the dynamic program for moderate nets are not; the sections for them state the design the code follows.

## Decision

`opt.buffer` then `opt.size`, both in the crate `sc-opt` (the command in `sc-app`), both committing once. They run on any netlist with a library and constraints.

### What makes timing meaningful

1. Every net within the Liberty and SDC design rules: transition, capacitance and fanout.
2. Every driver within the gain range of its fitted line, so the two delay modes of the timer agree up to the fit error.
3. High-fanout nets as buffer trees.
4. Drivers sized for their load, upsized on violating paths and downsized where slack allows.

### `opt.buffer`

The command needs a uniquified design (`design.uniquify`; `OPT0003` otherwise). It runs the trial placement of `place.trial` itself (the knobs `synth.wire`, `place.global` and `place.mlg`; nothing is committed for it), builds a timer on it with `timing.hfn.mode = off` and `timing.wire = steiner`, and works on each net with at least `timing.hfn.threshold` load terminals. With `opt.buffer.topology = logical` it skips the trial, takes every sink at its driver and sums the pin capacitances (`OPT0015`). With `opt.buffer.mode = drc` it builds nothing (`OPT0014`); mode `full` and critical sinks near the root are not built.

**Left alone, and counted.** Nets of the clock network (`OPT0010`), ideal nets (`OPT0011`), nets with a fixed driver (`OPT0012`), several drivers (`OPT0013`), a three-state driver (`OPT0021`), constant nets (`OPT0022`), nets with a segment in a module that a multiply instantiated block reaches, where the database refuses edits (`OPT0023`), and nets with no driver, a bidirectional terminal or no place in the hierarchy (`OPT0028`).

**Segments.** The netlist is hierarchical, and a new net cannot cross a module boundary without a new port. The tree is therefore built per module segment: the part of the flat net inside one module, joined to the next segment at ports and at the pins of child instances. The segments form a tree rooted at the driver. No port is added or rebound, so every module keeps its interface and the stored hierarchy still writes and reads back. Segments are processed in post-order: the outer ones first, each exposing the load on its port-bound net to its neighbour.

**One level.** In a segment, the Steiner tree of the terminals (`sc-steiner`, the timer's tree parameters) is walked depth first in its defined child order, and the order is cut into clusters. A cluster is the longest run whose stage, a buffer of the largest allowed cell at the centroid, keeps its load, its worst slew and its fanout load within `opt.buffer.limit_share` times the limits. The load goes through the timer's own wire model of a hypothetical net (the pi model of the Steiner tree and its Elmore delays), so wire resistance is the one `timing.drc` sees. Each cluster takes the buffer of least area whose stage meets the same limits with a load of at most `opt.fanout_gain` times its input capacitance (0 takes `map.gain`), placed at the centroid. The next level runs on the buffer inputs. A level must reduce the number of terminals; otherwise the terminals are too far apart for one stage and the segment stops with `OPT0018`.

**The input side.** The root segment ends when the driver's own stage meets the capacitance, fanout and transition limits of its pin: the load comes from the same wire model, with the driver's own cell and its arcs to the pin, each with the transition limit of its input pin as the assumed input slew (ours), and the worst slew at the pin and at the sinks is held to `opt.buffer.limit_share` times the smaller of the pin limit and the sink limits. Any other segment ends when the load on its port-bound net fits one stage of the largest buffer, and exposes that load. A segment whose net is bound to ports keeps the ports on that net. When its fixed loads fit one stage but the clusters do not also fit the input side, the driver pin (or the pin of the child instance that the signal comes up through) moves to a new net with the clusters and the input of a buffer, and that buffer drives the port-bound net. So a driver in a child with most of its sinks in the parent gets clusters in the parent and one buffer between the driver and its port-bound net. If the fixed loads on one port-bound net, such as two output ports each already reduced, exceed one stage, the net is left as it is (`OPT0024`): that needs a new port. A sink whose pin capacitance is above the capacitance limit of every allowed buffer goes alone behind the largest one (`OPT0016`).

**Limits.** `Timer::net_limits` resolves, once per net and before the parallel build, the SDC limits (pin, clock and design scope) and the Liberty limits of the driver and sink pins; `timing.drc` is built from the same function. A new driver takes the Liberty limits of its own output pin under the SDC limits that apply to every driver of the net. The transition limit of a stage is the smallest over its sink pins. The fanout is counted in `fanout_load` units.

**Commit.** The plans of all nets are applied in net ID order in one transaction, with names `g<k>` for instances and `sc_hfn<k>` for nets allocated in order, then checked by `verify`, which reads the log of the edit and not the plans, and committed. A failure drops the transaction. New cells are unplaced and are placed in the trial overlay at their centroid for the check that follows. The result is the same at any thread count.

**Check.** After the commit the command checks the design rules on the trial placement (new timer, same overlay with the new buffers) and reports the violations per class before and after: `opt.buffer.drc_before.*` and `opt.buffer.drc_after.*`.

**Buffers left out.** A cell of the buffer list that the timer does not see as a buffer (`OPT0029`) or that has no area (`OPT0030`) is left out with a note.

**What is ours.** The cut of the Steiner order into clusters, the bisection on its length, the buffer choice, `opt.buffer.limit_share`, the transition limit as the assumed input slew of a stage, the segment and upward rules and the stop and progress rules are our own; the bottom-up clustering of sinks under a bound on each group is that of [@alpert02], and the gain target is that of [@rezvani03]. Nothing here is a published algorithm as a whole.

### `opt.size`

Not built.

1. **Initial sizing.** Each driver takes the smallest size of its family whose stage gain is at most the target gain times `opt.size.gain_slack`, in reverse topological order so loads are known.
2. **Greedy upsizing.** In rounds: take the violating endpoints, walk their worst paths, evaluate a resize of each cell on them with `Timer::evaluate`, accept the move with the best gain in worst slack per area, and commit a set of moves on disjoint cones per round. Stop at zero violators, after `opt.size.rounds`, or after `opt.size.patience` rounds without gain [@fishburn85].
3. **Area recovery.** Downsize cells whose slack after the move stays above `opt.size.recover_margin`, checked by `Timer::evaluate`, keeping the design rules.

### Moves

A resize and a buffer tree on a net are the first move kinds of `sc-opt`. A move is evaluated by the timer's what-if on its cone without committing, then committed or rolled back (see [Incremental timing](/design/timing/incremental-timing/)). The same interface carries the logic and datapath moves of [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/).

### Buffers and equivalence

Buffers keep the function. Inserted buffers get names that the netlist import reads as gates, so `synth.check` and the equivalence sign-off see them as logic, not as fixed cells. No record lists the buffers this step adds; later steps recognise buffers by function (`sc_synth::is_buffer`).

### Knobs

| Knob | Default | Source |
|---|---|---|
| `opt.buffers` | every usable buffer of the library set | |
| `opt.fanout_gain` | 0, which takes `map.gain` | [@rezvani03] |
| `opt.max_fanout` | 0: no extra limit | |
| `opt.buffer.mode` | `threshold` | |
| `opt.buffer.topology` | `placed` | |
| `opt.buffer.limit_share` | 0.9 | ours, proposed |
| `timing.hfn.threshold` | 1000 | the nets this step works on |
| `opt.size.gain_slack`, `.rounds`, `.patience`, `.recover_margin` | not built | [@fishburn85] |

## Evidence

- On ibex-small with sky130 hd, our area-only netlist has no buffers, while the reference netlist has 1115 clock buffers and 108 buffers (4591 um², 3.7 % of its area). Ours has a worst slack of -13.98 ns with slews up to 8.8 ns in NLDM mode; the reference has -0.19 ns in OpenSTA. The reference flow runs `buffer; upsize; dnsize` after mapping (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)).
- Fast electrical correction [@karandikar07] fixes slew, capacitance and fanout by resizing and buffering before timing optimisation.
- Trees that hold a gain target per level [@rezvani03] and group sinks bottom up [@alpert02]. The place-first order, where positions come before buffering, is the one of [@alpert07].
- Crate search, 2026-11-04 on crates.io for buffer insertion, van Ginneken, buffered Steiner, fanout tree, gate sizing and rsmt: none to adopt. `steiner-tree` 0.0.5 is not adopted; `sc-steiner` (FLUTE and Prim-Dijkstra, shared with the timer) is used.
- Tests: a hand stage model on hand designs (a hand case that pins the cluster sizes, so a bound off by one terminal fails it, and the centroids and names; `OPT0016`, `OPT0018` without a hang, `OPT0024`; the upward case; a middle module without sinks; a weak driver whose transition alone makes a level); nets of 1000, 10,000 and 40,000 sinks on a grid and at random places (fixed seed) where every stage meets its capacitance limit, no pin moves twice and every buffer chain ends at the driver; on hierarchical sky130 netlists through the command (the upward case with 3000 sinks in the parent, clean on capacitance and transition on the trial placement afterwards; a driver in the top over two children with no new port; generated flat nets of 1000, 10,000 and 40,000 sinks, all of one cell and a fixed-seed mix, where every sink is reached and capacitance, transition and fanout are clean on the trial placement afterwards; the skip notes; a failed trial, an empty buffer list and a design that is not uniquified leave the epoch); and the same checkpoint and Verilog bytes at 1, 8 and 16 threads.

### Measurements

Inputs: the netlists of `cva6.default` (200k cells) and `snitch_cluster.minimal` (1M cells) from `cargo xtask bench corpus synth` with sky130 hd and the constraints of the corpus, uniquified, `timing.hfn.threshold = 1000`, the default trial placement (`synth.wire.*`, work budget 200,000,000 units, which ends the trial of cva6 at an overflow of 0.83, above the stop of 0.3, with `PLC0408`), a release build, one run at a time on a shared host of 16 threads. Load averages (1 minute) were 4 to 19 during the runs, so times are indicative.

| Design | Threads | `opt.buffer` flow (s wall / CPU) | Peak RSS (MiB) | Trial (s) | Build (s) | Check (s) |
|---|---|---|---|---|---|---|
| cva6 | 1 | 87.4 / 86.3 | 1500 | 22.5 | 30.4 | 28.9 |
| cva6 | 16 | 21.4 / 119.9 | 1559 | 4.4 | 5.0 | 7.3 |
| snitch_cluster.minimal | 1 | 322.4 / 300.6 | 5374 | 26.6 | 137.6 | 128.0 |
| snitch_cluster.minimal | 16 | 65.1 / 363.7 | 5458 | 6.7 | 25.7 | 14.2 |

The flow is `lib.load`, `io.read_verilog`, `io.read_sdc`, `design.uniquify`, `timing.drc`, `opt.buffer`, `timing.drc`; "build" is the timer build, the check of the design rules before, the selection and the trees; "check" is the design-rule check on the result. The same flow without `opt.buffer`, on the commit before the refactor of `timing.drc` and on this one, back to back: cva6 3.8 s and 873 MiB against 4.0 s and 875 MiB at one thread; snitch_cluster.minimal 15.4 s and 2767 MiB against 16.3 s and 2767 MiB. The result is the same bytes at 1, 8 and 16 threads (test).

Violations by class after the trial placement (transition pins, capacitance nets, fanout nets):

| Design | Nets selected, buffered, given up | Buffers | Buffer area (um^2) | With trial wires before | With trial wires after | Without wires before | Without wires after |
|---|---|---|---|---|---|---|---|
| cva6 | 21, 8, 6 | 4627 | 124,182 | 88,417 / 9,047 / 0 | 57,613 / 9,043 / 0 | 0 / 8,364 / 0 | 0 / 8,358 / 0 |
| snitch_cluster.minimal | 328, 322, 0 | 43,427 | 1,183,438 | 155,420 / 6,419 / 0 | 44,118 / 6,103 / 0 | 0 / 5,563 / 0 | 0 / 5,246 / 0 |

Most violating nets have fewer than 1000 terminals and are not selected, so the capacitance count barely moves: repair of those nets is not built. The six cva6 nets given up have fixed port boundaries over one stage (`OPT0024`, a new port is needed), and the trees of the global reset stop with `OPT0018` in many module segments because the modules sit far apart after the coarse trial.

## Revisit when

- A dynamic program on moderate nets with a buffer library, or placement-aware sizing, wins on worst slack, total negative slack and area: it replaces the clustering for those nets.
- Port punching is built: the nets that `OPT0024` gives up are buffered across modules.
- Buffer removal after placement undoes most of these trees: the default mode moves to `drc`.
- A library offers inverters but few buffer sizes: inverter pairs join the tree builders.
