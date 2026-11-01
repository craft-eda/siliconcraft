---
title: Slack and wire models
description: The timing provider of synthesis, its delay modes, the wire model interface, the trial placement, calibrated tables and the correlation gate.
---

Not built yet. This page states the design the code follows.

## Decision

Synthesis reads timing through a provider trait, `TimingProvider`, defined in `sc-synth` and implemented in `sc-app` on the netlist timer. The provider times a first netlist: the flow maps for area (the mapper of today), and the provider times that netlist. It takes two arguments, a delay mode and a wire model, and returns:

- boundary times per module: the arrival at each cut point that feeds the module's logic (ports, register and latch outputs, instance outputs) and the required time at each cut point it drives;
- slack per cover root: each gate of the first netlist is rooted at a Bit IR literal, so its output pin slack is the slack of that literal; `synth.map` keeps the table from literal to pin;
- slack per datapath region: arrival at the region's inputs and required time at its outputs, from the region tags on instances.

The provider reads the timer and never writes constraints. All values come from one timer state, sorted by cut-point ID.

**One required time per cut point.** The mapper keeps one required time per node. The provider takes the worst over the timing tags that are not false paths. An exception that covers only some launches of an endpoint is ignored there (the tighter value stays) and counted in a note.

### Delay modes

| Mode | Delay of an arc | Why |
|---|---|---|
| `nldm` | The timer as it is | Exact for the netlist as mapped |
| `gain` | `p + g*h` from the fitted line at the actual stage gain, unclamped, plus the delay of an ideal buffer tree on high-fanout nets | Slack that reflects logic depth, as if buffering had already run [@otten98; @kudva02; @hu03] |
| `nldm_drc` | The timer after design-rule buffering (`opt.buffer mode=drc`) on a scratch copy | NLDM without the slews of unbuffered nets |

A first netlist has no buffers. In `nldm` mode a select that drives thousands of loads has a slew of nanoseconds and its delay lies outside every table, so slack ranks fanout, not depth, and the slack classes of logic optimisation and datapath choice would be wrong. The `gain` mode follows gain-based synthesis: hold the stage gain at a target so that delay does not depend on load, and let sizing and buffering realise it later [@otten98; @hu03]. The ideal buffer tree has `ceil(log_h(C / C_in))` stages of the reference buffer at gain `h` [@sutherland99].

The default mode is set at the S1 gate by the rank correlation of each mode's endpoint slack against slack after `opt.size` and against placed and routed slack.

### Wire models

The wire model is an argument of the provider, behind the trait `WireModel`. Synthesis timing includes wires because wire delay is a large and growing share of path delay in advanced nodes [@alpert07; @alpert08].

| Model | Wire of a net | Basis |
|---|---|---|
| `none` | Pin capacitances plus `set_load` | The benchmark rule of the area flow |
| `wlm` | The Liberty wire-load table: length by fanout and design size, with the library's resistance and capacitance per length; the fallback | [@liberty-rm]; known to be a poor predictor on its own [@gopalakrishnan02] |
| `table` | Tables per fanout bin and length bin, fitted from a trial placement of the same design | Wire delay estimation for physical synthesis [@puri02] |
| `trial` | A trial placement, then a Steiner tree per net (`sc-steiner`) and the timer's steiner wire model | Physical synthesis on a fast placement [@alpert07; @alpert08] |
| `route` | `route.estimate` with per-layer RC | Routing demand estimation [@rudy07] |

The `route` model is an implementation of the same trait that waits for `route.estimate`. Statistical lengths from Rent's rule stay a candidate behind the same trait.

## Trial placement

1. `floorplan.init` from a utilisation (`synth.wire.utilisation`), aspect ratio 1 and a margin from knobs.
2. `place.global` with a coarse stop (`synth.wire.overflow_stop`, `synth.wire.max_iters`, passed to `place.global.overflow_stop` and `place.global.max_iters`).
3. A Steiner tree and an RC tree per net, as the timer's steiner wire model builds them.

Nothing is committed. Die, rows, I/O pins and positions live in an overlay that the provider reads; the design never gets the fact `placed`. The trial is refreshed after large netlist changes: after a remap of the whole design, after `opt.buffer`, and when the share of instances changed since the last trial exceeds `synth.wire.refresh_share`. Between refreshes a new instance takes the centroid of its fan-in (a buffer sits at its driver).

The `table` model is fitted from the trial: mean wire capacitance and resistance per fanout bin and length bin, stored with its source design and placement settings, refitted at each refresh.

### What the trial needs from floorplanning and placement

`floorplan.init` and `place.global` run as commands on a committed design today. The trial needs:

1. A flat view. `floorplan.init` rejects a top module with module instances (`FLP0006`) and kept instances (`FLP0018`). The synthesis netlist keeps its modules; the trial reads the flat view of the hierarchy instead of running `design.flatten`, which changes the netlist.
2. A plan without a commit. `floorplan.init` rejects a design that has a die, rows or I/O pins (`FLP0004`) and commits all three. Its planning step is pure on a snapshot; the trial applies the plan to the overlay.
3. A placement model from the overlay. The placement model reads die and rows from the committed snapshot. The solver already returns positions before its commit, so the trial keeps them.
4. Locations for the timer. The steiner wire model reads pin locations from the committed design and requires `placed` (`TIM0404`); the trial gives it the overlay's locations.
5. Parameters. `floorplan.init` has no defaults for utilisation, aspect ratio, margin, site and I/O layer; the trial passes knobs. Blocks are placed as movable.

The coarse stop needs no change: `place.global.overflow_stop` and `place.global.max_iters` exist.

## The correlation gate

For each technology, each wire model and each delay mode: the rank correlation (Spearman) of endpoint slack before placement against slack after OpenROAD placement, routing and extraction, timed by OpenSTA on our netlist. The model with the best correlation is the default for that technology (`synth.wire.model`). The gate runs on sky130 and on the open predictive kits ASAP7 and ASAP5 [@asap7-16; @asap5-22].

## Evidence

- The timer already gives arrival and required times per vertex, slack per pin, an incremental update and a what-if for moves; the provider adds no timing code.
- The timer's steiner wire model and `sc-steiner` exist and are checked against OpenSTA on placed designs (see [Timing correlation](/design/timing/timing-correlation/) and [Steiner trees](/design/timing/steiner-trees/)).
- On ibex-small with sky130 hd, the area-only netlist has no buffers. In NLDM mode its worst slack is -13.98 ns with slews up to 8.8 ns; in the fitted-plane mode it is +5.0 ns with clamped gains; the reference netlist, which is buffered and resized, has -0.19 ns in OpenSTA. Unbuffered fanout, not logic depth, decides the NLDM numbers.
- Wire-load models: [@gopalakrishnan02] analyses why statistical fanout-to-length tables cannot predict a placed net; [@puri02] fits wire delay from placement instead.

## Revisit when

- One delay mode wins the correlation gate on every technology: the others become options only.
- A commercial-grade kit arrives: the wire models are compared again on it.
- The trial placement costs more than the mapping it serves: `table`, fitted once per design, becomes the default.
- `route.estimate` exists: `route` joins the comparison.
