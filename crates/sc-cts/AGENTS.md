# sc-cts

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the clock tree builders on plain data: sinks (place, load, offset) and a delay model in, a buffered, embedded tree out. It reads no design and no timer; `sc-app` (`cts/`) traces the trees, characterises the clock cells through the timer, commits the buffers and writes the clock tree record of `sc-ctree`.

- `geom.rs`: `Trr`, merging regions in `(u, v) = (x + y, x - y)`, integer coordinates.
- `merge.rs`: the tapping point of one merge under the Elmore delay (`split`), with detours and the skew bound.
- `model.rs`: `DelayModel` (extension point E7), `Linear` (straight-line delay and slew per cell), `Tabled` (`StageTable` per cell over input slew and load, read at one assumed slew by the builders and at the slew from the stage above by `evaluate`; with Steiner knobs a stage is loaded with the Steiner wire of its pins, `DelayModel::stage_wire`, in `evaluate` and in the leaf and level clusters), `WireRc`, `BuildLimits`, `stage_fits`, `pick_cell`. `cts.stage_model` chooses between them in `sc-app`.
- `dme.rs`: the arena `Node` (96 bytes) and `greedy`, greedy DME in rounds of mutually nearest pairs (index: `rstar`), with optional buffering per merge and delay buffers on the faster side.
- `cluster.rs`: leaf clusters by recursive bisection, each a zero-skew subtree with its cell; `groups`, the same bisection by distance and count (the groups of a gathering level).
- `build.rs`: `TreeBuilder` (extension point E1), `GreedyDme`, `Built`, `embed`, `root_buffer`.
- `level.rs`: `LevelCluster`, the default builder: clusters level by level with the cells of a level chosen to equalise delays, a buffer of the level above a node alone in its cluster, delay stages for a node behind its level by three quarters of a stage, a gathering level (repeaters toward the centroid of each group, the next level drives the group from one point) where that reduces the nodes faster per level than the clusters, always for a level that cannot reduce, and repeaters on the way to the root; the repeaters of a level take the ways (cell, delay stage or not) that equalise their arrivals. With `BuildLimits::useful_cells` (`cts.useful_cells`) every cell choice that aims at a delay (`level_cells`, `ways`) takes only `useful` cells: a cell that keeps the limits and is faster at the load than every smaller cell, so a wide cell never serves as a delay element. At the top, the one cluster that joins the repeaters of a last gather at one point, and a gate input that is the whole tree, get no buffer of their own where the strongest cell drives what they hold (`drivable`); the first stage of the way to the root then takes the reach for that load (`stage_reach_for`), also for the test that a repeater is needed.
- `eval.rs`: `evaluate`, the Elmore figures of a built tree read from the built nodes only (the self-check of the builders and the source of the model figures of `cts.build`).
- `refine.rs`: the moves of `cts.refine` on plain data: `RTree` (the root, buffers, fixed cells such as gates, sinks), `Meas` (the latency and slew the timer measured at each input pin), `RCell`, `pass` (sizing for latency, sizing for area, relocation; per net from the root down, the prediction of a level carried to the levels below) and `split` (repeaters by the van Ginneken program of `sc-buffer`), `figures` (latency, skew, slew and the tracking error per tree: each sink against the median of its tree at its edge). The model of a net is `sc_buffer::StageModel`; `sc-app` gives the timer's `StageCalc` on the clock wire.
- `knobs.rs`: `cts.*`, `cts.cluster.*` and `cts.refine.*`, registered by `sc-app`.
- Codes use the prefix `CTS`, in `CODES`: `CTS00xx` the checks and the build of `cts.check` and `cts.build` and the figures (`CTS0016`) and the missing latency (`CTS0017`) of `cts.refine` (raised by `sc-app`), `CTS0018` no tree to build, `CTS0019` inverters kept for the clock sense of their sinks, `CTS0020` the moves of the buffers onto free sites, `CTS0021` a move above `cts.max_buffer_move_um`, `CTS0022` and `CTS0023` the clock gates sized for the slew of their output stage and those that break it with their strongest cell (raised by `sc-app`), `CTS0024` the moves of the buffers placed with the cells around them (`cts.legalize = window`: the window scope of `sc-place`, `sc-app` `cts/cmd.rs::place_clock_cells`, also for `cts.refine`), `CTS0025` its fall-back to free sites, `CTS0026` a move above the bound there, `CTS0101` a fault of a builder.
- Depends on `sc-api`, `sc-core`, `sc-kernel`, `sc-buffer` (the stage model, the buffer cell record and the van Ginneken program of refinement), `sc-steiner` (its tables for the program) and `rstar` (exact version as in `sc-app`). The builders keep their own `DelayModel`; `sc-opt` is not used (same layer).
- Design pages: `design/cts/tree-building.md` (the builders), `design/cts/refinement-and-useful-skew.md` (refinement), `design/cts/extension-points.md`.
- Test: `nix develop -c cargo nextest run -p sc-cts`.

## Invariants

- Output is a function of the input: work is split by data (parts of a bisection wave, pairs of a round, trees of a level), results are placed in input order, ties break by node ID. `the_tree_is_the_same_at_any_thread_count` runs the builder at 1, 2 and 8 threads.
- Arrays are sized by the tree's own sinks; the peak is the threads times the largest unit (a part, a round) plus the arena of the tree.
- Geometry is integer; a length is a whole number of database units. Delays are `f64` in ps, computed in a fixed order.
- A built tree lists parents before children; every sink is reached once (`evaluate` counts it).
- `evaluate` reads `Built` only, never the arena, so it checks the builders.
- Refinement predicts changes, never values: every latency and slew it gives is the measured one plus the change of the model, and a change at a level is counted once, at the net that decides it (a child's delay at the net of its parent; a load's slew effect only in the decision). `the_moves_are_the_same_at_any_thread_count` runs the passes at 1, 2 and 8 threads.

## Recurring mistakes

- Two subtrees at distance 0 are balanced by a detour too (`split` must not treat them as balanced).
- The wire of a 130 nm clock layer moves a delay by a few picoseconds per hundred micrometres: skew comes from buffer delays, so a change that unbalances buffer levels shows in `evaluate` long before it shows in the wire.
- A wide cell chosen for its delay at a light load needs a free gap of its width near its point; on a placed sky130 design (a tap every 14 um, rows half full) such gaps are rare, and the cell lands hundreds of micrometres away. Delay comes from stages of a small cell (`useful`).
