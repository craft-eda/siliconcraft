---
title: Slack and wire models
description: The timing provider of synthesis, its delay modes, the wire model interface, the trial placement, calibrated tables and the correlation gate.
---

The provider, its interface, the delay modes `nldm` and `gain` and the wire model `none` are built; the section "The provider as built" describes them. The mode `nldm_drc`, the other wire models, the trial placement and the correlation gate are the design the code follows.

## Decision

Synthesis reads timing through a provider trait, `TimingProvider`, defined in `sc-synth` and implemented in `sc-app` on the netlist timer. The provider times a first netlist: the flow maps for area (the mapper of today), and the provider times that netlist. It takes two arguments, a delay mode and a wire model, and returns:

- boundary times per module: the arrival at each cut point that feeds the module's logic (ports, register and latch outputs, instance outputs) and the required time at each cut point it drives, with the load of that cut point's sinks outside the module (output ports with their `set_load`, the input pins behind instances and behind the module's output ports);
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
| `route` | A trial placement, then the routing estimate run through the engine API on the overlay, and the timer's `groute` wire source: per-net RC with per-layer R and C | Routing demand estimation [@rudy07; @cugr20] |

`WireModel` has two kinds. A lumped model answers per net from its sink count and pin capacitance (`none`, `wlm`, `table`). A placed model names the timer wire source the provider uses on the trial overlay, and the provider does not call `net()`: `trial` names `steiner`, `route` names `groute`. `sc-synth` stays free of `sc-timing` and `sc-route`; it names the source and `sc-app` maps it.

The `route` model does not run the `route.estimate` command, which requires `placed` and reads the committed design. `sc-app` builds a `GlobalRouter` on the overlay's `PlacedView`, and the provider owns it between trial refreshes: after synthesis edits it calls `reroute(dirty, estimate)` on the changed nets, and the exact replay keeps the result equal to a fresh estimate (see [routing estimate](/design/routing/estimate/#serving-synthesis-the-route-wire-model)). Revisit when: the correlation gate shows `trial` and `route` tie on every technology; `route` then stays an option for congestion-driven selector lowering only. Statistical lengths from Rent's rule stay a candidate behind the same trait.

## The provider as built

The trait `sc_synth::TimingProvider` has `bounds(module)`, `slack(module, literals)`, `region_bounds(region)`, `refresh(db, table)`, `notes()`, the delay mode, the wire model and `scenarios()`. Every time is a vector over the scenarios, laid out scenario by scenario after each cut point; there is one scenario. `sc_app::NetlistTiming` implements it on the netlist timer: one timer build and one full update, then every value is read from that state.

**Literal table.** `map_design` returns, with the netlist, the net of each literal and the gate of each cover root, per module (`LitNets`, in `NetlistStats::lit_nets`). The provider takes the table as an argument. `synth.map` also stores it in the design (extension `lit_nets`), for the hints of `synth.check`; the provider does not read the stored copy. A literal the table lacks has slack NaN; a module or net of the table that the timed netlist lacks is `SYN0704`.

**Cut points.** The inputs of a module are the literals of its nets that no gate of the module drives (ports, register, latch, instance and cell outputs); the arrival is the arrival at the driver pin of the flat net. The outputs are the roots of gates of the module whose nets have a sink that is not a gate input of the module: the input pins of its other cells, and, when the net leaves the module through an output port or an instance of another module, every sink of the flat net outside the module. A flat net has one driver, so these walks cost the design once over all modules. Pins of the ideal clock network carry no data: they give no arrival and are no sinks of a cut point. Values come in literal order.

**Scalars.** The arrival of a pin is the latest late arrival over its tags and both edges; the required time the earliest late required time over the tags that have one and both edges, so a false path does not count. A cut point where tags of different exception states have different required times is counted in the note `SYN0701`, once per module. The slack of a literal is the timer's setup slack at the driver pin of its net, the worse edge; for a cover root that is the output pin of its gate.

**Regions.** The inputs of a datapath region are the input pins of its instances whose net is driven from outside the region; the outputs are the output pins of its instances with a sink outside it. The region gives the arrival at each input, the required time at each output and the worst slack over its outputs.

**Delay modes.** `nldm` builds the timer with `timing.delay_calc = correlate`. `gain` builds it in the timer's gain mode at the target gain `timing.gain_target` (default 4), with the smallest buffer as the reference buffer (see [Delay calculation](/design/library-and-delay/delay-calculation/)); the timer does not read `synth.dont_use`, only the Liberty flag. The ideal tree of a net whose gain `H` exceeds the target `h` is the driver at gain `h` plus `ceil(log_h(H)) - 1` buffer stages at gain `h`: the formula above with `C_in` the input capacitance of the tree root, which the driver loads at gain `h`. `nldm_drc` is `SYN0702`: this build has no design-rule buffering. The other knobs of the timer are the caller's, except `timing.wire`, which is `none`: the wire model of the provider sets the wires.

**Wire model.** `WireModel` answers per net, from its sink count and pin capacitance, with a lumped wire or none. `NoWire` (`none`) gives none. The provider asks the model about every net and refuses a model that gives a wire (`SYN0703`), so only `none` runs.

**Knobs.** `synth.provider.delay` and `synth.provider.wire` (`ProviderKnobs`) are defined and registered by the first command that reads them; the target gain is the timer knob `timing.gain_target`.

**Tests.** A hand-made netlist with a library whose delays are linear in load gives every arrival, required time and slack by hand, per literal and per region, in `nldm` and `gain`; a multicycle path from one of two launches keeps the tighter required time with `SYN0701`; a second module below the top gives the cut points across module ports; the error codes; `refresh`; the same bits at 1, 8 and 16 threads (`crates/sc-app/src/synth/provider_tests.rs`). The gain mode of the timer has its own hand cases (`sc-timing`, `delay/gain.rs`).

**Hierarchy.** The timer needs one instance per module (`TIM0101`). The mapped netlist keeps the modules of the Bit IR, and a module instantiated several times stays shared, so `design.uniquify` runs before the provider; the table then names the module that the first instance keeps, and the copies have no entry.

**Run time.** `ibex-small` with sky130 hd, mapped by `map_design` from the step before `synth.map` of the synthesis flow and uniquified: 16363 cells, 29 modules (8 copies), 25049 literals with nets, no datapath region. Release build, default thread count, load average 76 (`crates/sc-app/tests/provider_measure.rs`):

| Delay mode | Timer build and full update alone | Provider build (timer, indexes, wire check) | `bounds`, all modules | `slack`, all literals |
|---|---|---|---|---|
| `nldm` | 0.709 s | 0.382 s | 0.010 s | 0.007 s |
| `gain` | 0.395 s | 0.171 s | 0.006 s | 0.002 s |

The provider is within one full timer update; the reads cost a few milliseconds. The values are bit for bit the same at one thread and at the default thread count.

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

For each technology, each wire model and each delay mode: the rank correlation (Spearman) of endpoint slack before placement against slack after OpenROAD placement, routing and extraction, timed by OpenSTA on our netlist. The model with the best correlation is the default for that technology (`synth.wire.model`). The gate runs on sky130 and on the open predictive kits GT2N and ASAP7 [@gt2n; @asap7-16].

## Evidence

- The timer already gives arrival and required times per vertex, slack per pin, an incremental update and a what-if for moves; the provider adds no timing code besides the gain mode of the timer.
- The timer's steiner wire model and `sc-steiner` exist and are checked against OpenSTA on placed designs (see [Timing correlation](/design/timing/timing-correlation/) and [Steiner trees](/design/timing/steiner-trees/)).
- On ibex-small with sky130 hd, the area-only netlist has no buffers. In NLDM mode its worst slack is -13.98 ns with slews up to 8.8 ns; in the fitted-plane mode it is +5.0 ns with clamped gains; the reference netlist, which is buffered and resized, has -0.19 ns in OpenSTA. Unbuffered fanout, not logic depth, decides the NLDM numbers.
- Wire-load models: [@gopalakrishnan02] analyses why statistical fanout-to-length tables cannot predict a placed net; [@puri02] fits wire delay from placement instead.

## Revisit when

- One delay mode wins the correlation gate on every technology: the others become options only.
- A commercial-grade kit arrives: the wire models are compared again on it.
- The trial placement costs more than the mapping it serves: `table`, fitted once per design, becomes the default.
- The routing estimate exists: `route` joins the comparison.
