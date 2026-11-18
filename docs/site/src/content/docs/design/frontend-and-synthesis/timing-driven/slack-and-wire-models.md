---
title: Slack and wire models
description: The timing provider of synthesis, its delay modes, the wire model interface, the trial placement, calibrated tables and the correlation gate.
---

The provider, its interface, the delay modes `nldm` and `gain` and the wire models `none` and `trial` are built; the section "The provider as built" describes them, and "Trial placement" the placement behind `trial`. The mode `nldm_drc` and the wire models `wlm`, `table` and `route` are the design the code follows. The correlation gate has run on the corpus designs that fit the host; the section "The correlation gate" has the result.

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
| `gain` | $p + g\,h$ from the fitted line at the actual stage gain, unclamped, plus the delay of an ideal buffer tree on the nets that sizing cannot bring to the target gain | Slack that reflects logic depth, as if buffering had already run [@otten98; @kudva02; @hu03] |
| `nldm_drc` | The timer after design-rule buffering (`opt.buffer mode=drc`) on a scratch copy | NLDM without the slews of unbuffered nets |

A first netlist has no buffers. In `nldm` mode a select that drives thousands of loads has a slew of nanoseconds and its delay lies outside every table, so slack ranks fanout, not depth, and the slack classes of logic optimisation and datapath choice would be wrong. The `gain` mode follows gain-based synthesis: hold the stage gain at a target so that delay does not depend on load, and let sizing and buffering realise it later [@otten98; @hu03]. The ideal buffer tree has $\lceil \log_h (C / C_{in}) \rceil$ stages of the reference buffer at gain `h` [@sutherland99].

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

**Delay modes.** `nldm` builds the timer with `timing.delay_calc = correlate`. `gain` builds it in the timer's gain mode at the target gain `timing.gain_target` (default 4), with the smallest buffer as the reference buffer (see [Delay calculation](/design/library-and-delay/delay-calculation/)); the timer does not read `synth.dont_use`, only the Liberty flag. The ideal tree of a net whose gain `H` exceeds the target `h` is the driver at gain `h` plus $\lceil \log_h H \rceil - 1$ buffer stages at gain `h`: the formula above with `C_in` the input capacitance of the tree root, which the driver loads at gain `h`. `nldm_drc` is `SYN0702`: this build has no design-rule buffering. The other knobs of the timer are the caller's, except `timing.wire`, which is `none`: the wire model of the provider sets the wires.

**The `wlm` model as built.** `WlmWire` (`sc-synth`, `timing.rs`) takes the default `wire_load` model of the library. The length of a net is read from the `fanout_length` table by its sink count, as published: the sky130 hd table is not monotone (86.2649 at fanout 5, 84.2649 at fanout 6) and is not corrected. Beyond the last entry the `slope` gives the linear fanout length beyond the longest length of the table [@liberty-rm, p. 95; @liberty-ug1, p. 53]: the longest length plus the `slope` per fanout above the fanout of that entry, so sky130 hd has 86.2649 + 2 * 8.3631 = 102.99 at fanout 7. Three readings are ours, since the references do not say: a fanout between two entries is interpolated linearly, a fanout below the first entry takes the first length, and the `resistance` of the group is read in the `pulling_resistance_unit` of the library (the reference gives it no unit; no unit is `SYN0437`). The capacitance is converted to fF from the capacitance unit of the library. A library with no default model gives the note `SYN0426` and no wire; a model without a capacitance, resistance, slope or table is `SYN0427`.

**Wire model.** `WireModel::net` answers per net, from its sink count and pin capacitance, with a lumped wire or none. `NoWire` (`none`) gives none. The provider asks the model about every net and refuses a lumped model that gives a wire (`SYN0703`). `WireModel::placed` names a timer wire source: `TrialWire` (`trial`) gives no lumped wire and names `PlacedWire::Steiner`, and `sc-app` builds the timer with `timing.wire = steiner` on the trial placement. A placed model needs a trial (`SYN0705` without one). `synth.map` and the scoped map build their provider in one place (`build_provider` in `sc-app`), which runs the trial first. The delay pass of the mapper costs nets without a wire under `trial` (its wire model gives none); the boundary times and slacks it reads include the Steiner wires.

**Knobs.** `synth.provider.delay` and `synth.provider.wire` (`ProviderKnobs`) are defined and registered by the first command that reads them; the target gain is the timer knob `timing.gain_target`. The trial has the knobs `synth.wire.*` (`WireTrialKnobs`, below).

**Tests.** A hand-made netlist with a library whose delays are linear in load gives every arrival, required time and slack by hand, per literal and per region, in `nldm` and `gain`; a multicycle path from one of two launches keeps the tighter required time with `SYN0701`; a second module below the top gives the cut points across module ports; the error codes; `refresh`; the same bits at 1, 8 and 16 threads (`crates/sc-app/src/synth/provider_tests.rs`). The gain mode of the timer has its own hand cases (`sc-timing`, `delay/gain.rs`).

**Hierarchy.** The timer needs one instance per module (`TIM0101`). The mapped netlist keeps the modules of the Bit IR, and a module instantiated several times stays shared, so `design.uniquify` runs before the provider; the table then names the module that the first instance keeps, and the copies have no entry.

**Run time.** `ibex-small` with sky130 hd, mapped by `map_design` from the step before `synth.map` of the synthesis flow and uniquified: 16363 cells, 29 modules (8 copies), 25049 literals with nets, no datapath region. Release build, default thread count, load average 76 (`crates/sc-app/tests/provider_measure.rs`):

| Delay mode | Timer build and full update alone | Provider build (timer, indexes, wire check) | `bounds`, all modules | `slack`, all literals |
|---|---|---|---|---|
| `nldm` | 0.709 s | 0.382 s | 0.010 s | 0.007 s |
| `gain` | 0.395 s | 0.171 s | 0.006 s | 0.002 s |

The provider is within one full timer update; the reads cost a few milliseconds. The values are bit for bit the same at one thread and at the default thread count.

## Trial placement

`trial_placement` in `sc-app` (the query `place.trial` reports one) does three things:

1. A floorplan of the whole hierarchy. `sc_floorplan::init_flat` sums the leaf cell areas of every module the top module reaches (the hierarchy must have one instance per module, as `design.uniquify` makes it, `FLP0044`) and plans die, core, rows and I/O pins from `synth.wire.utilisation`, `synth.wire.aspect_ratio` and `synth.wire.margin_um`, on `synth.wire.site`, with the I/O pin layers `synth.wire.io_layers_horizontal` and `synth.wire.io_layers_vertical` and the other pin rules at their defaults (see [Floorplan init](/design/floorplan/floorplan-init/)). Blocks are movable macros. With `synth.wire.tap_master` the trial rows get the tap cells and end caps that `floorplan.tapcells` would place on the same rows (`sc_floorplan::tap::trial_taps`: `synth.wire.tap_distance_um`, `synth.wire.tap_endcap_master`), as hard placement blockages of the overlay, so the cells keep their area free as they would around fixed tap cells; a trial adds no instance. A design with a macro gets them after the solver has legalised the macros (the rule of `floorplan.tapcells` with `cover = "fixed"`: no tap lands on a macro), and the density of the standard cell phase takes the tap area then; before that, tap area outside the row segments would count as macro overlap and no macro could be legal. The buffering flows of the corpus pass the tap cell, distance and end cap of the reference platform, the values the corpus placement flow gives `floorplan.tapcells` (on sky130 one `tapvpwrvgnd_1` of one site, 0.46 um, about every 28 um of a row, 14 um on the edge rows).
2. The electrostatic global placement solver of `place.global` [@eplace15] with the coarse stop `synth.wire.overflow_stop` under the work budget `synth.wire.work_per_cell`; every other knob is that of `place.global` and `place.mlg`. A design with movable macros takes the same stop for its second phase (`place.global.cgp_overflow_stop`), and the budget bounds the iterations of both phases together (the filler phase and macro legalisation run outside it). Positions are rounded to database units and not legalised.
3. A Steiner tree and an RC tree per net, as the timer's steiner wire model builds them [@alpert07; @alpert08].

Nothing is committed. Die, rows, I/O pins and the position of every instance live in a placement overlay (`PlacementOverlay` in `sc-db`) beside the design: the epoch does not move and the design gets no die, no row, no I/O pin and no fact `placed`. The placement model (`PlaceModel::build_overlay`) and the timer (`Timer::new_placed` with the overlay as its placement view) read the overlay in place of the rows, the I/O pins and the positions of the design; the committed blockages and fixed status are left out of the overlay model (`PLC0015`), and the blockages of the overlay itself (its tap cells) are in it. An overlay belongs to one generation of the design (`PLC0014`, `TIM0411`, which the timer raises for a placement view of another generation); the timer accepts slots beyond the design, because an undo removes instances and IDs are not reused. The overlay is a placement view (`PlacementView`): its one write is `place`, which raises a version that only goes up (a rollback of the design leaves it alone) and records the instance in a log of the last 65536 moves (256 KiB); `moved_since` returns the moved instances, sorted, or `None` when the log no longer reaches back. The overlay holds 12 bytes per instance slot besides its rows and pins; the model and the solver state of a run are freed when it returns. The positions are the same at any thread count. The overlay has the lookups that the `PlacedView` of the routing estimate needs (the place of an instance, the pin of a port), so `sc-app` can implement that trait on it.

**Refresh.** `NetlistTiming::refresh` extends the overlay and builds the timer again (the overlay is not part of the timer's incremental update). A new instance takes the centroid of the placed drivers of the nets it reads, so a buffer sits at its driver; one with no driver in the overlay takes the centroid of its other placed neighbours, and one with none the centre of the core (`SYN0707`). Instances are placed in ID order, so an earlier new one anchors a later one. The note `SYN0706` says that the instances put at a centroid since the trial exceed `synth.wire.refresh_share` of the netlist. The step that owns the environment runs a new trial; no refresh does.

| Knob | Default | Status |
|---|---|---|
| `synth.wire.utilisation` | 0.5 | proposed: the utilisation of the reference flow of X-TRIAL |
| `synth.wire.aspect_ratio` | 1.0 | proposed |
| `synth.wire.margin_um` | 5.0 | proposed |
| `synth.wire.site` | none: the only CORE site (`FLP0002` with several) | a list of at most one name (`SYN0708`) |
| `synth.wire.io_layers_horizontal` | none: `PIN0005` | the layers of the left and right edges, each horizontal (`PIN0002`) |
| `synth.wire.io_layers_vertical` | none: `PIN0005` | the layers of the bottom and top edges, each vertical (`PIN0002`) |
| `synth.wire.overflow_stop` | 0.3 | proposed: X-TRIAL below |
| `synth.wire.work_per_cell` | 6000 solver work units per cell | measured: [Work budget](#work-budget) below, 2.0 times the largest need; reaching the budget above the stop is the note `PLC0408` |
| `synth.wire.refresh_share` | 0.1 | proposed, not measured |

### The trial placement as a file

`opt.buffer` with `def_out` writes the trial placement it ends on, the one its last design-rule count read, as DEF 5.8, so that a timer outside the tool (OpenSTA in OpenROAD) checks the same placement. The overlay sits beside a hierarchical design and the DEF writer takes a flat one, so the file is made in a fork of the database (`Db::fork`: the same tables shared copy-on-write, the same name store, its own history), never in the database of the command: a transaction there, even one that is dropped, leaves its names and IDs in the checkpoint. In one transaction of the fork the overlay's die, rows and I/O pins (with their layer) are added, every cell gets its trial place with status `PLACED`, the keep markers are cleared and `flatten` expands every module instance. Flatten carries the place of each cell to its flat cell, named by the path of instance names joined with `/` and the local name. The DEF writer of `io.write_def` writes it; the fork is dropped.

- The positions are the rounded output of the global placement solver, and for the buffers of the command the centroid of what they drive. They are not legal and not on the rows or the sites. OpenROAD `read_def` (rev 6556255) keeps such a position as written, with no snapping and no warning.
- The routing tracks are those `floorplan.init` makes on the trial die without track rules: the LEF pitch and offset of every routing layer (note `FLP0045`), the rule the trial's pin slots use too. A file for a kit whose platform has its own track rules (ASAP7) therefore has the LEF tracks, not those of the platform.
- Names: the netlist written by `io.write_verilog hierarchy = "stored"` after the command is hierarchical; OpenROAD `link_design` flattens it and names each instance by the same `/`-joined path, with `[` and `]` of an escaped Verilog name escaped in DEF (`u_c\[0\].x/g\[0\]`). `read_verilog`, `link_design`, `read_def -floorplan_initialize` and `read_def -incremental` then leave no instance unplaced. `cargo xtask bench corpus signoff-link` checks it on a pair of files.
- The file changes nothing else: the design, the result and the metrics of the command are those of the run without it, and only the notes of the track rules and of the DEF writer are added. The step hash covers the parameter, so the checkpoint manifest of the step differs. A design that has a floorplan or placement already is refused (`OPT0037`), as is the logical topology (`OPT0036`); a cell without a trial place is `OPT0038`.
- Cost: one flatten of the fork and the DEF text, serial and linear in the design, once per command, after the timer of the command is freed; small next to the trial placement before it.

### What the trial takes from floorplanning and placement

- Pads as points: the trial has no pad ring, so an instance of a pad master is a movable point of zero area of the trial model and the overlay places it (the note `FLP0078` gives the count of pads). It is no macro of the legaliser and adds no density, so a pad larger than the trial core runs (a pad of 80 by 211 um would otherwise stop the legaliser, `PLC0502` and `PLC0503`). Its pins have the location of the point, and the Steiner wire model times the nets of the pads, so no net with a pad pin stops the timer with `TIM0401`. Placement of a committed design keeps its rule: a pad, cover or ring is never moved, whatever its status. The trial positions of the pads are not kept and are no I/O ring: `floorplan.place_pads` gives the pads their place.
- A flat view: `PlaceModel` walks a uniquified hierarchy, and `init_flat` counts the cells of all modules, so `design.flatten` does not run and the netlist keeps its modules.
- A plan without a commit: `init_flat` is the planning step of `floorplan.init` for a design that may have a floorplan already; its plan becomes an overlay.
- The placement model from the overlay, the timer's locations from the overlay (no `TIM0404`), and the parameters of the floorplan as knobs (`floorplan.init` has none).
- The coarse stop is the existing `place.global.overflow_stop`; the bound on the run is a work budget, not an iteration count.

## The correlation gate

For each technology, each wire model and each delay mode: the rank correlation (Spearman) of endpoint slack before placement against slack after OpenROAD placement, routing and extraction, timed by OpenSTA on our netlist. The model with the best correlation is the default for that technology (`synth.provider.wire`). The gate runs on sky130 and on the open predictive kits GT2N and ASAP7 [@gt2n; @asap7-16].

### Result of X-TRIAL

The reference flow is OpenROAD [@ajayi19] on the netlists of the `pnr` variants of the PULP corpus that fit the host (`bench/corpus/pulp.toml`; `cva6` has memory macros and no `pnr` target): `initialize_floorplan` at the utilisation of the trial, `global_placement`, `detailed_placement`, `global_route`, and OpenSTA on parasitics from `estimate_parasitics -global_routing`, with our unit RC set on both sides so that only the wire lengths differ. It runs no repair and no clock tree synthesis, and no detailed routing (the host has no extraction rules for it). The netlists are those of `synth.map` with the sweep flow of `bench corpus synth`; the constraints are the corpus files with the clock period set to 10 ns, which does not change a ranking. Our timer is the provider's in the delay mode `nldm` (`none`, `trial`) with `timing.delay_calc = correlate`; the third column is the committed flow on the same floorplan (`floorplan.init`, `place.global` to its default stop, `place.legalize`, the steiner wire model), the best that a placement of ours gives. The setup slack of every endpoint with a constraint is matched by name; all matched.

Settings: utilisation 0.5, aspect ratio 1, margin 5 um, `overflow_stop` 0.3, an iteration cap of 200 (the setting of the correlation runs); release build; the host was shared (load average 10 to 40 during the runs of the small designs and above 100 during `ibex.full`, so wall times carry that noise and CPU times do not). Inputs, scripts and the commands are in `.scratch/experiments/trial-placement-20261104/` (not in the repository).

Time and memory of the trial against `synth.map`:

| Technology | Design | Cells | `synth.map` wall / CPU (s) | Trial wall at 16 / 1 threads (s) | Trial CPU (s) | Trial / map, wall and CPU | Peak RSS growth (MiB) |
|---|---|---|---|---|---|---|---|
| sky130 | serial_link | 12542 | 0.43 / 1.05 | 0.62 / 2.70 | 5.4 | 1.4, 5.1 | 21 |
| sky130 | cvfpu.fp32_fma | 6212 | 1.03 / 1.03 | 0.28 / 0.64 | 1.9 | 0.3, 1.8 | 10 |
| sky130 | ibex.minimal | 17184 | 0.74 / 2.35 | 0.71 / 3.78 | 6.2 | 1.0, 2.6 | 26 |
| sky130 | spi_host | 24909 | 1.00 / 1.88 | 2.27 / 4.17 | 7.5 | 2.3, 4.0 | 34 |
| sky130 | cv32e40p | 37818 | 2.01 / 5.40 | 1.86 / 9.08 | 17.9 | 0.9, 3.3 | 74 |
| sky130 | ibex.full | 290371 | 6.09 / 14.29 | 126.46 (load above 100) / not run | 100.0 | not usable, 7.0 | 435 |
| asap7 | serial_link | 13449 | 0.33 / 0.77 | 0.71 / 2.55 | 5.8 | 2.2, 7.6 | 24 |
| asap7 | cvfpu.fp32_fma | 6105 | 0.91 / 0.94 | 0.29 / 0.65 | 1.9 | 0.3, 2.1 | 10 |
| asap7 | ibex.minimal | 18113 | 0.95 / 2.99 | 0.81 / 2.80 | 6.4 | 0.9, 2.1 | 30 |
| asap7 | spi_host | 25660 | 0.71 / 1.46 | 0.78 / 3.29 | 7.5 | 1.1, 5.1 | 36 |
| asap7 | cv32e40p | 35418 | 3.76 / 6.43 | 2.99 / 8.65 | 17.6 | 0.8, 2.7 | 65 |

Spearman's rho of endpoint slack in the delay mode `nldm` (`none`, `trial`, the committed flow) and in `gain`, against OpenROAD after global routing:

| Technology | Design | Endpoints | `none` | `trial` | Committed `place.global` and Steiner | `none`, `gain` | `trial`, `gain` |
|---|---|---|---|---|---|---|---|
| sky130 | serial_link | 2801 | 0.994 | 0.991 | 0.981 | 0.313 | 0.679 |
| sky130 | cvfpu.fp32_fma | 42 | 0.988 | 0.968 | 0.970 | 0.487 | 0.387 |
| sky130 | ibex.minimal | 2536 | 0.998 | 0.983 | 0.983 | 0.801 | 0.718 |
| sky130 | spi_host | 5365 | 0.935 | 0.919 | 0.963 | 0.370 | 0.371 |
| sky130 | cv32e40p | 2688 | 0.534 | 0.530 | 0.508 | 0.521 | 0.508 |
| asap7 | serial_link | 2801 | 0.999 | 0.982 | 0.985 | 0.735 | 0.700 |
| asap7 | cvfpu.fp32_fma | 42 | 0.998 | 0.998 | 0.998 | 0.995 | 0.995 |
| asap7 | ibex.minimal | 2311 | 1.000 | 0.997 | 0.998 | 0.971 | 0.978 |
| asap7 | spi_host | 5365 | 0.997 | 0.849 | 0.848 | 0.331 | -0.731 |
| asap7 | cv32e40p | 2688 | 0.554 | 0.506 | 0.528 | 0.498 | 0.489 |

- The trial is not within 20 percent of the `synth.map` time. At 16 threads its wall time is 0.3 to 2.3 times that of the map on the designs of 6 thousand to 38 thousand cells, and its CPU time 2 to 5 times; the map is fast and parallel. On `ibex.full` (sky130, 290 thousand cells) the trial took 100 s of CPU against 14 s for the map, 7 times; its wall time of 126 s was measured at a load average above 100 and says nothing. Single-threaded the trial takes 2 to 5 times its 16-thread wall time. The growth of the peak resident set is 2 KiB per cell at 1 and 16 threads alike.
- `none` ranks the endpoints at least as well as `trial` on every design of both technologies (the two tie on the one design of 42 endpoints on ASAP7), and also as well as the committed placement with its Steiner wires, except `spi_host` on sky130, where the committed flow is better (0.963 against 0.935). The wires of two different placers disagree more than the wires add to the ranking: the netlists are unbuffered, and the slack depends on logic depth and on the pin capacitance behind each net. No design shows a gain from wires.
- The mode `gain` correlates lower than `nldm` under the same wire model in every case here (down to 0.31 for `none` and negative for `trial` on `spi_host` on ASAP7). The reference has no repair, so its nets are unbuffered and the ideal buffering of the gain mode is not what it timed; the S1 gate judges the delay modes against the slack after `opt.size`.
- The iteration cap of 200 of these runs, not the stop, ended the trial on the larger designs: `spi_host` and `cv32e40p` ended at an overflow of 0.36 to 0.37 and `ibex.full` (290 thousand cells) at 0.56, where the stop is 0.3. The designs of 6 to 18 thousand cells reach the stop in 155 to 194 iterations. The ranking did not depend on it in the sweep below. The trial has no iteration cap of its own; the work budget below bounds it.
- `cv32e40p` has a rho near 0.5 for every timing, including the committed flow; its cause is not found.
- The settings change little: over utilisation 0.5 and 0.7 and the stop 0.1 to 0.3 on `ibex.minimal` and `spi_host`, rho of `trial` moves by 0.03 at most with `nldm`, and the iterations go from 190 to 670 (the lower the stop, the more). The default stop is 0.3, the fastest.
- On ASAP7 the tech LEF has no wire resistance or capacitance, so the library has none and `timing.wire = steiner` (hence `trial`) stops with `TIM0403`. The ASAP7 runs used a copy of the tech LEF with the per-micron values of `set_layer_rc` of the OpenROAD-Flow-Scripts platform [@ajayi19] added to each routing layer (the layer `Pad` takes those of `M9`); the library of the repository is unchanged.
- Not run: GT2N (no kit in the repository), a reference for designs above 38 thousand cells (`ibex.full` has the trial time and memory only), detailed routing, and a buffered netlist.

The default wire model stays `none` on both technologies: the best correlation is `none`'s, and `trial` costs more than the map it serves.

### Work budget

The solver charges one work unit per net, per object (movable object and filler) and per bin (the square of the bin count per side) for each iteration (`work_per_iter` in `sc-place`, the charge of `place.global`). The trial stops when the overflow reaches `synth.wire.overflow_stop`, or after the last whole iteration that fits its budget, which is `synth.wire.work_per_cell` units times the number of cells it places; in the second case it gives the note `PLC0408` with the budget, the units per cell, the iteration count and the overflow reached. A budget below one iteration runs none and gives the note. The budget is a count of work, so the result is the same at any thread count. The iterations of a net weigher are not in it (the trial has none). The solver's own `place.global.max_iters` (3000) stays as the last bound.

The budget is per cell because a fixed number stops large designs early: the work to reach the stop grows with the design. A budget of 200 million units ended `cva6` (322 thousand cells) at an overflow of 0.83.

Measured: the units that the trial needs to reach the stop 0.3 (no budget: `synth.wire.work_per_cell` at 10^9, `place.global.max_iters` 100000), release build, utilisation 0.5, the netlists of the PULP corpus variants after `synth.map` with the flow of `bench corpus synth` (inputs of X-TRIAL above; the `default` variants, `snitch_cluster.minimal` and `nvdla.top`), on a shared host at the host's thread count. The wall time of the trial step alone is given for orientation only: the load average of the host went from 4 to 20 during the runs, so it says nothing about speed.

| Technology | Design | Cells | Iterations | Work units | Units per cell | Overflow reached | Wall time (s) |
|---|---|---|---|---|---|---|---|
| sky130 | cvfpu.fp32_fma | 6212 | 156 | 7 860 528 | 1265 | 0.299 | 0.3 |
| sky130 | serial_link | 12542 | 187 | 26 357 463 | 2102 | 0.299 | 0.6 |
| sky130 | ibex.minimal | 17184 | 198 | 33 807 906 | 1967 | 0.298 | 0.7 |
| sky130 | spi_host | 24909 | 225 | 46 836 000 | 1880 | 0.299 | 0.9 |
| sky130 | cv32e40p | 37818 | 225 | 108 987 300 | 2882 | 0.299 | 2.1 |
| sky130 | cva6 | 322310 | 310 | 923 052 590 | 2864 | 0.298 | 17.5 |
| sky130 | nvdla.top | 875044 | 355 | 2 167 281 745 | 2477 | 0.299 | 45.5 |
| sky130 | snitch_cluster.minimal | 1232956 | 379 | 3 168 839 845 | 2570 | 0.298 | 106.8 |
| sky130 | pulp_c910 | 1329417 | 378 | 3 426 251 724 | 2577 | 0.299 | 166.9 |
| asap7 | cvfpu.fp32_fma | 6105 | 160 | 8 053 760 | 1319 | 0.298 | 1.7 |
| asap7 | serial_link | 13449 | 192 | 28 630 080 | 2129 | 0.297 | 9.3 |
| asap7 | ibex.minimal | 18113 | 192 | 34 199 808 | 1888 | 0.298 | 3.6 |
| asap7 | spi_host | 25660 | 234 | 49 806 900 | 1941 | 0.300 | 3.2 |
| asap7 | cv32e40p | 35418 | 221 | 105 569 269 | 2981 | 0.298 | 1.9 |
| asap7 | cva6 | 322583 | 295 | 897 953 450 | 2784 | 0.299 | 19.6 |
| asap7 | nvdla.top | 1100821 | 298 | 2 183 247 830 | 1983 | 0.299 | 48.0 |
| asap7 | pulp_c910 | 1336135 | 312 | 2 881 665 072 | 2157 | 0.299 | 75.1 |
| asap7 | snitch_cluster.minimal | 1471567 | 299 | 2 930 950 191 | 1992 | 0.299 | 103.2 |

Every design reaches the stop, in 156 to 379 iterations. The units per cell lie between 1265 and 2981 over cell counts from 6 thousand to 1.5 million, with no trend in the size: the iterations grow with the design but the cost per cell of an iteration falls, so the work is close to linear in the cells and a per-cell budget is the right form (no logarithmic factor). The default is 6000 units per cell, 2.0 times the largest need (`cv32e40p` on ASAP7, 2981): every design above reaches the stop under it, and a design that needs twice the work of the worst corpus design ends at the budget with the note and its overflow. The factor is ours, a margin over the measurement; it is not a literature value. The budget bounds the trial at about twice the work of the worst measured design per cell, so its time is linear in the cells.

## Evidence

- The timer already gives arrival and required times per vertex, slack per pin, an incremental update and a what-if for moves; the provider adds no timing code besides the gain mode of the timer.
- The timer's steiner wire model and `sc-steiner` exist and are checked against OpenSTA on placed designs (see [Timing correlation](/design/timing/timing-correlation/) and [Steiner trees](/design/timing/steiner-trees/)).
- On ibex-small with sky130 hd, the area-only netlist has no buffers. In NLDM mode its worst slack is -13.98 ns with slews up to 8.8 ns; in the fitted-plane mode it is +5.0 ns with clamped gains; the reference netlist, which is buffered and resized, has -0.19 ns in OpenSTA. Unbuffered fanout, not logic depth, decides the NLDM numbers.
- The work budget is checked by tests in `sc-place` (`tests/it/global.rs`, `mixed.rs`: the note and its message, no note when the stop comes first, the iteration limit still `PLC0401`, bits at 1, 8 and 16 threads) and in `sc-app` (`tests/it/trial_placement.rs`).
- The trial is checked by tests in `sc-app` (`tests/it/trial_placement.rs`, `synth_map.rs`): the command and the provider leave the epoch and the facts unchanged, the positions are the same at 1 and 8 threads, a refresh puts a new buffer at its driver, and `synth.map` (whole and scoped) runs it. The timer on the overlay gives the bits of the timer on the same positions committed (`sc-timing`).
- Wire-load models: [@gopalakrishnan02] analyses why statistical fanout-to-length tables cannot predict a placed net; [@puri02] fits wire delay from placement instead.

## Revisit when

- One delay mode wins the correlation gate on every technology: the others become options only.
- A commercial-grade kit arrives, or GT2N and a wire RC source for ASAP7 do: the wire models are compared again on them.
- The netlist is buffered and sized before the gate is read (`opt.buffer`, `opt.size`), or a design is wire-dominated so that `none` correlates worse than the committed flow: `trial` joins the comparison with a chance to win.
- A design of the corpus needs more than 3000 units per cell to reach the stop, or the schedule or the stop of the solver changes: the default is measured again.
- The trial placement costs more than the mapping it serves, as it does (the table above): `table`, fitted once per design, is the candidate for a cheaper wire model.
- The routing estimate exists: `route` joins the comparison.
