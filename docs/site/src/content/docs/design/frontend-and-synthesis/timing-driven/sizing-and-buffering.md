---
title: Sizing and buffering
description: Design-rule repair, fanout trees, gain-based initial sizing, greedy upsizing with the timer's what-if, area recovery and the report of drivers that cannot be fixed.
---

Not built yet. This page states the design the code follows.

## Decision

`opt.buffer` then `opt.size`, both in the crate `sc-opt`, both committing once. They run on any netlist with a library and constraints, so they also serve imported netlists and the optimisation after placement.

### What makes timing meaningful

1. Every net within the Liberty and SDC design rules: transition, capacitance and fanout.
2. Every driver within the gain range of its fitted line, so the two delay modes of the timer agree up to the fit error.
3. High-fanout nets as buffer trees ordered by required time, so the critical sinks see few stages.
4. Drivers sized for their load, upsized on violating paths and downsized where slack allows.

Items 1 and 2 make timing trustworthy; items 3 and 4 make it competitive with a flow that buffers and resizes after mapping.

### `opt.buffer`

`opt.buffer.mode = drc | threshold | full` (default `full`).

- **Design rules** (all modes). For each net that `timing.drc` reports: upsize the driver within its family if that fixes it, else insert a buffer tree [@karandikar07]. Limits: the tighter of SDC and Liberty pin limits; the fanout limit from `set_max_fanout`, else the Liberty `default_max_fanout`, else `opt.max_fanout`, else no fanout limit with a note.
- **Fanout trees** (`threshold`, `full`). Each net whose load exceeds `opt.fanout_gain` (default `map.gain`) times the input capacitance of the largest usable buffer. In `full`, also each net with sinks below `opt.critical_slack`. Sinks sorted by required time, ties by pin ID; a tree whose levels hold the effort near the target gain [@rezvani03]; the most critical sinks on the root or the first level [@singh90].
- **Buffers.** From `opt.buffers`, a required list (sky130 sets `buf_*`); no clock or delay cells.
- **Left alone.** Clock nets, and nets driven by cells the user fixed.

### `opt.size`

1. **Initial sizing.** Each driver takes the smallest size of its family whose stage gain is at most the target gain times `opt.size.gain_slack`, in reverse topological order so loads are known.
2. **Greedy upsizing.** In rounds: take the violating endpoints, walk their worst paths, evaluate a resize of each cell on them with `Timer::evaluate`, accept the move with the best gain in worst slack per area, and commit a set of moves on disjoint cones per round. Stop at zero violators, after `opt.size.rounds`, or after `opt.size.patience` rounds without gain [@fishburn85].
3. **Area recovery.** Downsize cells whose slack after the move stays above `opt.size.recover_margin`, checked by `Timer::evaluate`, keeping the design rules.

### Moves

A resize and a buffer tree on a net are the first move kinds of `sc-opt`. A move is evaluated by the timer's what-if on its cone without committing, then committed or rolled back (see [Incremental timing](/design/timing/incremental-timing/)). The same interface carries the logic and datapath moves of [Logic and datapath by slack](/design/frontend-and-synthesis/timing-driven/logic-and-datapath/). Without a placement a buffer has no location; with `timing.wire = none` the location does not enter the delay, and with the trial wire model the buffer sits at its driver.

### Report

Every driver still outside its design rules or its fit range after `opt.size` is a coded diagnostic naming the driver, its load and its limit. The counts of `TIM0303` (queries outside the fit range) before and after are metrics. The fitted-plane mode keeps its gain clamp; this step brings drivers into range, and reports only those it cannot fix.

### Buffers and equivalence

Buffers and resizes keep the function. Inserted buffers get names that the netlist import reads as gates, so `synth.check` and the equivalence sign-off see them as logic, not as fixed cells. No record lists the buffers this step adds; later steps recognise buffers by function.

### Knobs

| Knob | Default | Source |
|---|---|---|
| `opt.buffer.mode` | `full` | |
| `opt.buffers` | none: required in the flow | |
| `opt.max_fanout` | SDC, else Liberty `default_max_fanout`, else none with a note | [@sdc22; @liberty-rm] |
| `opt.fanout_gain` | `map.gain` | [@rezvani03] |
| `opt.critical_slack` | 0 | |
| `opt.size.gain_slack`, `.rounds`, `.patience`, `.recover_margin` | measured | [@fishburn85] |

## Evidence

- On ibex-small with sky130 hd, our area-only netlist has no buffers, while the reference netlist has 1115 clock buffers and 108 buffers (4591 um², 3.7 % of its area). Ours has a worst slack of -13.98 ns with slews up to 8.8 ns in NLDM mode; the reference has -0.19 ns in OpenSTA. The reference flow runs `buffer; upsize; dnsize` after mapping (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)).
- Fast electrical correction [@karandikar07] fixes slew, capacitance and fanout by resizing and buffering before timing optimisation.
- Fanout trees that hold a constant effort per level [@rezvani03], with critical sinks near the root [@singh90], need no placement.
- Greedy sensitivity-driven upsizing [@fishburn85] is simple and incremental, and the timer's what-if already evaluates a resize on a cone.
- Tests: a net of thousands of sinks gets a tree whose largest stage gain is at most the target times the slack factor, critical sinks reach the root in the fewest stages, every design rule is met, and the import reads the buffers as gates; a greedy move is accepted only when `Timer::evaluate` predicts a gain, and the committed result equals the prediction where the cone is whole.

## Revisit when

- Lagrangian-relaxation sizing or placement-aware buffering on Steiner trees is built for the flow after placement: it replaces the greedy sizer or the trees where it wins on worst slack, total negative slack and area.
- Buffer removal after placement undoes most of these trees: the default mode moves to `drc`.
- A library offers inverters but few buffer sizes: inverter pairs join the tree builders.
