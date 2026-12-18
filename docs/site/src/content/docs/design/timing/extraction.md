---
title: Parasitic extraction
---

## Decision

`route.extract` builds an RC network for every routed net from its wires, vias and pins. It is level-1 table extraction with the pattern tables of the open-source OpenRCX rules files of the reference platforms [@openroad-rcx-code]. The tables are an input: the networks, the storage and the timer do not depend on where they come from.

The extraction computes every term that OpenRCX computes, by the rules of OpenRCX, so that the error of each term against OpenRCX is small and terms cannot cancel. Source lines below are files of OpenRCX at the commit of [@openroad-rcx-code].

- **Wire box.** A DEF path is its centre line widened by half its width and lengthened by its extensions, half the width at both ends by default. The own length of a wire, the boxes of its neighbours, the boxes of the metal above and below, and the resistance use this box, so a wire is its width longer than its centre line. The debug trace of OpenRCX shows it: a path of 6670 on met3 is a shape of `DX=6970`.
- **Wire resistance** is the value per um of row 0 of the table `Metal m RESOVER 0` of the rules file, at the default width of the layer, times the length of the wire box (`getResCapTable` in `extmain.cpp:256-330`, `getShapeRC` in `netRC.cpp:290-400`, `extDistWidthRCTable::getRes` in `extmeasure_res.cpp:347`). OpenRCX has no width term. A wire wider than the default width of its layer has its resistance scaled by the default width over its width, because a wide wire is a parallel set of narrow ones; a narrower wire is not scaled. This differs from OpenRCX only for non-default wires. A via has the resistance of its library row, once per via, as in `getViaResistance` (`netRC.cpp:159`). For sky130 the tech LEF has no via resistance, so the library rows come from the `set_layer_rc -via` values of the platform script [@orfs-sky130hd-setrc]. A metal without a `RESOVER` table takes the library resistance and says so (`EXT0116`).
- **Wire capacitance** comes from the pattern tables, looked up by metal, width, spacing and the metals around the piece. The wire is cut where its neighbourhood changes; each cut piece takes one row per side: the fringe and the coupling column, folded into capacitance to ground.
- **Table lookup** reads a row as OpenRCX does. A spacing at or below the first row gives the first row, and one within 4 nm below the last row or above it gives the last. Between two rows the value is the line through them taken on a 4 nm grid: a segment between two rows writes the points `sep + 4 k` into the slot `(sep + 4 k) / 4` of its computed table, a later segment over an earlier one, and the lookup reads the slot of `spacing / 4` (`mapInterpolate`, `extRCmodel.cpp:239-266`; `getComputeRC`, `643-702`). The value is therefore the point of the grid in the slot, up to 3 nm from the spacing: a spacing of 0.20 um in `Metal 1 UNDER 2` is read at 0.202 um. Rows of 100 and 99 um, which OpenRCX treats as the infinite and an extrapolated distance, are plain rows here (the sky130hd file has none).
- **Metal above and below** is found on a pixel grid, as OpenRCX measures it. Each layer has cells of its pitch across the tracks and its default width along them (`initSearchForNets`, `extFlow.cpp:267-338`; `initPlanes`, `extFlow.cpp:924-975`), counted from the lower left corner of the die (`netRC.cpp:1800`). A shape paints every cell from the one of its lower edge to the one of its upper edge, both included (`gs::box`, `gs.cpp:178-240`). A wire is looked up on the one row of cells that holds its lower edge: the measure sets the extent of the source across the tracks to zero before every lookup (`ur[_dir] = ll[_dir]`, `extmeasure.cpp:1624`), and `gs::getSeq` (`gs.cpp:290-390`) reads one row for such a source. Touching cells are one run that ends one database unit before its last cell (`(end + 1) * resolution + origin - 1`). Only signal shapes across the wire are painted, and all shapes of special wiring (`addShapeOnGS` and `matchDir`, `extFlow.cpp:202-210` and `852-873`; `addNetSboxesGs`, `extFlow.cpp:900-915`). A layer without a pitch or a width has no cells and its metal is taken as it is (`EXT0115`); a layer without a direction takes the smaller pitch across both axes (`EXT0114`). The debug trace of OpenRCX for three nets (a short metal 1, a long metal 2 and a long metal 4 net) has 77 blocks with one context line. Their length under metal agrees within 2 nm with the cells in all 77, against 9 with exact overlaps, when the wire is given its own direction (a block shorter than its width, or a square, does not show it) and a block that also has over-under lines is compared with the union of the metal above and below. The trace does not tell one row from two: both agree on the same blocks. The one row rests on the source lines.
- **Pairs.** OpenRCX measures a pair of neighbouring wires once, with the wire of the lower track as the source. A wire pairs with the wires of the tracks up to `cc_model` (10) away, that is within ten pitches of the layer of its upper edge (`ccThreshold`, `extCC.cpp:136-140`, `695-696`; `cc_model` in `OpenRCX.tcl:152`). The context and the width of the source give the row, and both wires get its fringe and its coupling (`measureRC`, `extmeasure.cpp:2502`, adding to both wire pieces at `2477-2481`). The low side of a wire therefore takes the neighbourhood and the width of its low neighbour at each position, and a supply wire is a source like a signal wire (`noPowerSource` is 0, `extCC.cpp:369`; `botwire` gives box, width and context, `extCC.cpp:178-216`). The neighbourhood of the low neighbour is read only where it is the nearest one. A side with no neighbour within the window takes the own neighbourhood. A wire of the same net is a neighbour that takes the position (`TTTnoInNetCC` is 0, `extCC.cpp:107`), and the row of the pair changes (`_sameNetFlag`, `extmeasure.cpp:2532`): where metal is above or below, each of the two wires gets half the fringe of the row and no coupling (`addRC`, `extRCmodel.cpp:2527-2549`); over the substrate only the lower wire, the source, gets the fringe of the row, and no coupling (`OverSubRC_dist`, `extmeasure.cpp:2382-2386`). Only a same-net wire that runs in the direction of the wire counts, as the grid of a layer holds the wires of one direction. In the trace of a 0.8 um wire the two facing blocks over the same length have the contexts `under M4` (source below) and `under M5` (source the wire).
- **Diagonal capacitance** is the `DIAGUNDER` term, computed in every measured block as OpenRCX does it, not once per wire. A wire that covers several tracks is placed in each of them, with a copy in every track after its first (`placeWire`, `grids.cpp:1635-1668`); as a source it is taken in one of them (below), and as a target in the context it is taken once, in the lowest track it covers within ten tracks of the source track (`Track::getTrackWires`, `Grid::buildDgContext`, `extCC.cpp:522-537` and `615-639`), so a wide supply wire is not walked first at an offset where OpenRCX has it at another one. A source track is walked in two passes (`Grid::couplingCaps`, `extCC.cpp:739-768`). The pass to the high side cuts each wire, taken in the track of its upper edge (`extCC.cpp:377-379`), into the overlaps with the wires of the next ten tracks, nearest track first, and the parts that no such wire overlaps (`Track::findOverlap`, `extCC.cpp:88-285`). The reversed pass cuts each wire in the track of its lower edge into the parts that no wire of the tracks below overlaps, and measures only those. A part of a wire with no neighbour below is therefore measured twice and a part with one once; a block whose two sides are both supply is not measured (`computeAndStoreRC`, `extmeasure.cpp:2404`), and a supply wire as source is measured over its pair blocks with a signal wire above it, where only the target takes the capacitance. In a block, for each metal k from m+1 to m+3, the part that no metal up to and including k covers directly (the pixel cover above) is looked up against the wires of k that run the same way, on the tracks of k from the track of the source outward (0, +1, -1, +2, -2, +3, -3), the track being the target-layer track at the base of the source track (`computeDiag` and `computeDiagOU`, `extmeasure.cpp:1277-1411`; `underFlowStep`, `extmeasure.cpp:1583`; `buildDgContext`, `extCC.cpp:610`). A cursor over the wires of each context track only moves forward, and it is reset at the start of every pass of a source track (`getDgOverlap`, `extmeasure.cpp:2624-2702`; `initTargetSeq`, `extmeasure.cpp:2786`; `extCC.cpp:348-352`), so a block that comes after a block further along the wire loses the positions that the cursor has passed; the blocks of a wire come in the order of the tracks, not along it. The capacitance of an overlap is its length times the fringe of `Metal m DIAGUNDER k` at the gap between the two wires, at the width of the source (`calcDiagRC` of the model of `DIAGMODEL ON`, `extmeasure.cpp:2133-2153`; the overload at `1967` is the second model and also changes the pair coupling). It is ground capacitance of the target wire, and capacitance of both wires when the overlap has 0.1 fF or more and the nets differ (`makeCcap`, `extmeasure.cpp:1922`); the rule is applied per overlap of a block. A supply wire as target takes its positions and has no segment, so the capacitance is dropped. Vias are not in the grid (`addNetShapesOnSearch` skips them and `addViaBoxes`, `extFlow.cpp:678`, has no caller), so they neither take positions nor shadow.
- **Via capacitance** is not extracted. `getViaCapacitance` (`netRC.cpp:203-290`) computes the fringe of the pad, but `setResAndCap` (`netRC.cpp:437-466`) stores it only when `getScaledCornerDbIndex` (`netRC.cpp:1269-1280`) returns a scaled corner, and it returns none whenever `_batchScaleExt` is set, which is its value in `extRCap.h:2684` and is never changed. Two process corners of one model are refused (`RCX-0433`), a rules file with two models crashes OpenRCX, and `-corner_cnt 2` gives the file of one corner. So no run of OpenRCX has via capacitance, and the reference SPEF has none.
- **Coupling** is folded into the capacitance to ground. The database stores no coupling capacitor, so a network has none, and the result says so.
- **Neighbours** are the wires on the same layer within ten pitches of the layer, of any net (a wire of the same net as above), supply and special wires included. Pins and obstructions are not neighbours and not context: OpenRCX paints and searches wires only (`addNetShapesGs`, `addNetSboxesGs`, `extFlow.cpp:875-915`). The power grid is part of the context of every signal net, so it must be in the design when the extraction runs.
- **Layers** are numbered from the bottom: the first routing layer of the library is metal 1 of the rules. The library must have as many routing layers as the rules have metals, otherwise the command stops (`APP1434`).
- **Structure.** The network of a net is a graph of nodes and resistors built from the touching shapes, not from a nearest-wire search. A wire end on nothing stays a node with its resistance and capacitance. A loop is kept as a loop; the timer then times the net with its estimate and says so.
- **Parallel work.** Nets are extracted in parallel, one task per net, largest first. The diagonal pass runs first. It puts the wires in their tracks in parallel (strips of 64 tracks of each layer and direction, one task each, a parallel stable sort of the entries, the starts of the tracks found in chunks), then runs over the tracks of every metal in parallel, one task per track because the cursor belongs to a track, largest first by length. What stays serial in it is the copy that joins the lists of the strips (a memory copy of the entries), the merge of the two lists of track starts (the number of tracks, which grows with the side of the die and not with the wires) and the grouping of the entries by net, one counting sort over a few entries per wire; each net then adds its entries to its nodes. The output is the same at any thread count. Peak memory is the shared neighbour index and the entries of the diagonal pass (materialised for the whole design before the net pass) plus, per thread, the working set of its largest net or of its track of ten tracks on each side.

The same networks are read from and written to SPEF; see [SPEF reader and writer](/design/formats-and-io/spef/). A net with a stored network uses it in the timer in place of its estimate; a net without one keeps the estimate.

## Evidence

The check is `cargo xtask bench timing-correlate --design ibex.minimal --parasitics extracted` (OpenSTA and OpenROAD of `nix develop .#ref`). It extracts the routed DEF of the reference run of the pinned `ibex.minimal` netlist (sky130, 16021 nets) with `route.extract` (rules file of the sky130hd platform, corner tt), and compares per net with the SPEF that OpenRCX wrote for the same DEF. The supply nets are declared before the DEF is read, so the grid is in the design. All 16021 nets are matched by name.

OpenRCX does not report its terms, so the check splits them. The capacitance of a lookup is linear in the columns of the table it picks, and each lookup picks one table, so a run of OpenRCX on a rules file where only one column of one table group is not zero gives that term of every net. Nine such runs add up to the run with the unchanged file (140755.8 fF each, difference 0.000 %), and the check fails when they differ by more than 0.01 % or when the rules file has a `Metal` header it does not know. Ours come from the `terms` parameter of `route.extract`. The error of a term of a net is its difference in fF as a share of the capacitance of the net in the OpenRCX SPEF, so the errors of the terms add up to the error of the net. The sums are over the nets with capacitance that both sides have; the error columns are over the same nets, in percent of the net.

| term (fringe or coupling column) | ours, fF | OpenRCX, fF | sum difference | median abs error | p99 abs error |
|---|---|---|---|---|---|
| over substrate, fringe | 3542.0 | 3595.6 | -1.5 % | 0.01 % | 1.19 % |
| over substrate, coupling | 12526.5 | 12516.2 | +0.1 % | 0.04 % | 2.50 % |
| over metal below, fringe | 11511.9 | 11554.7 | -0.4 % | 0.00 % | 1.81 % |
| over metal below, coupling | 14244.7 | 14185.1 | +0.4 % | 0.00 % | 1.09 % |
| under metal above, fringe | 19038.2 | 19099.4 | -0.3 % | 0.04 % | 2.19 % |
| under metal above, coupling | 39672.0 | 39413.2 | +0.7 % | 0.10 % | 4.69 % |
| over and under metal, fringe | 20165.1 | 20154.4 | +0.1 % | 0.00 % | 2.00 % |
| over and under metal, coupling | 16398.8 | 16297.3 | +0.6 % | 0.00 % | 1.96 % |
| diagonal, fringe | 3909.5 | 3939.9 | -0.8 % | 0.00 % | 2.42 % |

Per net, the total capacitance has a relative error of 0.0026 at the median, 0.0156 at p90, 0.0492 at p99 and 0.3177 at the maximum (signed median +0.0007). The sum over the nets is 141009 fF (ours) against 140756 fF (+0.18 %). The total resistance has a relative error of 0.000001 at the median, 0.0035 at p99 and 0.0155 at the maximum; the sum is 1549.4 kOhm against 1550.0 kOhm (-0.04 %). The check prints the same table for each class of nets: by wire length, by the layer with most wire and by the number of vias. The limits of `bench/reference/timing.toml` hold for every term and class; the limits of the terms, of the resistance and of the OpenSTA median are never looser than the targets of the parity work (a term at most 2 % at the median and 10 % at p99, the resistance 1 % at the median, OpenSTA 10 ps). The check also fails when the terms file lists a net twice or lacks a net of the SPEF of ours that has capacitance.

Slack of the 2398 endpoints that both timers report, in ps:

| comparison | rho | median difference | p99 | max | worst slack |
|---|---|---|---|---|---|
| OpenSTA on our SPEF against OpenSTA on the OpenRCX SPEF | 1.0000 | 3.2 | 9.1 | 11.5 | -565.1 / -559.7 |
| our timer on our networks against OpenSTA on our SPEF | 0.9991 | 21.6 | 65.7 | 70.9 | -626.5 / -565.1 |
| our timer on our networks against OpenSTA on the OpenRCX SPEF | 0.9989 | 25.4 | 71.7 | 77.2 | -626.5 / -559.7 |

The first row compares one timer on two extractions: the difference of the slack that comes from the extraction is 3.2 ps at the median, below the target of 10 ps. The second row compares two timers on the same wires: the delay calculation on stored networks differs by 22 ps at the median, and it makes our timer the more pessimistic one on the worst path. OpenSTA reports no partially annotated driver for either file.

Cost on the routed ibex, extraction step only (the build host, load average 4, three runs each, back to back): at 1 thread 3.9 s wall and 3.9 s of CPU, at 8 threads 0.66 s wall and 4.4 s of CPU (parallel efficiency 0.83). The share of the wall time with at most one thread running is 14 % at 8 threads. Peak memory of the run is 376 MiB with the design alone and 400 MiB with the extraction at 8 threads; at 1 thread the extraction stays below the peak of the design. The SPEF and the terms file are byte for byte the same at 1 and at 8 threads.

Agreement with OpenRCX shows that the extraction is consistent with its tables and rules. It does not show accuracy against the silicon or a field solver: the reference solver and the permittivities that produced the OpenRCX tables are not recorded.

### Known differences

- **Metal above.** The coupling terms of the metal above and of the metal above and below are 0.7 % and 0.6 % above OpenRCX, and the fringe of the substrate term is 1.5 % below. The cause is not found. A wire of the same net was a candidate and the table grid another; each was applied as the source has it and moved the sums, but a residue is left.
- **Short nets.** The tail of the error is in short nets. In the class under 10 um (7884 nets) the net capacitance has a p99 error of 6.7 % and the terms have a p99 of at most 6.4 % (the coupling term of the metal above); the nets of at most two vias (2724 nets) have a p99 of 8.1 %. The worst nets are wires of 0.8 to 2.2 um on metal 1 or a metal 1 and metal 2 pair that have 0.05 to 0.09 fF too much (one of them 0.368 fF against 0.279 fF). The cause is not found.
- **Diagonal term.** The sum is 0.8 % below OpenRCX. Parts that are not done: OpenRCX keeps the wires of one track that have different bases in sub-tracks and walks each as a source and as a target (`getTrackPtr`, `grids.cpp:628-678`; `getNextSubTrack`, `extCC.cpp:302-313`), where one sequence per track is used here; it cuts the wire at the ends of overlapping wires of its own sub-track before it measures it (`extCC.cpp:398-414`); and it takes the first track of a layer from the first DEF track, where the library offset of the layer is used (`extFlow.cpp:316-329`). Their share is not measured.
- **Point wires.** A path of one point has no length and no capacitance; OpenRCX has a box of its width.
- **Non-default rules.** The resistance of a wire wider than the default width is scaled by the width ratio; OpenRCX has no width term. The reference run has no net with a non-default rule, so only a unit test covers the scaling.
- **Delay calculation.** The timer of `siliconcraft` differs from OpenSTA by 22 ps at the median on the same SPEF; it is not an extraction difference.

## Wire estimate against extraction

### Decision

A placed signal net takes its capacitance per um from a table of the kit by its own Steiner length (`sc_timing::wire::c_table`, data in `crates/sc-timing/data/wire_c_<kit>.json`). The rate is piecewise linear in the logarithm of the length between the anchors (the length-weighted mean Steiner length of each bin) and constant beyond the first and the last, so no decision flips at a bin edge. A lookup is one search over the five rows of the table: constant time per net. Every placed estimate reads it through `ParaEnv::unit_at` (the Steiner tree of the timer, the hypothetical net of a move or a stage, the strip bound, the trees of the SPEF writer), so the timer, the repair and the buffering see the same wire. A net split by a buffer is two nets and each part takes the rate of its own length. The table is for data nets: a net of the clock network never reads it and keeps the clock unit RC. The resistance is the layer mean as before.

The knobs: `wire.signal_c_table` is `auto` (the table of the library when its name starts with the name of a stored table) or `none`. An explicit `wire.signal_c_ff_per_um` (with its resistance) or a `wire.signal_layer_range` is the choice of the user and takes the place of the table for every length: the sources compose by precedence (an explicit value, else the layer mean of a range, else the kit table, else the layer mean), stated in the knob reference, and a value never scales the table. An explicit `wire.signal_r_kohm_per_um` alone is allowed while the table applies (the resistance is the user's, the capacitance the table's); without a table it is the pair error `TIM0413`. A kit with no table and no explicit capacitance takes the layer mean and the timer says so (`TIM0442`). The corpus flow on sky130 sets the resistance only (`flow_wire_signal` of `bench/reference/synth.toml` has no capacitance), so it runs the table. The planning of the repair and the buffering reads the same rates as the timer for a net: `StageCalc::wire_rc_per_dbu_at` takes the Steiner length of the net, and the dynamic program of the buffering takes the length of its tree (`StageModel::wire_rc_at`); both go through `WireCtx::unit_at`, the one rule that applies the tables by length to a signal net and never to a clock net. The resistance of signal wires (0.00120565 kOhm per um) and both values of the clock estimate (0.000166281 kOhm per um, 0.214962 fF per um) are the platform values of [@orfs-sky130hd-setrc]; the platform rows `wire_signal` and `wire_clock` stay what the reference tools read.

### Sink stub and resistance by length

A placed signal net of Steiner length `L` with `n` sinks has, besides the wire of its tree,

- a stub at each sink pin: an edge of `wire.signal_r_sink_kohm` and `wire.signal_c_sink_ff` from the place of the pin in the tree to the pin, which carries the pin capacitance (`RcTree::build`; `UnitRc::sink`). It stands for the pin access, the vias down to the pin and the short wire to its shape, which do not grow with the length of the net. The place of the pin stays a node of the tree, so a sink that is also a branch point keeps its branches there and the stub resistance is only on the path to its own pin. The driver has no stub, and neither has a net of the clock network. The strip bound of a high-fanout net adds `n` stub capacitances to its load and one stub resistance to its path;
- a resistance per um by its Steiner length when `wire.signal_r_by_length` gives one: rows `LENGTH:RATE`, read with the interpolation of the capacitance table (linear in the logarithm of the length between rows, the first or last row beyond them). It and `wire.signal_r_kohm_per_um` exclude each other (`TIM0444`); a malformed row is `TIM0445`; a table with no capacitance of the user or the kit is `TIM0446`, and with an explicit capacitance and a layer range `TIM0447`; a net without a length (the clock estimate when it has no knobs of its own) takes the last row.

So a net carries `C = c(L) L + c_sink n` and `R = r(L) L + r_sink n` in total. The defaults are 0 and no table, which is the estimate without these terms. Every reader of a wire builds it through this one tree: the Steiner tree of the timer, the hypothetical nets of a move, a buffer or a stage (`hypothetical_net_of`, which the trial placement of `synthesize`, the stage `buffer`, `optimize` and `timing.report` all read through the timer or `StageCalc`), the strip bound, and the trees of the SPEF writer, where the place of a pin with a stub is an internal node numbered after the Steiner points. The rates per length that plan a repair or a buffer spacing have no stub; the stages they produce are then timed with it.

The values of a kit are the user's, in the flow file of the site (knobs), not in the crate. `cargo xtask wire-rc-fit` fits them per net by least squares on the wire part only: our estimate as SPEF (`io.write_spef` with a flat capacitance, no kit table and no stub; its wire capacitance over the flat rate is the Steiner length of each net, its connections the sinks) against a reference SPEF of the same placed design (an estimate of another tool or the extraction of the routed design; every capacitor of a net, pin capacitances are not in a SPEF, and the sum of its resistors). Nets with a port and the nets named by `--skip` (the clock nets) are left out. The resistance table is fitted through the same interpolation as the timer reads it, its anchors the length-weighted mean lengths of the bins of `--r-edges`. The command prints R2, the RMS error per net and the sum of the model over the sum of the reference for the fit, and with the model frozen for each `--validate` result not used for it, and writes the knob values as lines `NAME=VALUE`.

The sky130 table is fitted on ibex.minimal and cv32e40p.default (the two runs whose per-net extraction is kept), commit 7d1109742, extraction with the OpenRCX rules of the platform; each row of the file lists the nets, the Steiner length and the extracted capacitance of each run:

| Steiner length, um | anchor, um | fF per um |
|---|---|---|
| below 10 | 5.8 | 0.1737 |
| 10 to 30 | 18.4 | 0.1876 |
| 30 to 100 | 64.3 | 0.2033 |
| 100 to 300 | 189.1 | 0.2107 |
| above 300 | 585.4 | 0.2146 |

The rows agree with the per-design rates in the table below (ibex.full has the same shape, 0.183 to 0.222).

#### When to refit

`cargo xtask wire-fit --run DESIGN:COMMIT:FOLDER ... --steiner-c-ff-per-um V --library NAME --extraction TEXT --out FILE` reads the per-net Steiner and extracted capacitance and the clock flag of routed runs, bins the data nets by Steiner length (edges 10, 30, 100 and 300 um by default), and writes the rows with the runs they were pooled from. Refit when the table no longer describes the extraction of the routed nets:

- the router changes (detours change the routed length over the Steiner length),
- the density or the placement style of the corpus changes (the length distribution and the layers used change),
- a new kit, with its own table (the file name and `library` name the kit).

### Published practice

No published procedure for calibrating the unit RC of a placement-stage estimate to routed extraction was found, and no published pre-route estimate with a term per sink pin. What the decision rests on:

- The platform practice is one unit RC per class of net, set by a script from a layer: met1 for signal wires and met3 for the clock [@orfs-sky130hd-setrc]. The flat value of the corpus flow keeps that form and changes a value; the table adds the length.
- A statistical estimate per net class predicts one net badly [@gopalakrishnan02], and a table by length bin is fitted from a placement of the same design [@puri02]. The fit therefore takes the sum over many nets (the total capacitance per unit of length) and is judged by the timing the optimiser sees, not by the error per net. The per-bin table is the one above, fitted on sums over many nets.
- Each pin is reached from the routing layers through an access point and its via [@pao20], and the platform scripts give the estimate of the placed design a resistance per via of each cut layer, apart from the resistance per um of the wires [@orfs-sky130hd-setrc; @orfs-asap7-setrc]. The sink stub is that part of a net: a count of pin accesses times a fixed RC, not a length. Its value is fitted, not taken from a layer, because the layers a pin access uses are not known before routing.
- The resistance per um falls with the length because long nets run on upper, wider layers; the same reason makes the capacitance rate a table by length above. The resistance takes the same table form so that the one interpolation serves both.

### Fit

Inputs: the routed designs of the corpus flow on sky130 (`bench corpus pnr`), extracted by `route.extract` with the OpenRCX rules of the platform (it matches OpenRCX to 0.26 percent median capacitance per net, see above). For each net the Steiner length is the capacitance of the Steiner estimate divided by its unit capacitance. Data nets are the nets without `USE CLOCK` in the routed DEF.

| design | data nets | Steiner length, um | extracted C, fF | C per um of Steiner length, fF | routed over Steiner length | extracted R per um, kOhm |
|---|---|---|---|---|---|---|
| ibex.full | 196 123 | 11 054 738 | 2 396 320 | 0.2168 | 1.043 | 0.00176 |
| ibex.minimal | 13 317 | 570 296 | 118 310 | 0.2075 | 1.045 | 0.00205 |
| cv32e40p.default | 20 541 | 801 325 | 164 842 | 0.2057 | 1.036 | 0.00207 |
| pooled | 229 981 | 12 426 359 | 2 679 472 | 0.2156 | 1.043 | |

Two criteria give the value. The total extracted capacitance over the total Steiner length of the data nets, pooled over the three designs, is 0.2156 fF per um (1.25 times the platform value); the pool is dominated by ibex.full (89 percent of the length). The nets of the 10 worst paths of ibex.full carry about 1.30 times the platform value (0.224), because the long nets, which carry the worst paths, have the higher rate. The flat value of the corpus flow takes the second, because the optimiser works on the worst paths and the flows below close only with it. The rate rises with the net length (fF per um of Steiner length, ibex.full, ibex.minimal, cv32e40p.default):

| Steiner length, um | ibex.full | ibex.minimal | cv32e40p.default |
|---|---|---|---|
| below 10 | 0.183 | 0.179 | 0.170 |
| 10 to 30 | 0.196 | 0.190 | 0.186 |
| 30 to 100 | 0.214 | 0.204 | 0.203 |
| 100 to 300 | 0.218 | 0.212 | 0.210 |
| above 300 | 0.222 | 0.215 | 0.214 |

The routed length is 4 percent above the Steiner length in the sum; the rest of the excess is the rate per um of the routed layers. A fit of the extracted capacitance on the routed length per layer (ibex.full, R2 0.997) gives met1 0.211, met2 0.173, met3 0.259, met4 0.204 and met5 0.272 fF per um; the platform value 0.172375 matches met2 only. The resistance of the estimate is right for met1 and met2 and too high on the upper layers; per net, the extracted resistance is 1.5 to 1.7 times the estimate in the sum and 3.9 times at the median, because of vias and pin stubs.

Clock nets: the extracted capacitance per um of Steiner length is 0.214, 0.205 and 0.209 against 0.214962 of the estimate, so the clock capacitance stays. The extracted resistance per um is 0.00158, 0.00177 and 0.00148 kOhm, 8.9 to 10.7 times the estimate (vias of the tree).

### Timing agreement

The timer on a fixed routed netlist is run on the Steiner estimate scaled to each candidate (the SPEF of the Steiner state with the capacitance of the data nets multiplied, read back into the timer) and compared with the timer on the extracted networks of the same netlist. Setup worst slack, total negative slack and violating endpoints (ps):

| signal C, fF per um | ibex.full | ibex.minimal | cv32e40p.default |
|---|---|---|---|
| extracted | -2100.9 / -15 205 243 / 37 540 | -664.7 / -1715.8 / 4 | -51.4 / -51.4 / 1 |
| 0.1724 (platform) | -10.0 / -10.0 / 1 | 542.7 / 0 / 0 | 748.8 / 0 / 0 |
| 0.2017 (x1.17) | -1385.7 / -3 680 372 / 14 788 | -185.8 / -342.6 / 2 | -33.4 / -33.4 / 1 |
| 0.2079 (x1.206, C per routed um) | -1704.4 / -9 948 901 / 30 203 | -341.6 / -696.2 / 3 | -199.1 / -199.1 / 1 |
| 0.2120 (x1.23) | -1917.1 / -16 184 064 / 36 913 | -445.8 / -1013.7 / 3 | -309.7 / -320.8 / 2 |
| 0.2160 (x1.253) | -2121.1 / -23 872 029 / 42 439 | -545.8 / -1318.7 / 3 | -415.6 / -709.7 / 5 |
| 0.2169 (x1.258, ibex.full sum) | -2165.5 / -25 695 405 / 43 395 | -567.6 / -1385.1 / 3 | -438.7 / -831.7 / 6 |
| 0.2240 (x1.30) | -2537.2 / -42 879 917 / 52 716 | -757.6 / -2075.5 / 4 | -631.7 / -3237.1 / 30 |

No flat value is best on all three designs: the value that matches the extracted slack is about 0.212 to 0.216 on ibex.full (TNS and violators at 0.212, worst slack at 0.216), 0.22 on ibex.minimal and 0.20 on cv32e40p.default. These runs keep the netlist and change only the estimate, so they show the agreement of the two timers on one netlist: 0.224 is above the value that matches the extraction there (ibex.full -2537 against -2101 ps). A flow that sizes for the estimate gives other netlists, and the full flows below decide the value: they end closed on the extracted networks at 0.224 and not at 0.216.

Other candidates, on the same netlists (setup worst slack / TNS, at 0.2169):

- Resistance of the data nets times 1.5: ibex.full -2669.8 / -44 304 650, ibex.minimal -580.4 / -1422.8, cv32e40p.default -447.8 / -887.3. Worse on every design: long nets carry less resistance than a scale gives, and a longer RC shields capacitance. The resistance stays.
- Resistance of the clock nets times 9.5: setup changes by less than 45 ps; hold worst slack goes to -195.5 (ibex.full; extracted +59.1; platform estimate +272.1), 133.5 (ibex.minimal; extracted +188.2; +148.5) and 231.1 (cv32e40p.default; extracted +212.2; +249.3). A scalar does not move hold toward the extraction on all three, so the clock row stays.
- A rate per direction, 0.242 fF per um horizontal and 0.193 vertical (the fit on the routed length per direction, ibex.full), applied with the routed share of each net: ibex.full -2227.7 / -26 872 364, ibex.minimal -826.4 / -2435.2, cv32e40p.default -404.8 / -680.6. It cuts the squared error of the per-net capacitance on the routed length by a third (ibex.full 3.39e6 to 2.24e6 fF squared) and agrees no better with the extracted timing than the flat 0.2169.

The timer already has a layer-aware estimate: `wire.signal_layer_range` takes the mean of the layer values of each direction from `layer_rc`. For sky130 the tech LEF gives 0.0861 fF per um horizontal and 0.0805 vertical, about half of the platform value, so it is not a model for closure, and no kit table of the fitted layer rates exists. The per-direction rows above indicate no gain in timing agreement over the flat value; that is an emulation with the routed share of each net, not the Steiner share.

### Flow

Full flows of `bench corpus pnr` (ibex.minimal, cv32e40p.default) and of the flow on ibex.full from the netlist (placement, clock tree, global and detailed routing to zero violations, extraction, 8 threads), with the platform signal capacitance (0.172375), the pooled value 0.216 and the decision 0.224. Setup is worst slack / TNS / violating endpoints in ps; hold is worst slack in ps. "Steiner" is the timer on the estimate at the end of the flow (the same netlist and placement as the routed design), "extracted" the timer on the networks of `route.extract` of the routed design.

| ibex.full | 0.172375 | 0.216 | 0.224 |
|---|---|---|---|
| setup, Steiner | +21.4 / 0 / 0 | +16.5 / 0 / 0 | +19.2 / 0 / 0 |
| hold, Steiner | +270.0 | +171.7 | +236.7 |
| setup, extracted | -2100.9 / -15 205 243 / 37 540 | -363.1 / -22 688 / 106 | +302.1 / 0 / 0 |
| hold, extracted | +59.1 | +34.8 | +68.9 |
| design rule violations at the end | 3 | 0 | 1 |
| detailed-route violations | 0 | 0 | 0 |
| detailed-route iterations to zero | 53 | 35 | 53 |
| wire, m | 14.603 | 14.455 | 14.415 |
| vias | 2 090 834 | 2 082 168 | 2 070 485 |
| buffers (cells `buf`, `dlygate`) | 15 401 | 17 375 | 17 556 |
| cell area, um2 | 2 469 277 | 2 418 668 | 2 460 380 |
| clock tree buffers | 23 245 | 21 210 | 20 380 |

| ibex.minimal | 0.172375 | 0.216 | 0.224 |
|---|---|---|---|
| setup, Steiner | +545.0 / 0 / 0 | +19.7 / 0 / 0 | +59.0 / 0 / 0 |
| hold, Steiner | +145.2 | +126.0 | +119.2 |
| setup, extracted | -664.7 / -1715.8 / 4 | +98.7 / 0 / 0 | +323.5 / 0 / 0 |
| hold, extracted | +188.2 | +154.7 | +187.1 |
| design rule violations at the end | 0 | 0 | 0 |
| detailed-route violations | 0 | 0 | 0 |
| detailed-route iterations to zero | 7 | 9 | 9 |
| wire, m | 0.661 | 0.665 | 0.659 |
| vias | 123 648 | 124 819 | 124 606 |
| buffers | 835 | 952 | 956 |
| cell area, um2 | 119 900 | 120 888 | 121 283 |
| clock tree buffers | 705 | 676 | 706 |

| cv32e40p.default | 0.172375 | 0.216 | 0.224 |
|---|---|---|---|
| setup, Steiner | +749.5 / 0 / 0 | +19.2 / 0 / 0 | +226.4 / 0 / 0 |
| hold, Steiner | +226.0 | +231.6 | +251.8 |
| setup, extracted | -51.4 / -51.4 / 1 | +287.2 / 0 / 0 | +877.3 / 0 / 0 |
| hold, extracted | +212.2 | +207.6 | +233.0 |
| design rule violations at the end | 0 | 0 | 0 |
| detailed-route violations | 0 | 0 | 0 |
| detailed-route iterations to zero | 8 | 10 | 9 |
| wire, m | 0.907 | 0.906 | 0.906 |
| vias | 172 051 | 171 889 | 172 117 |
| buffers | 764 | 853 | 828 |
| cell area, um2 | 162 272 | 163 732 | 164 011 |
| clock tree buffers | 489 | 466 | 454 |

The cell area counts the instances of the routed DEF except tap, fill and decap cells, with the sizes of the LEF; vias of ibex.full are counted by name in the DEF. The remaining design rule violation of ibex.full at 0.224 is one transition the repair has no move for (`repair_last`: DRV 2 489 to 1); the platform value leaves 3.

At 0.224 the Steiner estimate at the end of the flow is below the extracted slack on every design (the optimiser sized for larger loads than the routed wires carry on most nets), and at 0.216 it is above it on ibex.full by 380 ps: the nets that carry the worst paths of ibex.full have more capacitance per um than the pool. The smaller designs close at every value.

The time of the opt steps (`trees`, `drc_coarse`, both rebuffer steps, `repair`, `repair_legal`, `repair_last` and the four timing steps) was measured on a shared host at load 5 to 100: ibex.full 84 s (0.172375), 91 s (0.216) and 294 s (0.224), ibex.minimal 12, 7 and 10 s, cv32e40p.default 11, 8 and 21 s, so it is good to an order of magnitude only.

### Sink stub against a reference estimate

Measured with the timer and a reference timer on the same netlists and placements (a reference estimate on a 2 nm class kit; its values stay with the site): with the same parasitics read into both, the two timers agree to a few ps per endpoint, so the difference of the slack is the estimate. Our Steiner length per net equals the reference route length. A flat rate per um leaves the wire capacitance of high-fanout nets driven by weak cells low, and a flat resistance per um leaves short nets with too little and long ones with too much. The netlists are Ibex, about 11 000 signal nets each, placed by our flow and by the reference tool. A per-net fit of the reference with a rate and a sink term (`cargo xtask wire-rc-fit` on one result, frozen, checked on three others) explains the capacitance and the resistance of the held-out nets better than a rate alone, and the resistance table by length explains the resistance better again (R2 up by about 0.02). With the fitted knobs, on four held-out results, the spread of the per-endpoint slack difference falls to 45 to 60 percent of what it was and the difference at the worst endpoint by 40 to 80 percent; the same terms written into a SPEF of the estimate and read back give the same endpoints within a few ps. The resistance table gives no further gain at the endpoints on these results. The rest is per-net scatter that a linear model cannot follow (the reference estimates some long high-fanout nets above the line) and a small delay calculation difference. With the stub and the table unset, the estimate is the flat rate per um, bit for bit (a zero stub adds no node).

What would change it: a reference whose per-net capacitance or resistance does not grow linearly with the sinks (a fit with R2 near that of the rate alone), or a router of our own whose extraction gives the stub per layer; then the stub moves into the layer model.

## Revisit when

Tables from a field solver on published process data exist for a platform. The extraction could then be compared with a solver, not with another extractor.

The estimate becomes a length- and layer-dependent model (the one delay model for buffered nets), or another design shows a rate of the worst paths far from 0.224 fF per um: the fit of the wire estimate is then run again on the corpus. A kit whose reference estimate or extraction changes (another stack, corner or router) refits its sink stub and resistance table with `cargo xtask wire-rc-fit`.
