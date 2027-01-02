---
title: Parasitic extraction
---

## Decision

`route.extract` builds an RC network for every routed net from its wires, vias and pins. It is level-1 table extraction with the pattern tables of the open-source OpenRCX rules files of the reference platforms [@openroad-rcx-code]. The tables are technology data of the kit: `lib.build` reads the rules file once (`rcx_rules`), checks its metals against the routing layers of the technology LEF, and stores the tables in the library, as part of its input hash and its identity (`Library::rcx_rules`, parsed at the build and at the load, never per call). `route.extract` and the commands that extract take them from the loaded library; its parameter `rules` is an override for another file. The networks, the storage and the timer do not depend on where the tables come from.

The extraction computes every term that OpenRCX computes, by the rules of OpenRCX, so that the error of each term against OpenRCX is small and terms cannot cancel. Source lines below are files of OpenRCX at the commit of [@openroad-rcx-code].

- **Wire box.** A DEF path is its centre line widened by half its width and lengthened by its extensions, half the width at both ends by default. The own length of a wire, the boxes of its neighbours, the boxes of the metal above and below, and the resistance use this box, so a wire is its width longer than its centre line. The debug trace of OpenRCX shows it: a path of 6670 on met3 is a shape of `DX=6970`.
- **Wire resistance** is the value per um of row 0 of the table `Metal m RESOVER 0` of the rules file, at the default width of the layer, times the length of the wire box (`getResCapTable` in `extmain.cpp:256-330`, `getShapeRC` in `netRC.cpp:290-400`, `extDistWidthRCTable::getRes` in `extmeasure_res.cpp:347`). OpenRCX has no width term. A wire wider than the default width of its layer has its resistance scaled by the default width over its width, because a wide wire is a parallel set of narrow ones; a narrower wire is not scaled. This differs from OpenRCX only for non-default wires. A via has the resistance of its library row, once per via, as in `getViaResistance` (`netRC.cpp:159`). For sky130 the tech LEF has no via resistance, so the library rows come from the `set_layer_rc -via` values of the platform script [@orfs-sky130hd-setrc]. A metal without a `RESOVER` table takes the library resistance and says so (`EXT0116`).
- **Wire capacitance** comes from the pattern tables, looked up by metal, width, spacing and the metals around the piece. The wire is cut where its neighbourhood changes; each cut piece takes one row per side: the fringe and the coupling column, folded into capacitance to ground.
- **Table lookup** reads a row as OpenRCX does. A spacing at or below the first row gives the first row, and one within 4 nm below the last row or above it gives the last. Between two rows the value is the line through them taken on a 4 nm grid: a segment between two rows writes the points `sep + 4 k` into the slot `(sep + 4 k) / 4` of its computed table, a later segment over an earlier one, and the lookup reads the slot of `spacing / 4` (`mapInterpolate`, `extRCmodel.cpp:239-266`; `getComputeRC`, `643-702`). The value is therefore the point of the grid in the slot, up to 3 nm from the spacing: a spacing of 0.20 um in `Metal 1 UNDER 2` is read at 0.202 um. Rows of 100 and 99 um, which OpenRCX treats as the infinite and an extrapolated distance, are plain rows here (the sky130hd file has none).
- **Metal above and below** is found on a pixel grid, as OpenRCX measures it. Each layer has cells of its pitch across the tracks and its default width along them (`initSearchForNets`, `extFlow.cpp:267-338`; `initPlanes`, `extFlow.cpp:924-975`), counted from the lower left corner of the die (`netRC.cpp:1800`). A shape paints every cell from the one of its lower edge to the one of its upper edge, both included (`gs::box`, `gs.cpp:178-240`). A wire is looked up on the one row of cells that holds its lower edge: the measure sets the extent of the source across the tracks to zero before every lookup (`ur[_dir] = ll[_dir]`, `extmeasure.cpp:1624`), and `gs::getSeq` (`gs.cpp:290-390`) reads one row for such a source. Touching cells are one run that ends one database unit before its last cell (`(end + 1) * resolution + origin - 1`). Only signal shapes across the wire are painted, and all shapes of special wiring (`addShapeOnGS` and `matchDir`, `extFlow.cpp:202-210` and `852-873`; `addNetSboxesGs`, `extFlow.cpp:900-915`). A layer without a pitch or a width has no cells and its metal is taken as it is (`EXT0115`); a layer without a direction takes the smaller pitch across both axes (`EXT0114`). The debug trace of OpenRCX for three nets (a short metal 1, a long metal 2 and a long metal 4 net) has 77 blocks with one context line. Their length under metal agrees within 2 nm with the cells in all 77, against 9 with exact overlaps, when the wire is given its own direction (a block shorter than its width, or a square, does not show it) and a block that also has over-under lines is compared with the union of the metal above and below. The trace does not tell one row from two: both agree on the same blocks. The one row rests on the source lines.
- **Pairs.** OpenRCX measures a pair of neighbouring wires once, with the wire of the lower track as the source. A wire pairs with the wires of the tracks up to `cc_model` (10) away, that is within ten pitches of the layer of its upper edge (`ccThreshold`, `extCC.cpp:136-140`, `695-696`; `cc_model` in `OpenRCX.tcl:152`). The context and the width of the source give the row, and both wires get its fringe and its coupling (`measureRC`, `extmeasure.cpp:2502`, adding to both wire pieces at `2477-2481`). The low side of a wire therefore takes the neighbourhood and the width of its low neighbour at each position, and a supply wire is a source like a signal wire (`noPowerSource` is 0, `extCC.cpp:369`; `botwire` gives box, width and context, `extCC.cpp:178-216`). The neighbourhood of the low neighbour is read only where it is the nearest one. A side with no neighbour within the window takes the own neighbourhood. A wire of the same net is a neighbour that takes the position (`TTTnoInNetCC` is 0, `extCC.cpp:107`), and the row of the pair changes (`_sameNetFlag`, `extmeasure.cpp:2532`): where metal is above or below, each of the two wires gets half the fringe of the row and no coupling (`addRC`, `extRCmodel.cpp:2527-2549`); over the substrate only the lower wire, the source, gets the fringe of the row, and no coupling (`OverSubRC_dist`, `extmeasure.cpp:2382-2386`). Only a same-net wire that runs in the direction of the wire counts, as the grid of a layer holds the wires of one direction. In the trace of a 0.8 um wire the two facing blocks over the same length have the contexts `under M4` (source below) and `under M5` (source the wire).
- **Diagonal capacitance** is the `DIAGUNDER` term, computed in every measured block as OpenRCX does it, not once per wire. A wire that covers several tracks is placed in each of them, with a copy in every track after its first (`placeWire`, `grids.cpp:1635-1668`); as a source it is taken in one of them (below), and as a target in the context it is taken once, in the lowest track it covers within ten tracks of the source track (`Track::getTrackWires`, `Grid::buildDgContext`, `extCC.cpp:522-537` and `615-639`), so a wide supply wire is not walked first at an offset where OpenRCX has it at another one. A source track is walked in two passes (`Grid::couplingCaps`, `extCC.cpp:739-768`). The pass to the high side cuts each wire, taken in the track of its upper edge (`extCC.cpp:377-379`), into the overlaps with the wires of the next ten tracks, nearest track first, and the parts that no such wire overlaps (`Track::findOverlap`, `extCC.cpp:88-285`). The reversed pass cuts each wire in the track of its lower edge into the parts that no wire of the tracks below overlaps, and measures only those. A part of a wire with no neighbour below is therefore measured twice and a part with one once; a block whose two sides are both supply is not measured (`computeAndStoreRC`, `extmeasure.cpp:2404`), and a supply wire as source is measured over its pair blocks with a signal wire above it, where only the target takes the capacitance. In a block, for each metal k from m+1 to m+3, the part that no metal up to and including k covers directly (the pixel cover above) is looked up against the wires of k that run the same way, on the tracks of k from the track of the source outward (0, +1, -1, +2, -2, +3, -3), the track being the target-layer track at the base of the source track (`computeDiag` and `computeDiagOU`, `extmeasure.cpp:1277-1411`; `underFlowStep`, `extmeasure.cpp:1583`; `buildDgContext`, `extCC.cpp:610`). A cursor over the wires of each context track only moves forward, and it is reset at the start of every pass of a source track (`getDgOverlap`, `extmeasure.cpp:2624-2702`; `initTargetSeq`, `extmeasure.cpp:2786`; `extCC.cpp:348-352`), so a block that comes after a block further along the wire loses the positions that the cursor has passed; the blocks of a wire come in the order of the tracks, not along it. The capacitance of an overlap is its length times the fringe of `Metal m DIAGUNDER k` at the gap between the two wires, at the width of the source (`calcDiagRC` of the model of `DIAGMODEL ON`, `extmeasure.cpp:2133-2153`; the overload at `1967` is the second model and also changes the pair coupling). It is ground capacitance of the target wire, and capacitance of both wires when the overlap has 0.1 fF or more and the nets differ (`makeCcap`, `extmeasure.cpp:1922`); the rule is applied per overlap of a block. A supply wire as target takes its positions and has no segment, so the capacitance is dropped. Vias are not in the grid (`addNetShapesOnSearch` skips them and `addViaBoxes`, `extFlow.cpp:678`, has no caller), so they neither take positions nor shadow.
- **Via capacitance** is not extracted. `getViaCapacitance` (`netRC.cpp:203-290`) computes the fringe of the pad, but `setResAndCap` (`netRC.cpp:437-466`) stores it only when `getScaledCornerDbIndex` (`netRC.cpp:1269-1280`) returns a scaled corner, and it returns none whenever `_batchScaleExt` is set, which is its value in `extRCap.h:2684` and is never changed. Two process corners of one model are refused (`RCX-0433`), a rules file with two models crashes OpenRCX, and `-corner_cnt 2` gives the file of one corner. So no run of OpenRCX has via capacitance, and the reference SPEF has none.
- **Coupling** is folded into the capacitance to ground. The database stores no coupling capacitor, so a network has none, and the result says so. The [extraction from a neighbourhood model](#extraction-from-a-neighbourhood-model) keeps them.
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

## Extraction from a neighbourhood model

### Decision

`sc-extract` has a second source of resistance and capacitance beside the pattern tables: a neighbourhood model, a type that implements the trait `WireModel` (`extract_model`). A library built with an [interconnect model file](/design/formats-and-io/interconnect-model/) is extracted with that model, in every command that extracts ([Wire data from one file](/design/timing/rc-data/)). For another library the tables are the default, and `route.extract` with `model`, `model_corner` and `temp_c` reads a file instead (`FileModel`).

The tables look up each side of a wire alone, know only which metal is above and below, and give a coupling that is folded into ground. A model of whole neighbourhoods is asked for more and answers more:

| Question for a straight piece of wire | Answer, per um of wire |
|---|---|
| metal, width and mask of the wire | resistance in kOhm at a temperature |
| gap, width and mask of the nearest wire on the left and on the right, or none | coupling to the left and to the right in fF |
| all metal of the next layer below and above that has a say, of every net, as rectangles by their place across and along the piece, with their masks | the coupling to each rectangle |
| the metal two layers away as rectangles, and the mean width and spacing of the wires three layers away | for each side: coupling to each of these layers, the part of each rectangle, and the capacitance to what lies behind, which is ground |
| an end of the metal: where it is, how long the metal has this width, and the metal of its own layer ahead of it | a charge in fF to each side, to each rectangle around and to each one ahead, which can be below 0, and by how much the metal is longer than drawn |
| for a metal: nothing more | how far in um any neighbour acts past its end, and the least gap at which it does |
| an end of a neighbour: the wire with both gaps there, the metal of the next layers around it, and the distance to the metal that faces it | how far in um it acts past its end |
| for a via: the metal below, the size of a cut and the pads around it | resistance of one cut, divided by the number of cuts |
| for the cut of a via, on both metals: the gap to other nets on both sides of the wires of the layer, the distance to other nets ahead of an end of the metal there, the part of the cut that stands on a pin of the net, how wide that pin is and how far it goes past the cut | what the cuts add to the capacitance of the two metals, in fF |

- **Interface.** It is a trait with one function per question, not a list of the known sources: a test gives closed formulas, and a reader of a model file needs no knowledge of the extraction. The tables do not implement it. OpenRCX pairs two wires with the neighbour as the source and paints the context on a pixel grid, which these questions cannot say, and its results have to stay as they are; so there are two entry points that share the graph of the net, the neighbour index and the folding of the diagnostics. The left side is the side of the lower coordinate, and a side with no wire within the reach the model states has none.
- **Metal.** The capacitance is that of the metal of the net, each spot once. The segments of a layer that touch, their extensions, the square patches and the pads of the vias are joined and cut again into straight strips that do not lie on each other (`strips.rs`), and what follows is about these strips. A pad inside its wire changes nothing, one that reaches past the end makes the wire longer, and a wider one is a wide stretch of its own. A piece without a wire, as a pad alone, runs along its longer side, or along the shorter one when its width would else be below that of a wire. At a corner or a branch the direction with more length has the common metal. The stretch of the other direction goes to it where at least half of the width is covered; a smaller overlap stays in both, so that no sliver is left that is narrower than any wire. The pads of the other nets, supply nets included, are neighbours and crossing metal like wires. A pad without a mask has that of the wire it lies on. The strips of all nets are made first; they are what a net asks about and what the other nets see.
- **Ends.** An end is where the joined metal of a net really ends. A cut between two strips, a branch and a corner are none, also where a path reaches up to half of its width past its corner, and a wire with a pad at its end has one at the far side of the pad. One that lies in a pin of the net on its layer, or stops at the edge of one, is none either: the pin goes on. At the other ends the model says what the end has to each side and to each rectangle around the piece there, beside what the length of the piece has. It goes to the node of the end. All metal of the layer past the end is ahead of it and not beside the wire, as far as the model says that it counts: the end has a charge to each such rectangle, which goes to its net, and less to what is around it. Metal beside the wire that goes on past the end is no metal ahead, also where another shape of its net continues it, as the rail of the next cell. Near an end some metal gets less than an endless wire would give it, so such a charge can be below 0 and is taken from what the wire has to the same net. A net that is below 0 over the whole wire gets nothing and ground the difference. Where the sum to ground is then below 0 itself, as for a short pad, it is 0 and the couplings of the net give what is missing, each by its size. So the total stays what the model says, and `EXT0123` gives both sums. Only a total below 0 is 0, which it says too. A layer without these numbers is reported with the number of its ends (`EXT0124`).
- **Neighbours past their ends.** A strip of another net that runs along the wire acts past its ends before the wire is cut there. How far is a question of its own for each end: it has the wire with both gaps as they are at that end, the metal on the two next layers around it, and how far it is to the next metal in line with the neighbour, of any net, pins and obstructions too. Where the model has no answer for one, it acts as drawn, and `EXT0138` counts it. The nearest strip counts, as drawn or past its end, and two in line that would act on the same place meet in the middle. A strip that ends before the wire begins can be nearly in line with it, closer to its side than two wires can be beside each other; past its end it is taken at the least gap of the layer, for a model file the smallest spacing (`EXT0125` gives the length of wire this happens to). So is metal drawn that close beside a wire, whose coupling is then too low (`EXT0126`): a model has no value there, and a wire without any capacitance would be worse. A strip that runs towards the wire, a strip of the same net and the metal of other layers act as drawn.
- **Cells.** The pins of placed cells on routing layers and their obstructions are metal beside a wire, across it, and past its ends, as placed (`cells.rs`). A pin of another net couples to that net. A supply pin without a net, as that of a cell without logic, has the supply net of its name, the same rule as in the [checker](/design/routing/rule-checker/); an obstruction and any other pin without a net are ground. The capacitance of the pins of the net itself is that of the cell, which the cell library gives, so neither they nor routed metal inside one on the same layer count: a pad that lands inside a pin adds nothing, and an end inside one has no capacitance. Of metal that a pin covers in part, the faces up and down count by the free part of the width. A free edge counts whole: all charge to the neighbour on that side leaves from it. An edge inside a pin has none. What an end adds to a side comes for the most part from its face, so a free edge has of it what the width has, where the pin stops as well. Where the pin goes on past the end, the free edge is the side of a step and has none. The pins still shield the wires of their net like its own metal. An obstruction with the spacing 0 stands for no metal, because others may touch it: it is left out and counted by layer (`EXT0128`). The library keeps which ones these are. A shape without a mask on a layer with several is taken on the other mask than the wire beside it, and when it crosses on the one that the next shape along the wire does not have (`EXT0127`): without that a whole stretch of wire would have no answer. The shapes of cells do not change the resistance of a wire. The shape of an I/O pin of the design is routed metal of its net: no library has its capacitance. Routing blockages are not counted.
- **Next layers.** The metal of the two adjacent layers is no cut point. Each piece is asked for with all of it, as far as the model says that it has a say, also before and past the piece and beside the wire. So metal that stops beside a wire, runs along it or covers a part of its width is what it is, and a pad at the end of a wire sees what is under the wire behind it. The pieces of a wire add up to the whole, wherever it is cut.
- **Own metal.** The metal of the net itself on all these layers is part of the question, because it shields, and what goes to it is no capacitance: both have one voltage. The coupling between two conductors comes from the shapes only, so nothing else has to change.
- **Second and third layers.** The metal two layers below and two above a wire shows through the openings of the next layer. The model gets its rectangles as far as it says that they count, and gives the coupling to the layer and how much of a plate each rectangle is; the nets get it by these parts. Of the wires three layers away it gets the mean width and spacing around the piece, where it matters what is there, and their nets get the coupling by area. A layer that runs in the direction of the next one is not treated this way, because the rule is for layers that cross in turn: it is a plate, and `EXT0129` names the two layers. A model that knows no second layer takes each as a plate, which is ground, and `EXT0130` says so. One that lacks single layers has a plate on that side only, and `EXT0130` gives layer, reason and length of wire.
- **Resistance** is that of the wires of the graph, with the neighbours as drawn. A wire has the length of its metal, but where its end lies on another wire of the net only that up to the node, so that a joint counts once.
- **Cuts.** A wire is cut where the nearest wire on a side changes its net, gap, width or mask, and a long stretch into pieces of one length, at most four times the longer of 1 um and four pitches of the adjacent metals. That keeps the rectangles of a question few and changes no value.
- **Sharing.** Coupling to the side goes to the net of the neighbour, and that to a rectangle to its net. A supply net is a net like the others here: it has no network, but the coupling to it has its name. Half of the capacitance of a piece goes to each end node of its resistor.
- **Same net.** A wire of the same net beside a wire counts only when it runs in the same direction and does not touch it. It shields, and the coupling to it is dropped.
- **Result.** `Extraction` has for each net the ground capacitance and a list of couplings (node, other net, fF). One supply net of a large block can have many of these, so the caller says what it needs: with `Keep::Nets` the list of each net is added up by other net and by node when the net is done. All sums, the folded form and the pairs are the same. What needs each coupling with its node then gives the error `EXT0132` and never an empty list. `route.extract` keeps the nodes only for `spef`. Nothing else reads them: the database, the timer, `nets` and `coupling` need the sums. `io.write_spef` writes the stored form and says that it has no coupling capacitors (`APP1495`). Each net has its own view: two wires beside each other are two questions with two neighbourhoods, and the answers are close but not equal. `folded` adds the view of a net to its ground, the form that the database stores and the timer reads. `pairs` gives a pair of nets one value, the mean of the two views, or the one view there is; `pairs_text` writes it as a table. `coupled_nets` gives networks with capacitors between nodes of both nets, one at a time, and `sc_cmd_io::write_spef_nets` writes them as a SPEF file net by net (`coupled` is the same for all nets at once). Each pair is matched once for each of its two nets, from the same two views in the same order, so both get the same bits. Beside the extraction the file needs 8 bytes for each node, 4 bytes for each neighbour net of each net (12 while the list is made), the names of the nets, and the networks and the text of one batch: about 130,000 capacitors, resistors and nodes for each thread. A net with more is written by itself: its network is there as a whole and its text in parts. So the memory does not go with the size of the file, which has each coupling twice and can be many times larger than the extraction. The database stores no coupling capacitors, so `route.extract` stores the folded form and writes the others itself (`nets`, `coupling`, `spef`), and `io.write_spef` writes none.
- **No answer.** A model refuses a question with a reason. The piece then has no capacitance (`EXT0118`) or takes the resistance of the library (`EXT0119`, for a via `EXT0120`); the diagnostic names net, layer, reason and length, folded over the nets. The result has the length of the wires of each layer and the lengths without an answer, and `EXT0121` gives them in percent. A value that is negative or not finite counts as no answer.
- **Masks.** The database keeps the DEF `MASK` of every wire, and it is part of the question; 0 is no mask. A mask above 3 is not asked for and counts as no answer.

The adapter of the model file (`file_model.rs`) makes these choices:

- **Layers** are matched by name, never by position. A routing layer without a wire layer of its name in the file stops the command (`EXT0004`); `layer_map` gives other names or leaves a layer out.
- **Next layer.** What the file knows is for the next routing layer of the file. Where that is not the next metal of the design, a warning says so (`EXT0122`), and pieces with metal on that side have no answer. A layer of the file that the design does not use has no metal.
- **Second and third layers** are those of the file, which holds how far their wires act. Where that metal of the design is another one, it is a plate (`EXT0130`).
- **Ahead of an end.** Where the file has no patterns of metal ahead of an end, or none with a result, the end is asked for with nothing ahead of it and keeps the rest of its capacitance (`EXT0133` gives the layer, the reason and the number of ends).
- **Masks.** A shape of the next layer without a mask on a layer with several gets the one that the next shape along the wire does not have.
- **Neighbours** have their own width for what is made of them, the etch and the bottom: the width of all metal of the net that touches there. The charge is that of the patterns, where a neighbour is as wide as the wire. A wire is cut where this width changes, but only on a layer where the file has an etch or a bottom that goes by the width: a cut for nothing would give an end another last piece, and so another value.
- **Reach** is ten of the smallest pitches of the layer, as the window of the tables.
- **Vias** have the pads of their definition as the metal around a cut. A wire that goes on past the pad is not counted, so a via whose resistance falls with its cover is on the high side.
- **The capacitance of a cut** is asked for after that of the wires, with what is around the first cut of the via on both metals. A gap is from the edge of the metal of the net there, wire, pad or pin, whichever is further out, to the nearest metal of another net that is beside the cut. Metal ahead counts straight ahead of the cut, over the width of the cut, when it begins at the end of the metal of the net or after it; metal that goes on by more than two cuts has no end there. Of a cut that stands on a pin in part the model gets that part. What the cuts add goes half to each of the two nodes, and there to the same nets as what the wires have. Three things are not counted: other metal of the net beside the cut, which would shield it, a neighbour that is beside the pad and ends before the cut, and that more than one cut lies in a via.

### Evidence

The bookkeeping is checked with a model of closed formulas on hand-made wires in both directions (`tests/it/model.rs` of `sc-extract`): the sides, the cuts, the rectangles, the ends, the masks and the uncovered length are compared with hand calculations. This says nothing about the accuracy of a capacitance, which is that of the model.

The result is the same at 1 and at 8 threads.

Cost on the routed ibex with a model file of its technology, the whole run with the extraction as its last step (a host with 48 CPUs, load 17 to 18 before the start; one run at 1 thread, two at 8):

| | 1 thread | 8 threads |
|---|---|---|
| Wall time | 859 s | 112 and 112 s |
| CPU time | 855 s | 883 and 886 s |
| Peak memory of the run | 360 MiB | 668 and 679 MiB |

The same run without the extraction takes 0.6 s and 277 MiB at its peak, so the parallel efficiency of the extraction is 0.96. Each further thread adds about 45 MiB. What a thread keeps has a bound: 512 wires made ready (`KEPT` in `file_model.rs`) of less than 200 kB each. The tables take about 4 s of CPU for the same block, so the model costs about 200 times as much.

### Known limits

- Where a model file lets the thickness of a layer follow the density of the metal around (`thickness_change`), that is not applied: the resistance and the capacitance are for the nominal thickness, and the warning `RCM0305` names the layers.
- Only the nearest wire on each side is in the question. What lies beyond the third layer below and above is a plate or nothing, as the model has it.
- The walls of the cuts of a via are one number in the model. They go to the metal around in the parts that the wires and pads at the via have theirs, which is an estimate. With tables they have no capacitance.
- The length of metal on the next layer counts, and metal past the reach of the model is not seen. A row of shapes that touch and go on there is taken as shorter than it is, as the rails of cells.
- Around an end the metal on the next layers is searched over the full width near the end only. Further out, as far as an end sees such metal, the search is as wide as the wire. So a shape that lies further out and beside the line of the wire is not seen, and the gap in front of a row of metal there is taken too large. What this limit and the one above change cannot be told apart: it depends on which one is looked at first.
- A neighbour that ends where the wire does counts as one that goes on past it. Two short pads beside each other have another coupling than that.
- That a neighbour past its end acts at the smallest spacing when it lies closer to the line of the wire is an assumption. No measurement backs it.
- `folded` and `pairs` do not add up to the same capacitance of a net, because a pair has the mean of two views.

### What would change it

A database that stores coupling capacitors would take the result of `coupled`.

## Wire estimate against extraction

### Decision

A placed signal net takes its capacitance per um from a table of the kit by its own detoured Steiner length (the Steiner length times the detour factor of its sink count, below) (`sc_timing::wire::c_table`, data in `crates/sc-timing/data/wire_c_<kit>.json`). The rate is piecewise linear in the logarithm of the length between the anchors (the length-weighted mean Steiner length of each bin) and constant beyond the first and the last, so no decision flips at a bin edge. A lookup is one search over the five rows of the table: constant time per net. Every placed estimate reads it through `ParaEnv::unit_at` (the Steiner tree of the timer, the hypothetical net of a move or a stage, the strip bound, the trees of the SPEF writer), so the timer, the repair and the buffering see the same wire. A net split by a buffer is two nets and each part takes the rate of its own length. The table is for data nets: a net of the clock network never reads it and keeps the clock unit RC ("Clock nets" below). The resistance has its own source, the layers of the library ("Resistance per segment" below).

The knobs: `wire.signal_c_table` is `auto` (the table of the library when its name starts with the name of a stored table) or `none`. An explicit `wire.signal_c_ff_per_um` or a `wire.signal_layer_range` is the choice of the user and takes the place of the table for every length: the sources compose by precedence (an explicit value, else the layer mean of a range, else the kit table, else the layer mean), stated in the knob reference, and a value never scales the table. The resistance and the capacitance are independent: an explicit `wire.signal_r_kohm_per_um` replaces the resistance per segment and leaves the capacitance to its source, and an explicit capacitance leaves the resistance to the layers. A kit with no table and no explicit capacitance takes the layer mean and the timer says so (`TIM0442`). The corpus flow on sky130 sets the resistance only (`flow_wire_signal` of `bench/reference/synth.toml` has no capacitance), so it runs the table with one flat resistance, the platform value. The planning of the repair and the buffering reads the same rates as the timer for a net: `StageCalc::wire_rc_per_dbu_at` takes the Steiner length of the net, and the dynamic program of the buffering takes the length of its tree (`StageModel::wire_rc_at`); both go through `WireCtx::unit_at`, the one rule that applies the tables by length to a signal net and never to a clock net. The resistance of signal wires (0.00120565 kOhm per um) and both values of the clock estimate (0.000166281 kOhm per um, 0.214962 fF per um) are the platform values of [@orfs-sky130hd-setrc]; the platform rows `wire_signal` and `wire_clock` stay what the reference tools read.

### Resistance per segment

#### Decision

The resistance of a placed signal net is computed from the layers of the library, with no fit against a routed or an estimated design. A segment is a straight run of the Steiner tree between two bends or branch points. Each segment has the resistance per um of one routing layer times its length, and a path pays a via stack where it changes layer or reaches a pin (`sc_timing::wire::unit_rc::segment_r`, `RcTree::build`).

**Layers.** One layer per direction: the lowest horizontal and the lowest vertical routing layer in use. In use are the layers of `wire.signal_layer_range`, or, with no range, the routing layers above the lowest one. The lowest routing layer holds the pins, as in the routing estimate, which takes every pin there. The platform scripts estimate signal wires on one low layer as well [@orfs-sky130hd-setrc]; the estimate takes one per direction, so a horizontal and a vertical run each have their own rate. The layers do not depend on the length of the net: the rate per um is the same for a short and a long net.

**Via stacks.** A stack between two routing layers is one cut of every cut layer between them, with the resistance per cut of the library (`via_r_kohm`, from the LEF or the `via_rc` parameter of `lib.build`; the platform scripts give the same values to their estimate [@orfs-sky130hd-setrc; @orfs-asap7-setrc]). Three stacks exist: from the pin layer to the horizontal layer, from the pin layer to the vertical layer, and between the two layers. A path pays

- the stack up from the pin layer at the driver, once: it is a node below the driver that every wire out of the driver starts from, so it lies on the path of every sink;
- the stack between the two layers at each bend, and where a branch leaves a wire of the other direction;
- the stack down to the pin layer at each sink, on the path of that sink only.

A node on a straight run costs nothing, pin or not: the tree is cut at every pin, the wire is not. Two branches that leave one node in the other direction each pay their own stack. A tree edge with a horizontal and a vertical part is two segments and one bend; its first segment continues the direction the wire arrives in, and an edge out of the driver runs its horizontal part first. An edge with no length has no resistance and no via.

**Missing data.** A layer of a direction without a resistance is `TIM0457`, and layers in use without a horizontal or a vertical layer are `TIM0458`; both are errors, because no wire has a resistance without them. A cut layer of a stack without a resistance counts 0 kOhm with the warning `TIM0456`, and two layers of a stack with no cut layer between them in the library count 0 kOhm with the warning `TIM0459`; each names the layers. These are warnings and not errors because a technology LEF can have the resistance of its routing layers and none on its cut layers: the wires then keep the resistance of their length, the estimate is low by the stacks, and the run says so.

**Other sources.** `wire.signal_r_kohm_per_um` is the choice of the user in place of all of this: one rate per um for both directions and no via, which is what a comparison with a reference tool that reads one platform rate needs. The capacitance keeps its sources (above), and the stub capacitance of a sink (`wire.signal_c_sink_ff`, a leaf below the place of the pin that carries the pin capacitance) stays a knob of the site. The detour factor scales the rates per um and never a stack. Clock nets have their own rates ("Clock nets" below), with no via and no stub. The planning rates of a repair (`wire_rc_per_dbu_at`) are rates per um with no via; the stages they produce are timed with the stacks. The strip bound of a high-fanout net adds two pin stacks and two bends to its longest path. Every reader of a wire builds it through the one tree (`RcTree::build`): the timer, the hypothetical nets of a move, a buffer or a stage, and the trees of the SPEF writer, where the top of the driver stack and the place of each sink pin are internal nodes numbered after the Steiner points.

Work per net: one pass over the tree edges and one byte per tree node for the direction of arrival. Nets are built in parallel, each from its own tree, so the result is the same at any thread count.

`cargo xtask wire-rc-fit` fits the capacitance knobs of a site per net by least squares on the wire part only: our estimate as SPEF (`io.write_spef` with a flat capacitance, no kit table and no stub; its wire capacitance over the flat rate is the Steiner length of each net, its connections the sinks) against a reference SPEF of the same placed design (every capacitor of a net; pin capacitances are not in a SPEF). Nets with a port and the nets named by `--skip` (the clock nets) are left out. The command prints R2, the RMS error per net and the sum of the model over the sum of the reference for the fit, and with the model frozen for each `--validate` result not used for it, and writes the knob values as lines `NAME=VALUE`.

`cargo xtask wire-sinks --estimate FILE --reference FILE --pin-ff F` compares two SPEF files of one placed design per sink: by class of the sink count the sum of the estimate over the sum of the reference for the wire capacitance, the total resistance, the resistance of the path from the driver to each sink, the Elmore delay of each sink and of the farthest sink of each net, with the 10th, 50th and 90th percentile of the ratio of the single sinks. Both networks carry the same pin capacitance at every sink (`--pin-ff`).

The tables of the kits and the runs they are fitted on are in the section on the detour factor below; each row of a file lists the nets, the length and the extracted capacitance of each run.

#### Evidence

Inputs: ibex.minimal and cv32e40p.default on sky130 and on ASAP7, our flow to the routed design (`bench corpus pnr --stop-after droute`, the checkpoint before any extraction; sky130 at 13 and 14 ns, ASAP7 at 1 ns; the rows of ibex.minimal are of commit 5aed9ccc7 with the change, the rows of cv32e40p.default, the timer table and the flow table of commit 0aa9c7881 with the change, where ibex.minimal gave the same sums to the third digit), extracted by `route.extract` with the OpenRCX rules of each platform. The estimate and the extraction of the same routed design are written as SPEF by `cargo xtask wire-nets` and compared per sink by `cargo xtask wire-sinks`; clock nets and nets with a port are left out, and every sink carries the capacitance of the first input of the two-input NAND of drive 1 of the kit (2.315 fF on sky130, 0.4955 fF on ASAP7). The sky130 extraction is checked against OpenRCX (above); the ASAP7 extraction is not checked against a reference extractor. "Flat rate" is the estimate with the platform resistance per um of signal wires ([@orfs-sky130hd-setrc; @orfs-asap7-setrc], `wire.signal_r_kohm_per_um`) and no via; "per segment" is the estimate with no resistance knob. Both read the capacitance table and the detour factors of the kit, so the wire capacitance is the same in both (0.99 to 1.01 of the extraction in the sum).

Sums over all compared nets, estimate over extraction, and the ratio of the single sinks (10th, 50th and 90th percentile):

| kit, design | nets, sinks | estimate | total R | path R to a sink | Elmore of a sink | path R per sink: p10, p50, p90 | Elmore per sink: p10, p50, p90 |
|---|---|---|---|---|---|---|---|
| sky130 ibex.minimal | 10 617, 26 955 | flat rate | 0.627 | 0.878 | 1.110 | 0.15, 0.48, 1.48 | 0.14, 0.49, 1.64 |
| | | per segment | 1.026 | 0.977 | 1.015 | 0.69, 0.95, 1.47 | 0.66, 0.94, 1.54 |
| sky130 cv32e40p.default | 17 271, 41 601 | flat rate | 0.602 | 0.890 | 1.229 | 0.13, 0.48, 1.41 | 0.13, 0.50, 1.55 |
| | | per segment | 1.047 | 1.007 | 1.125 | 0.71, 0.97, 1.46 | 0.69, 0.97, 1.54 |
| ASAP7 ibex.minimal | 15 102, 35 190 | flat rate | 0.459 | 0.632 | 0.764 | 0.12, 0.34, 0.87 | 0.12, 0.35, 0.95 |
| | | per segment | 1.029 | 1.018 | 1.065 | 0.73, 1.01, 1.45 | 0.69, 1.00, 1.53 |
| ASAP7 cv32e40p.default | 23 189, 53 872 | flat rate | 0.474 | 0.686 | 0.843 | 0.12, 0.36, 0.93 | 0.12, 0.37, 1.04 |
| | | per segment | 1.041 | 1.069 | 1.155 | 0.75, 1.01, 1.53 | 0.71, 1.01, 1.63 |

Path resistance to a sink by the sink count of the net, sum of the estimate over the sum of the extraction, flat rate then per segment:

| sinks | sky130 ibex.minimal | sky130 cv32e40p.default | ASAP7 ibex.minimal | ASAP7 cv32e40p.default |
|---|---|---|---|---|
| 1 | 0.554, 1.071 | 0.499, 1.115 | 0.324, 1.090 | 0.361, 1.125 |
| 2 to 3 | 0.604, 1.014 | 0.609, 1.018 | 0.502, 1.041 | 0.483, 1.009 |
| 4 to 8 | 0.923, 1.041 | 0.881, 1.001 | 0.683, 1.067 | 0.757, 1.144 |
| 9 to 16 | 0.832, 0.936 | 0.979, 1.032 | 0.708, 1.043 | 0.779, 1.102 |
| 17 to 40 | 1.044, 0.980 | 1.032, 0.995 | 0.714, 1.010 | 0.764, 1.072 |
| 41 and more | 0.690, 0.705 | 0.787, 0.822 | 0.620, 0.928 | 0.679, 0.990 |

The flat rate carries half of the extracted resistance or less on a typical sink (median 0.34 to 0.48) and is right in the sum of the paths only where a few long nets weigh the sum. Per segment the median sink is at 0.95 to 1.01 and the sums are within 0.94 to 1.14 in every class up to 40 sinks. The Elmore delay is high in the sum on ASAP7 cv32e40p.default (1.155; 1.34 in the class of 4 to 8 sinks) with the median sink at 1.01: a few long nets carry it. The nets of 41 sinks and more on sky130 stay low (0.71 and 0.82; 11 and 18 nets). The spread of the single sinks stays: the 10th to the 90th percentile is 0.7 to 1.5, which is the difference between the tree of the estimate and the routed wire of each net.

Timer on the routed designs, the setup slack of every endpoint on the estimate less the same on the extracted networks (propagated clocks; positive: the estimate is optimistic), in ps:

| kit, design | endpoints | estimate | mean | standard deviation | p5 to p95 | mean of the 100 worst extracted | worst slack, estimate and extraction |
|---|---|---|---|---|---|---|---|
| sky130 ibex.minimal | 2287 | flat rate | 81.7 | 131.3 | -93.5 to 345.8 | 68.4 | 3.7, -156.2 |
| | | per segment | 85.3 | 132.6 | -92.4 to 354.2 | 73.0 | 8.9, -156.2 |
| sky130 cv32e40p.default | 2306 | flat rate | -34.2 | 142.9 | -243.3 to 231.7 | -45.6 | 373.8, 371.8 |
| | | per segment | -31.3 | 141.3 | -239.9 to 232.0 | -40.9 | 381.8, 371.8 |
| ASAP7 ibex.minimal | 2287 | flat rate | -2.2 | 14.0 | -23.6 to 21.5 | 6.9 | -180.1, -193.0 |
| | | per segment | -8.5 | 15.4 | -31.4 to 18.5 | -0.4 | -187.6, -193.0 |
| ASAP7 cv32e40p.default | 2306 | flat rate | 1.8 | 13.0 | -19.3 to 22.5 | 8.0 | -80.9, -92.7 |
| | | per segment | -3.9 | 13.3 | -25.2 to 18.1 | 0.7 | -88.3, -92.7 |

The resistance per sink is right and the slack of the endpoints does not follow it on these designs. On sky130 the slack moves by 3 to 5 ps of a spread of 130 to 140 ps: the wire resistance is small against the drivers of this kit, and the spread is capacitance of single nets (section "Detour factor by sink count"). On ASAP7 the worst slack and the 100 worst endpoints come closer to the extraction on both designs (worst slack 12.9 to 5.4 ps and 11.8 to 4.4 ps optimistic; the 100 worst 6.9 to -0.4 ps and 8.0 to 0.7 ps), the mean moves by 6 ps to the pessimistic side (-2.2 to -8.5 ps and 1.8 to -3.9 ps) and the standard deviation rises a little (14.0 to 15.4 ps and 13.0 to 13.3 ps).

The placed flow with the flat rate against the resistance per segment (`bench corpus pnr --period-ps P --stop-after legalize_new --cpu-limit 36000`, the second arm with `--set wire.signal_r_kohm_per_um=-1`; 8 threads, both arms of a period side by side on one host; one run per arm at the target period and at 0.5 and 1 percent above and below it). The two arms plan with different estimates, so the end states are compared on the extraction of the routed design (`--stop-after droute`, `route.extract`, propagated clocks) at the target period and at 1 percent above it. Medians; in brackets the minimum to the maximum and the number of runs. The hosts were shared and the load was not recorded, so the CPU ratio is good to tens of percent only.

| design, period | setup WNS routed and extracted, ps: flat rate | per segment | cell area after legalisation, per segment over flat rate | CPU, per segment over flat rate |
|---|---|---|---|---|
| ASAP7 ibex.minimal 700 ps | -547.9 (-574.8 to -521.0, 2) | -525.0 (-533.4 to -516.6, 2) | 1.003 (5) | 1.61 (3) |
| ASAP7 ibex.minimal 1000 ps | -193.0 (1) | -226.3 (-248.4 to -204.3, 2) | 0.996 (5) | 1.04 (5) |
| ASAP7 ibex.minimal 1600 ps | -21.9 (-38.1 to -5.8, 2) | -12.9 (-16.6 to -9.3, 2) | 1.000 (5) | 1.19 (5) |
| ASAP7 cv32e40p.default 1000 ps | -117.3 (1) | -104.5 (1) | 1.017 (5) | 1.49 (5) |
| sky130 ibex.minimal 8000 ps | -664.4 (-902.2 to -426.7, 2) | -653.0 (-667.6 to -638.4, 2) | 1.000 (5) | 1.14 (5) |

The slack on the extraction is higher with the resistance per segment at four points and lower at one (ASAP7 ibex.minimal at 1000 ps, 33 ps, two runs against one); with one or two routed runs per arm no point is outside the range of the other arm where both have a range. The cell area is within 1.7 percent. The flow takes more CPU time at every point, 4 to 61 percent in the median of the pairs: the wires carry about twice the resistance, so more nets fail a limit or a slack and the repair has more to do.

The resistance per segment is the default: it needs no fit, and it puts the resistance where the extraction has it. The corpus flow keeps the platform rate (`flow_wire_signal`), so its results are those of the flat rate.

#### What would change it

- More routed runs per point of the flow comparison above (it has one or two per arm) that show a loss of slack or area with the resistance per segment beyond the run-to-run range, or a CPU time that the slack does not pay for: the default then goes back to the knob of the kit.
- A layer assignment by net length or by congestion in the estimate (long nets on upper layers): the lowest layer of each direction then stops being the layer of every net. The nets of 41 sinks and more on sky130, which the estimate leaves low, are the place to look first.
- A kit whose pins are not on the lowest routing layer, or whose cell pins reach up to the layer of the wires: the stack at a pin is then not the one the rule assumes.
- A reference extraction for ASAP7 (above).

#### When to refit

The table of a run is written by `cargo xtask wire-nets --checkpoint FILE --rules FILE --sc BINARY --work DIR --set KNOB=VALUE ... --out FILE` from the checkpoint of the routed design before its extraction (`cargo xtask bench corpus pnr --stop-after droute` keeps it). It runs `siliconcraft` twice on the checkpoint. The first run, at the timing knobs of the flow given with `--set`, writes the estimate (`io.write_spef`), the routed DEF (`io.write_def`) and, after `route.extract` with the rules, the extraction (`io.write_spef`). The second run writes the estimate with 1 fF and 1 kOhm per um, no table by length and the detour factor 1 (`wire.signal_detour_by_sinks = ["1:1"]`), so the capacitance of a net is the length of its minimum Steiner tree in um. A net is a row when the estimate gives it a driver, a sink and a wire and the extraction has it: the Steiner length from the second run, the routed length the segments of the net in the routed DEF, the capacitance the sum of the capacitors of the net in the extraction, ground and coupling. `clock` is `USE CLOCK` of the DEF. A net whose extraction was not usable (`TIM0423`) is written with its estimate, so its totals equal the estimate's, and has `fallback` 1. The numbers have six significant digits. With `--estimate`, `--lengths`, `--extracted` and `--routed` in place of `--checkpoint` the command reads the four files and runs nothing.

`cargo xtask wire-fit --run DESIGN:COMMIT:FILE ... --library NAME --extraction TEXT --out FILE` reads one table of nets per routed run (the columns `net`, `clock`, `port`, `sinks`, `steiner_um`, `routed_um`, `c_ext` and, if present, `fallback`), fits the detour factor of each sink class (classes from 1, 2, 4, 9 and 17 sinks by default), bins the data nets by detoured length (edges 10, 30, 100 and 300 um by default), and writes the factors and the rows with the runs they were pooled from. The clock nets of the runs give the clock row; `--clock-only` fits that row alone and keeps the signal data of the file, so the clock nets can come from other runs, and the row names its own extraction and runs. Refit when the table no longer describes the extraction of the routed nets:

- the router changes (detours change the routed length over the Steiner length),
- the density or the placement style of the corpus changes (the length distribution and the layers used change),
- a new kit, with its own table (the file name and `library` name the kit).

### Detour factor by sink count

#### Decision

The estimate of a placed signal net multiplies the length of its minimum Steiner tree by a detour factor of its number of sinks before the length becomes resistance and capacitance: a net of Steiner length `L` with `n` sinks carries the wire of the length `d(n) L`, and the tables by length are read at that length (`sc_timing::wire::detour`, `para::signal_unit`, the one place that applies the factor and the tables). The factor of a sink class is the routed length over the Steiner length, pooled over the routed nets of the class. It stands for what a minimum tree cannot know: the router shares tracks with other nets and reaches each pin at an access point. A correction of an estimated net length by a factor of the pin count is published practice for the half perimeter [@cheng94], and the routed length is known to deviate from the Steiner length net by net [@kahng06]; our factors are on the Steiner length and are fitted, not taken from a paper. Clock nets never take the factor. A rate per um that plans a repair takes the factor of the sinks of the net it plans, and the factor of one sink for a wire that is no net yet ("Planning rate by sink count" below).

The factors of a kit are the key `detour` of its file `crates/sc-timing/data/wire_c_<kit>.json`, written with the capacitance table by `cargo xtask wire-fit`. The table of a file is a rate per um of detoured length, so the detour is not counted twice, and the two are always fitted together. An explicit resistance or capacitance of the user (`wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`) or a layer range takes the place of a rate and keeps the factors of the kit: such a value is a rate per um of detoured length. A value meant per um of Steiner length, such as the wire RC of a platform that a reference tool applies to its own trees, is given with the row `1:1`; the benches that compare with a reference tool do so. `wire.signal_detour_by_sinks` gives rows `SINKS:FACTOR` of the user in their place (a malformed row is `TIM0450`); the row `1:1` is the factor 1 by choice. A kit without factors takes the default, the factor 1 for every net, and the timer says so (`TIM0449`): the factors of one kit are not applied to another.

| sinks | sky130_fd_sc_hd | asap7sc7p5t |
|---|---|---|
| 1 | 0.991 | 0.931 |
| 2 to 3 | 1.049 | 1.008 |
| 4 to 8 | 1.075 | 1.032 |
| 9 to 16 | 1.092 | 1.064 |
| 17 and more | 1.124 | 1.076 |

A factor below 1 at one sink is a routed wire that ends at the nearest point of each pin shape, where the tree runs between the pin places.

The capacitance tables per um of detoured length (sky130 bins of 10, 30, 100 and 300 um; ASAP7 bins of 1, 3, 10 and 30 um):

| sky130 anchor, um | fF per um | ASAP7 anchor, um | fF per um |
|---|---|---|---|
| 5.9 | 0.1713 | 0.54 | 0.1482 |
| 18.5 | 0.1822 | 1.90 | 0.1591 |
| 63.8 | 0.1969 | 6.24 | 0.1717 |
| 192.7 | 0.2015 | 18.9 | 0.1849 |
| 571.8 | 0.2050 | 69.7 | 0.1823 |

The corpus flow of ASAP7 sets the resistance of signal wires only (`flow_wire_signal` of `bench/reference/synth.toml`), as that of sky130 does, so the table applies. The routing layers of ASAP7 give no layer mean (the top layer has no RC), so a wire without a net length takes the last row of the table, with the note `TIM0451`.

#### Evidence

Inputs: ibex.minimal and cv32e40p.default on both kits, our flow to the routed design (`bench corpus pnr`, commit ba420d507; sky130 routed to zero violations at 13 and 14 ns, ASAP7 with 7 and 17 violations left at 1 ns), extracted by `route.extract` with the OpenRCX rules of each platform. Per net: the Steiner length of the estimate, the routed length of the wires in the routed DEF, the extracted capacitance; data nets without a port (11 087 and 17 675 on sky130, 14 727 and 21 943 on ASAP7). The sky130 extraction is checked against OpenRCX (above). **The ASAP7 extraction is not checked against a reference extractor**: no such comparison exists in the repository for this kit, so the ASAP7 table and the ASAP7 numbers below are agreement with our own extraction only.

The measure is the setup slack of every endpoint on the estimate less the same on the extracted networks, on the same routed design (positive: the estimate is optimistic). To keep the fit and the test apart, each design is timed with the data fitted on the other design alone (held out), on itself alone, and on both (the stored data). Before: the estimate without factors (sky130 with the table per um of Steiner length, ASAP7 with the flat platform capacitance).

| kit, design | data | mean, ps | standard deviation, ps | p5 to p95, ps | mean of the 100 worst extracted, ps |
|---|---|---|---|---|---|
| sky130 ibex.minimal | before | 158.3 | 121.3 | -10.9 to 376.0 | 167.9 |
| | held out | 90.3 | 96.0 | -35.5 to 273.8 | 125.2 |
| | own design | 78.0 | 97.9 | -47.1 to 263.8 | 105.4 |
| | both | 85.7 | 96.7 | -39.3 to 269.6 | 117.5 |
| sky130 cv32e40p.default | before | 131.7 | 133.5 | -60.5 to 390.0 | 96.8 |
| | held out | 10.3 | 137.0 | -175.3 to 252.5 | -46.1 |
| | own design | 13.5 | 133.2 | -166.8 to 242.7 | -36.4 |
| | both | 12.7 | 134.6 | -169.4 to 245.8 | -39.5 |
| ASAP7 ibex.minimal | before | 30.0 | 19.3 | -9.3 to 58.7 | 40.3 |
| | held out | 17.6 | 19.2 | -13.8 to 43.8 | 31.8 |
| | own design | 17.0 | 19.3 | -13.7 to 43.0 | 31.4 |
| | both | 17.4 | 19.2 | -13.7 to 43.7 | 31.6 |
| ASAP7 cv32e40p.default | before | 31.4 | 23.2 | -7.5 to 68.8 | 45.5 |
| | held out | 13.1 | 15.0 | -14.0 to 37.3 | 28.8 |
| | own design | 14.3 | 15.3 | -13.3 to 38.8 | 30.0 |
| | both | 13.9 | 15.2 | -13.7 to 38.4 | 29.6 |

The mean falls on all four cases, held out as well. The spread falls on three; on sky130 cv32e40p.default the standard deviation does not fall (133.5 to 137.0 held out) while the range from p5 to p95 narrows by 22 ps and the 100 worst endpoints turn from optimistic to pessimistic. The spread that is left is capacitance of single nets that neither the length nor the sink count of a net gives: with the extracted capacitance of each net in the estimate the standard deviation is 34 and 27 ps on sky130. On ASAP7 the detour alone, with the flat capacitance kept, moves the mean by 2 and 6 ps; the rest is the table.

The factors and the ASAP7 table are on by default. The placed flow was run with them and without them (commit 237a3e329 and the same commit with the change; `bench corpus pnr --period-ps P --stop-after legalize_new`, 8 threads, both arms of a point side by side on one host), five runs per arm at the target period and at 0.5 and 1 percent above and below it. The two arms plan with different estimates, so both end states are timed on one ruler: the estimate with the factors, on the checkpoint after the last legalisation (ideal clocks), and the extraction of the routed design (`route.extract`, propagated clocks), on sky130 for all five runs and on ASAP7 for the target run and one more at 700 and 1600 ps. Medians; the range is the larger of the two arms' minimum to maximum.

| design, period | setup WNS after legalisation, estimate with the factors, ps: without, with, range | setup WNS routed and extracted, ps: without, with, range | area with over without | CPU with over without |
|---|---|---|---|---|
| ASAP7 ibex.minimal 700 ps | -707.6, -703.1, 96 | -784.4, -794.7, 15 (2 runs) | +0.20 % | +4.1 % |
| ASAP7 ibex.minimal 1000 ps | -384.0, -391.1, 94 | -440.7, -497.8 (1 run) | -1.99 % | +3.5 % |
| ASAP7 ibex.minimal 1600 ps | -25.3, +0.6, 12 | -79.2, -18.4, 26 (2 runs) | +0.13 % | -0.2 % |
| ASAP7 cv32e40p.default 1000 ps | -234.0, -233.7, 59 | -258.0, -246.9 (1 run) | +0.49 % | -4.2 % |
| sky130 ibex.minimal 8000 ps | -33.2, -35.2, 270 | -448.3, -456.3, 274 | +1.04 % | +117 % |
| sky130 ibex.minimal 13000 ps | +956.0, +991.9, 243 | +237.9, +305.1, 371 | +0.06 % | -0.8 % |

No point is worse beyond its run-to-run range on the estimate, and the area grows by at most 1 percent in the medians. At 1600 ps on ASAP7 the flow without the factors meets its own estimate (+0.6 ps) and misses the estimate with the factors by 25 ps and the extraction by 79 ps; with the factors it meets the estimate and misses the extraction by 18 ps. The extraction agrees with the estimate on five points. On ASAP7 ibex.minimal at 1000 ps the one routed pair is 57 ps worse with the factors and has no second run to give a range. On sky130 at 8000 ps the CPU time of the placed flow is between 113 and 485 s in both arms; the median moves because more runs with the factors enter the long setup repair, and one of them ends at -273 ps after legalisation. Peak memory follows the CPU time (+31 % in the median at that point, within 4 % elsewhere, but -17 % on ASAP7 ibex.minimal at 1000 ps).

#### What would change it

- A router change that moves the routed length (the factors and the tables are then refitted together).
- A reference extraction for ASAP7: the ASAP7 table is refitted against it, or confirmed.
- A kit whose factor by sink class differs between designs by more than the classes differ: the two designs here agree within 0.02 per class.
- An estimate of the capacitance of single nets (layer use, neighbours) that removes the spread a factor by sink count cannot.

### Planning rate by sink count

#### Decision

A repair plans a net with a rate per um before it changes it. The rate (`StageCalc::wire_rc_per_dbu_at`, `StageModel::wire_rc_at`) takes the Steiner length and the sink count of the net as it is before the edit, so a plan reads the detour factor and the table row the timer judges that net with. The nets an edit leaves (the segments between repeaters) have fewer sinks; they are timed with their own counts when the edit is judged. Each caller passes the count of the net it knows:

| caller | sinks it passes | why |
|---|---|---|
| design-rule walk (`sc-opt`, `engine/drv/net.rs`, `walk_net`) | the sinks of the net of the driver, its pin loads and its port loads, with the length of the tree of the plan over all of them | the timer counts a port as a sink of the net and its branch as length; the length is that of the tree builder of the plan (`tree_of`), as at the other callers, not of the tree of the timer. The tree the plan walks has the pin loads only, because a port load stays on the net of the driver, so a net with a port load builds the tree of the whole net once more for the length; a net without one reads the tree it walks. The length check `too_long` reads no rate: a length needs none |
| buffer move of the setup repair (`engine/rebuf.rs`, `generate`) | the sinks of the net of the driver | the plan starts from the net as it is |
| removal of a buffer (`engine/unbuffer.rs`, `slews_after`) | the sinks of the net in front, the sinks of the net of the buffer and, for the joined net, the sinks of both less the input pin of the buffer | the two nets are read as they are, and the joined net is the one the removal leaves |
| dynamic program of the stage buffer (`sc-buffer`, `vg.rs`) | the pins on the net before a buffer: one per pin terminal, the pins of a child segment for its terminal and the fixed loads at the entry | the rate only carries a solution between candidates for the prune; a closed stage takes its delay and slews from the stage model. The count reaches the lookup through the stage model of the caller: a `StageCalc` (the tree step) or the model of the body of `rebuffer` (`PlacedStage`; the pass and the stall step of `repair_setup` run it), which forwards `wire_rc_at` to its calculation |
| asymptotics of a repeater on a long wire (`wire_rc_per_dbu_long`) | 1 | a wire that is no net yet has no sinks to count |

The estimate of a single stage (`StageCalc::driver_stage_detail` and the calls built on it) is not a planning rate: it builds the tree of its sinks and reads the rate of their count. The moves that the agreement tests of `sc-cmd-timing` compare with the timer (resize, split, pin swap, flop sizing) are stage estimates, so the bounds of the kinds on nets of several sinks (`SIDE_LOAD`, `OTHER_SINKS` in `tests/it/agreement/bounds.rs`) are errors of the stage estimate and do not come from the planning rate.

#### Evidence

The placed flow with the rate of one sink at every caller against the rate by sink count (commit 8fcf205c5 and the same commit with the change; `bench corpus pnr --period-ps P --stop-after legalize_new`, 8 threads, both arms of a point side by side on one host), five runs per arm at the target period and at 0.5 and 1 percent above and below it. Both arms are timed by the same estimate on the checkpoint after the last legalisation (ideal clocks). Medians of the five runs, one sink first; the range is the larger of the two arms' minimum to maximum.

| design, period | setup WNS, ps: one sink, by count, range | setup TNS, ps: one sink, by count, range | area, um2: one sink, by count, difference, range | buffers: one sink, by count, range | kept rounds of the phase `restructure` over the five runs: one sink, by count |
|---|---|---|---|---|---|
| ASAP7 ibex.minimal 700 ps | -700.5, -688.9, 103.2 | -916491, -909049, 123023 | 1909.2, 1936.9, +1.45 %, 75.7 | 761, 994, 426 | 12, 19 |
| ASAP7 ibex.minimal 1000 ps | -386.6, -364.5, 59.0 | -419524, -406915, 93225 | 1952.5, 1975.8, +1.19 %, 139.1 | 1051, 815, 546 | 14, 11 |
| ASAP7 ibex.minimal 1600 ps | 0.0, 0.0, 0.6 | 0, 0, 0 | 1826.8, 1826.4, -0.02 %, 26.2 | 294, 290, 29 | 0, 0 |
| ASAP7 cv32e40p.default 1000 ps | -231.6, -231.1, 57.1 | -216360, -219979, 61472 | 2778.8, 2775.2, -0.13 %, 22.3 | 1164, 1137, 187 | 7, 6 |
| sky130 ibex.minimal 8000 ps | -10.0, -1.6, 24.0 | -12, -2, 232 | 122586.2, 123505.5, +0.75 %, 4336.3 | 1774, 1841, 298 | 6, 5 |
| sky130 ibex.minimal 13000 ps | +73.3, +44.1, 92.9 | 0, 0, 0 | 106944.7, 106965.2, +0.02 %, 102.6 | 693, 691, 30 | 0, 0 |

The worst slack is better or equal at five points and stays positive, 29 ps lower, at the sixth; no difference of a median is outside the run-to-run range of its point. The CPU time of the flow is within its range at every point (-25 % to +14 % in the medians), and so is the peak memory.

The area grows by more than 1 percent in the median at ASAP7 ibex.minimal at 700 and 1000 ps, two points that miss their period by hundreds of ps. In both, the area follows the number of rounds the phase `restructure` of `timing_gp` keeps, which differs from run to run in both arms; the buffer count of the end state is lowest in the two runs that keep no round (558 and 639) and is 918 to 1158 in the ten that keep four. The repairs before the phase do not add area with the rate by count: the area at its start is 1850.0 um2 with one sink and 1851.2 um2 by count at 700 ps, and 1938.0 and 1948.5 um2 at 1000 ps (medians).

- At 700 ps the phase keeps 0, 4, 4, 3 and 1 rounds with one sink and 4, 4, 4, 4 and 3 by count, and adds 48.8 against 77.8 um2 in the median. The runs by count end where the runs with one sink that keep four rounds end (1920.3 and 1940.0 um2 against 1930.0 to 1953.2 um2), with a worst slack of -700.6 to -678.3 ps against -757.1 to -653.9 ps. Five runs per arm do not tell whether the rate by count makes a round more likely to be kept or the difference is the run-to-run variation of the phase.
- At 1000 ps the area by count is smaller at four of the five periods (-52.9, -14.8, -49.2, +63.1 and -6.2 um2) and in the mean (1973.6 to 1961.6 um2, -0.6 %). The median grows because the area of a run has two levels in both arms, already there at the start of the phase (1841 to 1848 um2 for 990 and 995 ps, 1938 to 1955 um2 for the three other periods): the median run with one sink keeps no round and the median run by count keeps two.

The rate by count is on with no knob: a plan and the timer that judges it read the same wire, no median of the slack or the area moves beyond its run-to-run range, and the area that is added is added by kept restructuring rounds, not by the repairs that read the rate.

The model of the body of `rebuffer` and the port loads of the design-rule walk were measured apart from the other callers: commit d456f2d6c, where the model gives the flat rate and the walk counts the pin loads, against the same commit with both on the rate of the net (the same recipe; the sky130 point at 8000 ps with the CPU limit of the flow raised in both arms, since two runs on a loaded host had reached it). The flow is deterministic, so two runs differ only where a plan differs. Medians of the five runs, the former rates first; the range is the larger of the two arms' minimum to maximum.

| design, period | runs of five with another end state | setup WNS, ps: former, rate of the net, range | setup TNS, ps: former, rate of the net, range | area, um2: former, rate of the net, difference, range | buffers: former, rate of the net, range | kept rounds of the phase `restructure` over the five runs: former, rate of the net | CPU, s: former, rate of the net, range | peak memory, GiB: former, rate of the net, range |
|---|---|---|---|---|---|---|---|---|
| ASAP7 ibex.minimal 700 ps | 0 | -688.9, -688.9, 22.3 | -909049, -909049, 27870 | 1936.9, 1936.9, 0.00 %, 23.2 | 994, 994, 215 | 19, 19 | 804, 806, 203 | 2.95, 2.97, 0.65 |
| ASAP7 ibex.minimal 1000 ps | 1 | -364.5, -364.5, 71.4 | -406915, -406915, 93914 | 1975.8, 2015.6, +2.01 %, 139.1 | 815, 1000, 464 | 11, 13 | 913, 1027, 556 | 3.48, 3.47, 2.28 |
| ASAP7 ibex.minimal 1600 ps | 0 | 0.0, 0.0, 0.6 | 0, 0, 0 | 1826.4, 1826.4, 0.00 %, 23.7 | 290, 290, 12 | 0, 0 | 319, 317, 88 | 0.59, 0.59, 0.07 |
| ASAP7 cv32e40p.default 1000 ps | 0 | -231.1, -231.1, 29.1 | -219979, -219979, 45682 | 2775.2, 2775.2, 0.00 %, 21.8 | 1137, 1137, 155 | 6, 6 | 429, 428, 146 | 3.25, 3.14, 1.02 |
| sky130 ibex.minimal 8000 ps | 5 | -1.6, -9.0, 33.8 | -2, -15, 218 | 123505.5, 122072.1, -1.16 %, 4336.3 | 1841, 1701, 298 | 5, 2 | 424, 459, 442 | 1.72, 1.67, 2.91 |
| sky130 ibex.minimal 13000 ps | 5 | +44.1, +30.0, 76.3 | 0, 0, 0 | 106965.2, 106944.7, -0.02 %, 61.6 | 691, 691, 22 | 0, 0 | 93, 92, 3 | 0.44, 0.44, 0.01 |

The ASAP7 flow of the corpus has no `rebuffer` step, and 19 of its 20 runs end with the same netlist, slack and area in both arms. The one that differs, ibex.minimal at 1000 ps, is the same up to the start of the phase `restructure` of `timing_gp` (area 1948.5 um2 in both arms) and then keeps four rounds where it kept two: its worst slack goes from -358.5 to -346.1 ps and its area from 1975.8 to 2022.5 um2, which moves the median of the area of the point by 2.01 percent, inside its run-to-run range of 139.1 um2 (7 percent). The sky130 flow has two `rebuffer` steps, so every sky130 run differs. There the median of the worst slack is lower with the rate of the net at both points, by 7.4 ps at 8000 ps and by 14.0 ps at 13000 ps (where it stays positive), each inside the range of its point; run by run the worst slack is lower in seven of the ten sky130 runs and higher in three. At 8000 ps the area is 1.16 percent smaller in the median with 140 fewer buffers, and the phase `restructure` keeps two rounds over the five runs where it kept five. Ten runs do not tell a loss of slack on sky130 from the run-to-run variation.

Both callers read the rate of the net with no knob: no median of the slack or the area moves beyond the run-to-run range of its point, and where the area of a run grows it is again by kept restructuring rounds.

#### What would change it

- A point where the area or the slack with the rate by count is worse than with one sink beyond its run-to-run range, or more runs at 700 ps on ASAP7 that show the added area without a gain in slack.
- More runs on sky130 that show the worst slack lower with the rate of the net in the body of `rebuffer` beyond the run-to-run range: the model then gets the rate it plans best with, and the difference to the timer is stated here.
- A change of the detour factors or of the tables (they are refitted together, above); the planning rate reads them through the one lookup and needs no change of its own.

### Clock nets

#### Decision

A net of the clock network takes one rate per um for every length, the same in the timer, the SPEF writer, the builder and the refinement of the clock tree and their stage models (`sc_timing::para::wire_ctx`, the one place that decides it). The sources, by precedence:

1. the pair `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um`,
2. the mean of the layers of `wire.clock_layer_range`,
3. the clock row of the kit for the capacitance and the technology for the resistance,
4. for a kit with no clock row, the rates per um of the signal estimate, with the note `TIM0463`.

A library with a model of its wires (`rc_model`) has no source 1 and no source 3: without `wire.clock_layer_range` a clock net takes the rates per um that the model gives signal wires, with no note, because the model is the one source of the wire data of its library ([Wire data from one file](/design/timing/rc-data/)).

**Capacitance.** The clock row is the key `clock` of the file of the kit: the extracted capacitance of the routed clock nets over their Steiner length, pooled over the runs that the row lists. It is a rate per um of Steiner length, so the detour is in it and a clock net takes no detour factor. It is one value and not a table by length, because the clock tree builder plans its wires before they have a length and must read the rate that the timer reads.

| kit | fF per um of Steiner length | nets | Steiner length, um | ibex.minimal | cv32e40p.default |
|---|---|---|---|---|---|
| sky130_fd_sc_hd | 0.2036 | 1612 | 114 067 | 0.2056 | 0.2014 |
| asap7sc7p5t | 0.1809 | 484 | 13 504 | 0.1822 | 0.1796 |

**Resistance.** The file has no resistance of clock nets. The rate is that of the lowest horizontal and the lowest vertical routing layer above the pin layer, as for the segments of a signal net, with no via. The extraction has about ten times the platform rate per um, but most of that is not a rate: it is the vias at the pins, a fixed resistance per sink. A rate per um that holds it is wrong for a long net and for a short one. What is left per um is the rate of the technology (evidence below).

**Signal knobs.** No `wire.signal_` knob changes the two rates of source 3: an explicit value, a layer range and `wire.signal_c_table = none` are choices for signal wires, and the row was fitted to clock nets. Only when the layers give no resistance does a clock net take the resistance of the signal estimate, with the note `TIM0463` naming the resistance alone; the capacitance stays that of the row.

**The note.** The timer gives `TIM0463` at its build when a clock net has a wire on the estimate: with a propagated clock, and not for a net on a stored network or on the tables of the global route. An ideal clock has no wire and gives no note. The checks of `cts.build` give it for the wire of the builder.

The corpus flow sets the pair to the platform values (`wire_clock` of `bench/reference/synth.toml`), so that it plans with the values that the reference flow reads.

#### Evidence

Inputs of the row: the tables of `cargo xtask wire-nets` of ibex.minimal and cv32e40p.default on both kits, our flow to the routed design (commit 0aa9c7881 with the change of the resistance per segment), extracted by `route.extract`; clock nets without a port. The ASAP7 extraction is not checked against a reference extractor. Another set of sky130 runs gives 0.214, 0.205 and 0.209 (ibex.full, ibex.minimal, cv32e40p.default, "Fit" below), so the row is 5 percent below the largest design, which is not in it.

The rate rises with the length on these nets (fF per um of Steiner length, ibex.minimal then cv32e40p.default):

| Steiner length, um | sky130 | share of the length |
|---|---|---|
| below 10 | 0.140, 0.147 | under 1 percent |
| 10 to 30 | 0.182, 0.178 | 5, 4 percent |
| 30 to 100 | 0.195, 0.193 | 48, 58 percent |
| 100 to 300 | 0.217, 0.209 | 34, 26 percent |
| above 300 | 0.223, 0.236 | 14, 11 percent |

Test of the row: ibex.minimal on sky130 at 13 ns (commit 2c5908f2a with the change, `bench corpus pnr --stop-after droute`, one run per tree), routed once with the tree planned at the platform values and once with the tree planned at the row (`--set wire.clock_r_kohm_per_um=-1 --set wire.clock_c_ff_per_um=-1`). The fit has the same design from another run, and neither of these two results. Estimate over extraction, sums over the clock nets and their sinks (`cargo xtask wire-sinks` with the data nets left out, 2.315 fF per sink):

| Tree | Clock wires | wire C | total R | path R to a sink | Elmore of a sink |
|---|---|---|---|---|---|
| platform, 789 nets | signal rates | 0.405 | 0.463 | 0.496 | 0.341 |
| | platform values | 1.046 | 0.086 | 0.092 | 0.103 |
| | clock row | 0.990 | 0.463 | 0.496 | 0.537 |
| clock row, 797 nets | signal rates | 0.409 | 0.461 | 0.493 | 0.354 |
| | platform values | 1.054 | 0.086 | 0.092 | 0.108 |
| | clock row | 0.999 | 0.461 | 0.493 | 0.560 |

"Signal rates" is the layer mean, 0.0833 fF and 0.000893 kOhm per um. The row has the capacitance within 1 percent on both trees. The sum of each class of the sink count is within 11 percent.

A straight line through the extracted resistance from the driver to each sink over the length of the path in the Steiner tree, least squares over the 2751 and 2759 sinks:

| Tree | per um, kOhm | per sink, kOhm | the same resistance as a rate alone |
|---|---|---|---|
| platform | 0.00088 | 0.041 | 0.00180 |
| clock row | 0.00087 | 0.041 | 0.00181 |

met1 and met2 have 0.000893 kOhm per um in the technology LEF. So the slope is the rate of the layers within 3 percent, and the rest is 41 ohm per sink whatever the length. The platform value, 0.000166, is the rate of met3 and is a fifth of the slope. The mean path is 44 um long, where the 41 ohm are as much as the wire, which is why the estimate has half of the path resistance: it is low, by the vias, and nearer to the extraction than the platform value is. The same line on the ASAP7 run of ibex.minimal above gives 0.017 kOhm per um and 0.35 kOhm per sink; there the rate of M2 and M3 (0.030 and 0.031) is above the slope and below the extracted path resistance as a rate alone (0.041), so the estimate of a path is low there too. `cargo xtask wire-sinks` gives the sums; the line is a fit on the same SPEF files that no command of the repository makes.

Latency of the rising edge at the registers, earliest to latest, and skew, in ps (`timing.clock_skew`, propagated clocks):

| Tree | signal rates | platform values | clock row | extraction |
|---|---|---|---|---|
| platform | 1423.5 to 1803.8, 380.2 | 1795.2 to 1892.0, 96.8 | 1773.1 to 1874.3, 101.2 | 1779.2 to 1922.8, 143.6 |
| clock row | 1421.7 to 1802.7, 381.1 | 1797.7 to 1893.4, 95.7 | 1782.8 to 1868.6, 85.8 | 1705.1 to 1888.1, 183.0 |

At the signal rates the earliest register is 280 to 360 ps too early and the skew is two to three times the extracted one. At the row the latest register is 20 to 49 ps too early and the skew is 42 and 97 ps too small; the platform values do as well in latency. On the extraction the tree planned at the row has 39 ps more skew than the tree planned at the platform values. That is one run of each, so it does not rank the two, and the corpus flow keeps the platform pair.

A scale of the platform resistance by 9.5, which puts the vias into the rate, does not move the hold slack toward the extraction on three designs ("Timing agreement" below). That is the second reason against a fitted resistance per um.

#### What would change it

- Via stacks on the clock nets of the estimate and of the model of the clock tree builder: the 41 ohm per sink then have their own term, as the signal nets have.
- A larger routed design in the fit: the pool then follows its clock nets, which have 0.214 on ibex.full.
- A builder that plans with the length of each net: a table by length then replaces the one value.
- Several runs per arm that show a smaller skew on the extraction with the tree planned at the platform values or at the row: the corpus flow takes the better one.
- A change of the router or of the clock routing rules (a wider wire, a shield or other layers): refit the row with `cargo xtask wire-fit --clock-only`.

### Published practice

No published procedure for calibrating the unit RC of a placement-stage estimate to routed extraction was found, and no published pre-route estimate with a term per sink pin. What the decisions rest on:

- The platform practice is one unit RC per class of net, set by a script from a layer: met1 for signal wires and met3 for the clock [@orfs-sky130hd-setrc]. The flat value of the corpus flow keeps that form and changes a value; the table adds the length.
- A statistical estimate per net class predicts one net badly [@gopalakrishnan02], and a table by length bin is fitted from a placement of the same design [@puri02]. The fit therefore takes the sum over many nets (the total capacitance per unit of length) and is judged by the timing the optimiser sees, not by the error per net. The per-bin table is the one above, fitted on sums over many nets.
- Each pin is reached from the routing layers through an access point and its via [@pao20], and the platform scripts give the estimate of the placed design a resistance per via of each cut layer, apart from the resistance per um of the wires [@orfs-sky130hd-setrc; @orfs-asap7-setrc]. The stack at each pin of the resistance per segment is that part of a net: a count of pin accesses times a fixed resistance, not a length, with the value of the cut layers of the library. The stub capacitance of a sink is fitted, because the library holds no capacitance of a pin access.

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

Clock nets: the extracted capacitance per um of Steiner length is 0.214, 0.205 and 0.209 against 0.214962 of the estimate, so the clock capacitance stays. The extracted resistance per um is 0.00158, 0.00177 and 0.00148 kOhm, 8.9 to 10.7 times the estimate (vias of the tree, "Clock nets" above).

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

### Stub capacitance of a sink against a reference estimate

Measured with the timer and a reference timer on the same netlists and placements (a reference estimate on a kit whose values stay with the site): with the same parasitics read into both, the two timers agree to a few ps per endpoint, so the difference of the slack is the estimate. Our Steiner length per net equals the reference route length. A flat rate per um leaves the wire capacitance of high-fanout nets driven by weak cells low. The netlists are Ibex, about 11 000 signal nets each, placed by our flow and by the reference tool. A per-net fit of the reference with a rate and a sink term (`cargo xtask wire-rc-fit` on one result, frozen, checked on three others) explains the capacitance of the held-out nets better than a rate alone. The rest is per-net scatter that a linear model cannot follow (the reference estimates some long high-fanout nets above the line) and a small delay calculation difference. With the stub unset and an explicit resistance, the estimate is the flat rate per um, bit for bit (no leaf is added).

What would change it: a reference whose per-net capacitance does not grow linearly with the sinks (a fit with R2 near that of the rate alone), or a router of our own whose extraction gives the stub per layer; then the stub moves into the layer model.

### Capacitance over the wire density

#### Decision

The capacitance per um of a placed signal net grows with the wire density around it: a net of Steiner length `L` with `n` sinks and detour factor `d(n)` carries

`C = (c + slope * rho) * d(n) * L + c_sink * n`

where `c` is the rate of its source as before (an explicit value, the kit table at the detoured length, or the layer mean), `rho` is the wire density at the net in um of wire per square um, and `slope` is `wire.signal_c_slope_ff` in fF. A routed wire couples to its neighbours on the same layer, so its capacitance per um is higher where more tracks are used. A flat rate that is right in the sum is then low where the wires are dense and high where they are sparse. The resistance, the sink stub and clock nets do not take the term.

`para::signal_unit` is the one place that applies it, with the tables and the detour factor, and every reader of a placed wire goes through it: the tree of the timer, the hypothetical net of a move or a buffer, the series wire of a moved driver of a stage (read over the box of its buffer pin and its sinks), the strip bound and the trees of the SPEF writer. The readers without the term are the planning rates by length (`wire_rc_per_dbu_at`, which have no place yet), the ranking offset of a stage built with no place, and the buffered-net model: it characterises on a wire context with no placement, so a net timed through its rows takes the flat rate.

The density is a RUDY map [@rudy07] of the placed pins of the signal nets (`sc_grid::rudy`, the one implementation; `sc_grid::rudy::DensityIndex` gives the mean over a box). RUDY spreads the half perimeter of a net over the box of its pins, so the map holds the half perimeter, not the Steiner length. `rho` of a net is the area-weighted mean of the map over the box of its pins; a box with no width or height is read in the one tile column or row that holds it, as the map puts the wire of such a net there, and a box outside the map is clamped to it. The tiles are square, of `wire.signal_density_tile_um`, on the box of all signal pins. For a net smaller than a tile `rho` scales with the tile, so a slope is tied to the spreading of the half perimeter over the pin box, to the tile size and to the placement the map was made from. The slope and the tile are one fitted pair of the user, fitted on the extraction of a routed result of the same placed design; no kit file carries one and the tile has no default.

The map follows a bulk change of the placement and is frozen across smaller edits. The timer makes it when it is built, from the placed pins of its signal nets. The rule is by the work of a sync: whenever the timer builds every net again, it builds them on a map of the placement at hand, and an update that builds fewer than half of its nets reads the map it has. A net that is edited, moved or hypothetical then reads that map over its own box. The density of a region changes little by a few edits, and a map that followed every edit would make the capacitance of every net in a tile depend on every edit, which the incremental timer cannot bound.

A new map is made by:

- `Timer::locations_changed` (the timing-driven global placement calls it at each due iteration);
- a commit that changes the placement as a whole (the placement columns, the floorplan, the I/O pins);
- an update that asks for at least half of the nets of the timer again, which is how the commit of a placement command arrives (`place.global`, `place.legalize` and `place.detailed` write one place per cell): the update then asks for every net, at most twice the work it had;
- an update that asks for every net because it cannot tell which moved (another estimator, another placement view, a log of moves that does not reach back);
- every build again of the timer, whatever its cause, since it builds every net.

The timer is then the one a build at the new places gives. Half is not a fitted value: it is the point up to which the new map at most doubles the work of the update. The fresh build of the self-check (`run.self_check`, `Timer::check_patched`, `timing.check_full`) is the one build that takes the map of the timer it is compared with, so a patched timer and its check have the same wires and the check stays exact. A timer built later, on the placement as smaller edits left it, makes its own map, so it can differ from a timer that was kept across those edits.

The slope is unset by default (-1). Then there is no term, the estimate is the flat one bit for bit, the map is not built, and a timer with placed wires gives the note `TIM0452` once: no slope is set, so the capacitance per um is the same at every wire density. A timer of the clock network alone gives no note. A slope of 0 states the flat rate as a choice and gives no note. A negative slope other than -1 or one that is not finite is `TIM0453`. A slope above 0 needs the tile: the tile is read only then, and an unset tile is `TIM0454`. A timer without placed wires (`timing.wire = none`) never reads the knobs and gives no note.

Cost: one parallel pass over the pins for the boxes (40 bytes per net, dropped after the build), the map build of `sc-grid` (8 bytes per net for the lengths and two arrays of 8 bytes per tile; integer sums, the same at any thread count), the table of box sums and its digest (a fixed tree over the table). Held for the life of the timer: the table, 8 bytes per tile; the map itself is dropped. The peak of a build is 24 bytes per tile when the table is made (the map and two arrays), or the boxes, lengths and two arrays of the map build, whichever is larger. A query is O(1) with at most nine blocks of tiles, and a comparison of two maps reads the digest. All parts run in parallel; the union of the boxes is a tree reduction.

#### Evidence

The published closed form for the capacitance of a line over a plane between two neighbours [@sakurai83] is a ground term from the width, the thickness and the height of the line, plus one coupling term per neighbour that grows as the spacing falls (with the spacing over the height to the power -1.34). A track with a wire on the next track has that term and a track with free neighbours does not, so the mean capacitance per um of a net rises with the share of its length that runs beside other wires, and that share rises with the wire density. The term of the estimate is the first order of this: linear in the density, with one slope.

The form needs the width, the spacing, the thickness and the height of a layer and the permittivity of the dielectric. The LEF reader keeps the width, the spacing and the thickness of a routing layer and ignores the height and the dielectric constant (`HEIGHT`, `DIELECTRIC`), so the slope is not calculated from the stored technology data. It is a value of the user, as the detour factors and the table by length are fitted values.

On the open kits (sky130, ASAP7) no slope is measured. The kit files `data/wire_c_<kit>.json` carry no slope and no tile, so the term is off there and the estimate is the flat one. What the open measurements show is the gap the term is for, not its size: on the routed and extracted sky130 designs of "Timing agreement" and "Flow" above, no flat rate matches the extracted slack on all three designs, and the nets of the worst paths of ibex.full carry more capacitance per um than the pool. Those runs do not separate the wire density from other causes (the layers a net is routed on, its length), and a rate per direction did not close the gap.

With the slope unset the change moves no value. The tests hold the flat estimate bit for bit (`no_slope_builds_no_map_and_is_what_a_slope_of_zero_gives`), and a flow of ibex.minimal up to the legal placement, on ASAP7 at a clock period of 1000 ps and on sky130 at 8000 ps, ends with the same netlist and the same timing figures with and without the change; only the note `TIM0452` is new.

#### What would change it

A slope derived from technology data: a reader that keeps the height and the permittivity of the layers where a file gives them, so the two rates of the closed form follow from the geometry and the slope becomes a derived value of the layer model. A slope fitted on an open kit: the extracted capacitance per um of the nets of a routed open design against the density at their pin boxes, which gives a kit file its slope and tile, or shows no rise, or a rise that a term of the length alone explains; in the last two cases the term goes. A router of our own whose extraction gives the coupling per layer: the term then moves into the layer model.

## Wire capacitance from the tables and the global route

### Decision

The capacitance of a wire before detailed routing is its expected value under the extraction tables, given how full the tracks of its layer and of the layers around it are, on a geometry that keeps the pins where they are. No value of it is fitted on a routed design: every constant is a row of the rules file, the library or a stated assumption, and routed designs only judge the result (`cargo xtask wire-model`). The model is in `sc_rcx_rules::Expect` (the rate of one layer), `sc_grid::rates::RateField` (the rate of every layer in every tile), `sc_route::wire_model` (the occupancy of the tiles from a stored global route) and `sc_route::wire_geom` (the net sum). The timer reads it through `sc_timing::para::TableWire` (section "In the timer").

**Rate.** A wire of a metal at its default width has on each side the row of `Rules::lookup` for the spacing to its nearest neighbour on that side and for the metal above and below it; the capacitance per um is the fringe plus the coupling column of both rows, coupling folded into ground, as `route.extract` adds them, plus the diagonal fringe. The model takes the expectation of those rows over:

- *Neighbours.* Every other track of the layer in the tile is occupied with the probability `p`, independently. The nearest occupied track on one side is then at `k` tracks with the probability `p (1 - p)^(k - 1)` (the geometric law of the first success in independent trials), its spacing is `k` pitches less the width, and no track within the 10 tracks of the pairing window of OpenRCX gives the row of the largest spacing of the tables. At `p = 1` both sides have their neighbour at the track pitch; at `p = 0` neither has one. The capacitance is linear in the rows, so the expectation over the positions along a wire is the expectation over this law. The wire itself is one occupied track: with `s` signal tracks and `b` tracks of supply wires of `N` in the tile, `p = (b + max(s - 1, 0)) / (N - 1)`. The tracks that blockages, via pads, obstructions and pins close are not neighbours: the extraction paints wires only. I found no published pre-route probabilistic extraction in the local library; the law is derived here, not cited.
- *Context.* The extraction paints the metal above and below on the pixels of a layer (its pitch across its tracks), and only signal wires across the wire and all supply wires. A layer covers the wire with the probability of the share of its tracks that are occupied (signal shares count only for a layer that runs across the wire); the layers are independent, and the nearest covering layer on each side is the context, with the fallbacks of `Context::candidates`.
- *Diagonal.* For a layer below the wire that runs the way the wire does, within three layers, the part of its wires that no layer up to the wire's covers directly is looked up in `DIAGUNDER` at the gap to the nearest occupied track of the wire's layer that does not cover it, with four positions against the tracks; the capacitance goes to the signal wire as the target. The source wire has it only where one overlap carries 0.1 fF, which takes an overlap of `0.1 / rate` um (4 to 7 um): a run of at least that length has the source term of each layer above it that runs its way, times the share of the wire length of that layer that lies in runs of at least that length in the stored route.

**Occupancy.** The signal tracks of a layer in a tile are the demand of the stored global route (`Groute::demand`, one `GCell` length per crossed edge) over the length of the tile along the tracks. The supply tracks are the tracks of the open layer less the free tracks with only the special wiring taken out (`UsableBase::wiring_map`).

**Net sum from the pins.** The stored route gives the layers, the `GCell`s and the joins of its runs; the pins give the ends.

- A run is a straight wire on its layer. Its coordinate across is free in its row or column of `GCell`s; its ends are the points where it meets what it joins: a pin (the along coordinate of the pin) or a run of the other direction that a stack of vias joins it to (the across coordinate of that run, where they cross). Two runs of one direction that a stack joins (a stack that passes a layer with no run) share their coordinate across, and the stack joins them at a point in the `GCell` between their other points. A pin off its run is joined by a stub across it.
- The free coordinates are those that make the net shortest: each is the point that minimises the sum of the lengths of the runs it joins and the stubs on it, found by four sweeps over the runs, each at the best of its candidate points (the ends of the intervals the joined runs span, the pins, the ends of the span; the median beyond 64). A net across one `GCell` edge is as long as the distance between its pins and not a `GCell` longer.
- A net with no stored wire (all its pins in one `GCell`) is the minimum-length Steiner tree of its pins (the tree of the timer's estimate), each edge a horizontal part then a vertical one on the lowest horizontal and the lowest vertical layer of the route.
- A run is its width longer than its centre line (the extraction's wire box), and each stack of vias has a landing pad of one width on each layer between its runs and on the first layer for a pin. The length in each `GCell` is priced at the rate of its layer there.
- Resistance is the length times the `RESOVER` value of the metal; a stack costs the cuts between its layers, once per pair of joined runs and once per pin (a pin stack starts below the first routing layer: the pin layer, `li1` on sky130, with its cut).

**In the timer.** An estimator holds a `TableWire` (`Estimator::set_table`; none is the estimate of the fitted table, bit for bit). It has the rate field, the lowest horizontal and vertical layers of the route and the estimated network of each net of the stored route (`sc_route::wire_geom::net_parasitics_pins`: a node at each pin, join and run end, a resistor for each run piece, via stack and stub, half of the capacitance of a piece on each of its two nodes, so a delay reads the resistance of its own path and the sums are those of the net sum). The rates are those of the model of the library (`LibSet::rc_model`, `sc_rckit::expected`) or of its tables (`LibSet::rcx_rules`); the argument `data` of `sc_app::wire_table::table` is for the harness. The rules below for the diagonal term hold for the tables only: a model has no such term.

- **Selection.** `timing.wire = table` is `steiner` with the table: every timer that a command builds on a placed design takes it (`optimize` and its phases, the `timing.*` queries, `cts.report` and `cts.refine`, `io.write_spef`, `route.repair_setup`, the timer views). The session gives the job of each command a source of tables (`sc_app::wire_table::AppTables`, carried by `Job::set_source`), and `Timer::new_scoped_packed` (`sc_timing::table_source`), through which every timer is built, asks it when the estimator it is given has no table; a caller that gives an estimator with a table keeps it. A command that builds a timer with `table` and no source is `TIM0460`; a design with no placement is `TIM0404`, as for `steiner`. The wire data is that of the library, its model (`LibSet::rc_model`) or its extraction tables (`LibSet::rcx_rules`); without either it is `APP1482` (build the library with `rc_model` or `rcx_rules`). The place weights of `place.global`, `place.legalize` and `place.detailed` (`timing_weights`) keep the Steiner model whatever the knob says (note `PLC0804`): they time trial positions of the solver, not a committed placement. `io.write_spef` writes these networks too. The band and joint sizing (`sc-cmd-timing`, `size_input.rs`) is the one reader that still takes the trees of these nets, which have no detour: its moves are judged by the timer with the networks.
- **Source of the route.** A stored global route with capacity inputs (`route.global`) gives `table_with_source`. With none, `pattern_table` routes every net of the placement on the grid the flow gives `route.global`: `timing.table_tile_um` and `timing.table_layer_range`, with the capacity reserve of the knobs `route.estimate.reserve_*`; a missing value is `APP1483`. `timing.table_clock` puts the nets of the clock network on the table (default: they keep the rates of the `wire.*` knobs, and the clock tree builders keep their own rates in both cases).
- **Lifetime.** One table is made for a command and one epoch of the design (`AppTables`: the lock is held while it is built, so timers built at once share it); a timer view that holds a table does not cross a step (`Timing::cross_step`), so each step builds its own from the placement and the route of that step. The demand of the table is frozen inside the command: `optimize` in rounds syncs its timer with the table of the first build, a net whose pins moved takes the source against that demand, and nothing refreshes it before the next command.
- **No silent values.** A layer with no metal number or no wire data (`APP1484`), no resistance per um (`APP1485`), a cut layer with no resistance (`APP1486`) and a library set with no database unit (`APP1487`) are errors; no layer, cut or unit takes 1, 0 or 1000.
- A net whose cells are where its network was made for takes the network. The timer marks it `RcState::Estimated`; a network of the design (an extraction) wins over it and stays `Stored`, and the estimate is never stored in the design.
- Any other net, and a net with a moved, added or removed pin, takes a route of the table's source when it has one (`RouteSource`, below) and else the Steiner tree of the timer with each edge priced by the same rates (`RateField::wire`: the horizontal part on the lowest horizontal layer, then the vertical part, cut at the tiles, with the width at the ends and the diagonal source term) and the via stacks of the pins and the bends from the layers. This is the rule of `sc_route::wire_geom` for a net with no stored wire, except that a bend costs a stack only where the direction changes. A wire with no tree (a planning rate, the strip bound) takes the mean rate of the tiles of its box.
- A net of the clock network takes the table only when the table says so; the clock tree builders and the planning of `sc-opt` and `sc-app` read their own rates and do not read it.
- The source is the pattern router (`route.estimate`: the trees, the layers by dynamic program, one rip-up pass; `PatternRouter::route_one`, the network from `wire_network`). It is loaded in one of two ways. With a stored global route (`sc_app::wire_table::table_with_source`) it holds the routes and the demand of that route, and the networks of the table are those of the route. With no stored route (`sc_app::wire_table::pattern_table`) it routes every net of the placement, and the occupancy of the tiles, and so the rates, are those of these routes; the grid, the layers and the reserve are those of the capacity inputs of a route.
- A net routed by the source meets the demand of the router less its own route: `route_one` takes the index of the net whose stored route goes away (the net itself, or for a buffer the net it splits) and subtracts it in a local list of the cost view (`OwnDemand`); nothing shared is written, so trials run in parallel and give the same value at any thread count. A net with no row in the router (a new net) passes none and meets the full demand. The rest of the demand is frozen: it holds the old routes of other edited nets and none of the trial routes, and a new table (a full build) refreshes it. A net the source cannot route (a pin without a place) takes the tree and is counted (`TableCounts`, `trees` and `failed`).
- A hypothetical net (`hypothetical_net_from`: the buffer move of the incremental update, and the stage of `StageCalc`) takes the route of the source too, so a trial and its commit price the net by the same route. The mean planning rate (`TableWire::mean_unit`, read through `WireCtx::unit_at`) is the mean over the layers the route uses, each weighted by its length in the demand of the route of this design (`with_layer_mix`), per direction, and not over the lowest two layers.
- **Corpus flow.** `bench corpus pnr --set corpus.wire=table` (and `--set corpus.wire_clock=true`) gives every step that carries the timer knobs `timing.wire = "table"` and the grid of the kit. No `route.global` runs before the timing steps: the plain `optimize` refuses a design with a global route (`OPT0304`) and every command that changes a cell or a net drops the route, so every timer takes the pattern routes of the placement it times. The route before the detailed route is made as without the switch. Without the switch no step and no knob changes.
- Who builds a wire on its own, and what it takes: the buffer move of `incr/cone.rs` (`hypothetical_net_replacing`, the origin net subtracted) takes the source; `StageCalc` (`stage.rs`, `hypothetical_net_len`, no origin) takes the source and meets the full demand; the strip bound (`bounded_wire`, the estimator for a net with more sinks than its bound) is a bound, not a route, and keeps the mean rate with the layer mix; the planning rates of `sc-opt` (`wire_rc_per_dbu*` in rebuffering, unbuffering and the design-rule repair) read `StageCalc::unit_at`, the mean rate with the layer mix; `sc_timing::para::wire_ctx`, as the clock tree builders (`sc-app` `cts`) and `sc-opt` `buffered.rs` call it, is the context of the library and the knobs with no table, and keeps its own rates.

### Evidence

Inputs: `ibex.minimal` at 8000 ps and `cv32e40p.default` at 8000 ps (no violation after the first detailed route) and `ibex.full` at 20000 ps (3 violations after 64 iterations), sky130, made by `bench corpus pnr --stop-after droute` at the commit of the change (the checkpoint of the first detailed route and the global route it was made from; the checkpoints of earlier runs are of an older format and are not read), extracted by `route.extract` with the rules file of the platform. Per net, over the nets that have a stored route and an extraction, model over extraction; "bias" is the sum over the sum, "rms" the root mean square error in fF, and the last column the 10th to 90th percentile of the ratio. `est` is the estimate of the timer today (the table by length, written as SPEF from the same checkpoint). `model` is the model above; `det` is the same rates on the layers and the lengths of the detailed route (the wire box of the extraction), which leaves only the spacing, the context and the diagonal as the target; `gr` is the global route between `GCell` centres, no pins.

| design (nets) | arm | all: bias, rms fF, p10-p90 | under 10 um of detailed length: bias, rms fF | 100 um and more: bias, rms fF |
|---|---|---|---|---|
| `ibex.minimal` (13895) | `est` | 0.955, 2.60, 0.77-1.28 | 1.011, 0.22 | 0.946, 6.40 |
| | `model` | 0.951, 2.08, 0.79-1.32 | 1.048, 0.27 | 0.946, 5.13 |
| | `gr` | 0.929, 2.66, 0.00-1.71 | 1.007, 0.77 | 0.926, 6.39 |
| | `det` | 0.986, 0.86, 0.83-1.11 | 0.944, 0.15 | 0.994, 2.01 |
| `cv32e40p.default` (20516) | `est` | 0.987, 2.25, 0.79-1.39 | 1.052, 0.22 | 0.976, 5.92 |
| | `model` | 0.974, 1.49, 0.80-1.42 | 1.056, 0.24 | 0.970, 3.85 |
| | `gr` | 0.947, 2.05, 0.00-1.92 | 1.004, 0.69 | 0.946, 5.15 |
| | `det` | 0.992, 0.86, 0.81-1.12 | 0.939, 0.13 | 1.001, 2.19 |
| `ibex.full` (204886) | `est` | 0.971, 4.08, 0.77-1.27 | 0.996, 0.21 | 0.966, 10.79 |
| | `model` | 0.955, 2.75, 0.82-1.32 | 1.051, 0.24 | 0.951, 7.25 |
| | `gr` | 0.933, 3.45, 0.00-1.87 | 1.006, 0.75 | 0.932, 8.94 |
| | `det` | 0.990, 1.12, 0.83-1.11 | 0.940, 0.14 | 0.996, 2.86 |

The error splits into three. The rates are good: `det` has a bias within 1.4 percent and an rms error of a third to a quarter of the estimate's. The geometry of the model is shorter than the detailed route: its length is 0.93, 0.95 and 0.94 of the detailed length over all nets (1.07 under 10 um, 0.92 to 0.95 above 30 um), the global route alone 0.91 to 0.92. The model is as good as the estimate in bias and better in rms and in the tail: for nets of 100 um and more the rms error is 5.1, 3.9 and 7.3 fF against 6.4, 5.9 and 10.8. For nets under 10 um the estimate is as good (rms 0.2 fF).

What the detailed route has that the global route does not: 12.9 wire boxes per net (180000 on `ibex.minimal`), whose overhang is 4.5 percent of the length, jogs and access wires. The model has the overhang of each run and the pads of each stack; the number of the other segments is a result of the track assignment and the repair of the detailed route, and no law of it is derived from the global route, so the rest, 5 to 7 percent of the length, is left.

By table group, the terms of the extraction against the model (`--terms`; a probe of the extraction sums the length by context and by distance to the nearest neighbour, by metal and by class of fill): the wire terms without the diagonal are 0.996, 1.001 and 0.997 of the extraction on the three designs; the diagonal is 2.5 to 2.9 percent of the capacitance and the target part of it is 0.63, 0.69 and 0.72 of it.

Setup slack over all endpoints, the capacitance of each data net written as SPEF on the Steiner trees of the estimate (the resistance of the estimate; "C and R" also takes the resistance sum of the model), against the extraction of the data nets with the clock nets on the estimate (mean error is model minus reference, in ps):

| design (endpoints, WNS of the reference) | C on the estimate trees | mean error | rms | WNS |
|---|---|---|---|---|
| `ibex.minimal` (2287, -305.4) | `est` | +116.6 | 149.4 | -107.2 |
| | `det` (the ceiling of any geometry) | -1.9 | 46.5 | -305.6 |
| | `model` | +78.7 | 116.5 | -235.5 |
| | `model`, C and R | +82.7 | 116.4 | -226.3 |
| | exact extracted C | -13.4 | 20.5 | -313.0 |
| `cv32e40p.default` (2310, -226.9) | `est` | +35.9 | 103.8 | +0.6 |
| | `det` | +5.2 | 35.9 | -181.2 |
| | `model` | +66.4 | 101.4 | -78.8 |
| | `model`, C and R | +63.8 | 99.5 | -72.4 |
| | exact extracted C | -4.3 | 13.9 | -229.3 |
| `ibex.full` (68440, -760.4) | `est` | +313.2 | 366.9 | +0.9 |
| | `det` | -61.6 | 140.2 | -758.1 |
| | `model` | +322.2 | 375.0 | -315.8 |
| | `model`, C and R | +423.6 | 459.1 | -235.2 |
| | exact extracted C | -162.2 | 204.2 | -868.8 |

The reference is the extraction of the data nets (its network, R and topology) with the clock nets left on the estimate. The exact-C row is the estimate trees with the capacitance of each data net scaled to its extracted total, and the estimate resistance; with the resistance sum of the model instead it is +0.8, +3.2 and +1.9 ps on the three designs. The model has the worst slack nearer to the reference than the estimate has (70, 148 and 445 ps from it against 198, 227 and 761), but it is optimistic in the mean: a bias of 1 percent of the capacitance costs 17 to 20 ps of mean slack on the two small designs and 77 ps on `ibex.full`, and the model is 3 to 5 percent short in the sum, which is its length. `det` has no length error and is the ceiling: -2, +5 and -62 ps.

The nets on the worst paths of `ibex.full` (the 3000 worst endpoints of the reference: 2823 nets, 81 percent with a driver that delays 6 ps or more per fF, `buf_1`, delay buffers and the weakest gates, mostly on `met2` and `met3`, over a third of them 100 um or more long): the first-order error (the delay per fF of each driver times the capacitance error of its net, summed over the nets once) is -3.8 ns for `det`, -22.9 ns for `model` and -25.5 ns for `est`. Of the -3.8 ns of `det`, the diagonal term is -6.2 ns (the extraction has 4540 fF of it on these nets, `det` 3110 fF) and all other terms +2.4 ns; for nets of 100 um and more the two are -5.5 and +5.9 ns, so the capacitance of these nets is right by a cancellation, and the diagonal source term is what the model adds. The other terms are +7.1 ns at a fill of 0.7 and more and -2.9 ns and -1.1 ns below 0.55 and below 0.4: too many neighbours at one track where the tracks are full and too few where they are free. That is the signature of clustering of the occupancy inside a tile (the share of neighbours at one track is 0.40 against 0.19 at low fill on metal 4). No law of it follows from the global route: it is where the detailed router puts the wires of a `GCell` on its tracks, which the stored route (a `GCell` and a layer) does not say, so the occupancy is left independent. What is left of the error on these nets in `model` is their length (-22.7 ns of -22.9 for nets of 100 um and more): the model is 7 percent shorter than the detailed route there.

Resistance (`ibex.minimal`, kOhm summed over all nets, extraction against model): the extraction has 1314.6, of which the vias are 724.5 (the cut from `li1` to `met1` at every pin 418.3, `met1` to `met2` 250.4, `met2` to `met3` 53.0, higher 2.8) and the wires 590.1 (`met1` 235.5, `met2` 307.0, `met3` 27.4, `met4` 20.0), and 25 (1.9 percent) dangles, on no path between pins. The pin cut is next to a pin node and on the path of that sink. With the stacks of the vias of the global route only, with no cut at the pin, the model had the vias at 154 against 724 and 0.54 of the extraction in all. With the stack of every join and every pin it has 682.7 kOhm of vias (0.94 of the extraction) and 496.9 of wires (0.84: the length), and 0.90, 0.92 and 0.89 of the extraction in all on the three designs; the part that is missing is the wire length and the vias of the jogs of the detailed route. The sum over all wires and vias is not the resistance of a path: the timer needs the tree.

Cost of the model (the rate field and the sum over all nets, best of three, on a loaded host): `ibex.full` (85849 tiles, 5 layers, 204886 nets) 2.7 s at 1 thread and 0.44 s at 8 threads (3.3 s of CPU, parallel efficiency 0.9); `ibex.minimal` 0.20 s and 0.05 s; `cv32e40p.default` 0.31 s and 0.06 s. The Steiner tree of the nets with no stored wire, the join graph of the runs and the diagonal term are most of it. The peak resident set of the command is 346 MiB after loading `ibex.full` and 2210 MiB at the end, which includes the extraction.

A design that no choice of the model looked at: `cvfpu.fp32_fma` on sky130 at its corpus period of 28000 ps (the smallest other design of the corpus that routes with no violation; 5075 nets), run once to the end of the first detailed route after the code of the model was final (commit 48c943303), with no violation after it. Per net, bias, rms in fF and p10 to p90 of the ratio: `est` 1.089, 1.38, 0.84-1.65; `model` 1.008, 0.83, 0.79-1.52; `gr` 0.970, 1.21, 0.00-2.18; `det` 0.993, 0.55, 0.80-1.15. The wire terms without the diagonal are 1.000 of the extraction and the diagonal 0.81 of it; the model is 0.970 of the detailed length and 0.963 of the resistance. Setup slack of its 42 endpoints, mean error, rms and WNS in ps (the reference has WNS +650.7): `est` -449.2, 488.7, +93.8; `model` +22.5, 28.1, +678.5; `model` with the resistance +5.7, 14.2, +658.6; `det` -32.6, 36.9, +626.9. The model is better than the estimate here by more than anywhere else, on a design of 4370 cells whose paths are few and long.

Setup slack through the timer (`cargo xtask timer-table`, the checkpoints above, the first three at the commit of the change): the timer with the table of the global route (`table`: the network of each net, resistance of each path), the same tables with no network (`trees`: every net the Steiner tree priced by the tiles, the form of a net with no valid global route) and the timer of today (`est`), against the timer on the extraction of the data nets, the nets of the clock tree on the estimate in every row. Mean error (row minus reference), rms and worst slack in ps, 8 threads:

| design (endpoints, WNS of the reference) | arm | mean error | rms | WNS |
|---|---|---|---|---|
| `ibex.minimal` (2287, -298.5) | `est` | +114.7 | 146.1 | -121.0 |
| | `table` | +96.4 | 125.0 | -236.7 |
| | `trees` | +353.4 | 421.3 | -17.8 |
| | `pattern` | +112.6 | 137.7 | -233.5 |
| `cv32e40p.default` (2310, -260.6) | `est` | +43.6 | 107.8 | -54.6 |
| | `table` | +78.3 | 109.0 | -86.1 |
| | `trees` | +392.2 | 448.9 | +62.6 |
| | `pattern` | +76.5 | 114.7 | -64.7 |
| `ibex.full` (68440, -755.4) | `est` | +306.1 | 347.9 | -105.1 |
| | `table` | +409.5 | 440.4 | -250.8 |
| | `trees` | +1362.8 | 1405.2 | +904.8 |
| | `pattern` | +502.4 | 538.6 | -146.5 |
| `cvfpu.fp32_fma` (42, +650.7) | `est` | -452.6 | 492.3 | +90.0 |
| | `table` | +27.6 | 33.0 | +684.3 |
| | `trees` | +888.1 | 965.8 | +1724.4 |
| | `pattern` | -25.4 | 30.0 | +618.9 |

The table is closer to the reference than the estimate in the worst slack on all four designs and in mean and rms on `ibex.minimal` and `cvfpu.fp32_fma`; on `cv32e40p.default` and `ibex.full` its mean is more optimistic than the estimate's and its rms is no better (the length it is short by, the first gap below). The trees alone are far too optimistic: no detour factor and no jogs, 1.3 to 1.4 ns on `ibex.full`. The nets of the clock tree take the table with `--clock`; the reference keeps them on the estimate, so the row then also measures their change (rms 185 ps on `ibex.minimal`, 170 ps on `cv32e40p.default`). `pattern` is the same tables with no stored route: the pattern router of the estimate routes every net of the placement and the occupancy is that of those routes (it is made in 0.1 to 0.3 s on the three small designs and 6.0 s at 8 threads on `ibex.full`). It reads no route of the checkpoint, only its tile size, layers and reserve. It is shorter than the maze and detailed route, which `ibex.full` shows most (its mean error is +502 ps).

**Why a net with no network is too fast, and the trap.** Over the data nets that have a route and an extraction (`--split`, sums over the nets; the three small designs and `ibex.full` agree within 0.03): the Steiner tree is 0.94 to 0.96 of the length of the network of the route, its capacitance per um 0.86 to 0.87 of the network's (the tree runs on the lowest layers, the route on the layers it chose), so its capacitance is 0.81 to 0.84 of the network's and 0.79 to 0.82 of the extraction (the network has 0.95 to 1.01 of the extraction), and its resistance 1.08 to 1.21 of the network's. Of the 16 to 19 percent of capacitance that the tree lacks, about 5 points are length and 13 points rate. The trap is the drop test (`--drop-every 10`): the networks of one net in ten are dropped, nothing moves, and the timer is built again. The change of the mean setup slack of every endpoint, in ps:

| Row | ibex.minimal | cv32e40p.default | cvfpu.fp32_fma | ibex.full |
|---|---|---|---|---|
| `table`, dropped nets take the tree | +24.9 | +16.2 | +118.9 | +44.2 |
| `table+source`, dropped nets take the source | +1.2 | +2.4 | -6.8 | +0.7 |
| `pattern`, dropped nets take the source | -2.5 | -2.0 | +3.0 | -57.2 |

A net that falls from its network to the tree looks faster with nothing changed. With the source it is routed against the demand of the stored global route less its own route, and the mean is within 7 ps (rms 8 to 27 ps). In the `pattern` row the demand is that of the estimate, whose routes were made one after the other against the demand of the nets routed before them, and a net routed again meets the demand of all the others: its route is a little longer, which is the reading of the residual on `ibex.full`, not a separate measurement.

**Slack against the reference** (`cargo xtask timer-table --source --pattern`; mean error, rms and WNS in ps; the reference WNS in the first column):

| Design (reference WNS) | `est` | `table` and `table+source` | `pattern` |
|---|---|---|---|
| ibex.minimal (-298.5) | +114.7 / 146.1 / -121.0 | +96.4 / 125.0 / -236.7 | +112.6 / 137.7 / -233.5 |
| cv32e40p.default (-260.6) | +43.6 / 107.8 / -54.6 | +78.3 / 109.0 / -86.1 | +76.5 / 114.7 / -64.7 |
| cvfpu.fp32_fma (+650.7) | -452.6 / 492.3 / +90.0 | +27.6 / 33.0 / +684.3 | -25.4 / 30.0 / +618.9 |
| ibex.full (-755.4) | +306.1 / 347.9 / -105.1 | +409.5 / 440.4 / -250.8 | +502.4 / 538.6 / -146.5 |

With every net on its stored network `table` and `table+source` are the same row; they differ when nets are dropped or edited.

**Trial against commit** (`--trial N`: a buffer on one sink of a net with three pins or more, `Timer::evaluate` against the same buffer committed and the timer synced; prediction minus commit of the worst slack of the endpoints of the cone, in ps; only trials with a finite endpoint count, 8 to 27 of the 40 or 60 picked):

| Design (trials) | `est` mean / sd | `table+source` mean / sd |
|---|---|---|
| ibex.minimal (27, 27) | +13.0 / 42.3 | +11.0 / 36.7 |
| cv32e40p.default (21, 20) | +7.9 / 28.3 | +8.7 / 29.7 |
| cvfpu.fp32_fma (10, 9) | -0.00 / 0.03 | -0.00 / 0.03 |
| ibex.full (8, 8) | -0.02 / 0.06 | -0.02 / 0.04 |

The two rows are within the noise of so few trials. The error on the two small designs is the same with and without the table, so it does not come from the wire; its cause is not measured. On a small design of the tests a buffer trial equals its commit bit for bit with a source, and does not when the source is left out of the hypothetical net.

Full build and update of `ibex.full` (204886 nets), one thread, on a host of load 30 to 40, so only the order of magnitude counts: build `est`, `table`, `table+source`, `pattern`, and `pattern` with every net routed by its source: 18.7, 16.2, 16.2, 14.5 and 21.1 s; the update after 1008 moved cells 14.0, 14.9, 13.4, 13.1 and 15.3 s; peak resident set above the loaded design 353, 379, 373, 385 and 354 MiB (build). Routing every net by the source costs about 7 s more than serving them from the table at 1 thread (179000 nets, 40 us a net, from the difference). One buffer evaluation (`Timer::evaluate`, one thread, 8 trials) takes 82 ms with `est`, 128 ms with `table`, 121 ms with `table+source` and 95 ms with `pattern`: about 40 ms more than the present estimate, which includes the route of the nets of the trial and the pricing of the others in the cone; the route alone is not timed apart.

### Known gaps

- The length: the model is 5 to 7 percent shorter than the detailed route, which has jogs, access wires and detours the global route does not show.
- The occupancy inside a tile is clustered, and the errors by fill cancel in the sum.
- Both sides of a wire take its own context, where the extractor reads the row of the lower neighbour for the pair; a neighbour of another width, a wire of the same net next to it and tracks off the grid are not modelled.
- The diagonal source term assumes the overlap blocks are as long as the runs.
- A net with no valid global route has the Steiner tree only: no detour factor, the length of the minimum tree, and a bend costs a stack only where the direction changes.

## Revisit when

A step reads the model in the timer and measures timing against it; a published model of the spacing law of a router (not a track-occupancy assumption) exists; or a design shows a layer whose neighbours are clearly not independent (a bus on adjacent tracks), in which case the run-length of occupied tracks replaces the independent law.

## Revisit when

Tables from a field solver on published process data exist for a platform. The extraction could then be compared with a solver, not with another extractor.

The estimate becomes a length- and layer-dependent model (the one delay model for buffered nets), or another design shows a rate of the worst paths far from 0.224 fF per um: the fit of the wire estimate is then run again on the corpus. A kit whose reference estimate or extraction changes (another stack, corner or router) refits its stub capacitance with `cargo xtask wire-rc-fit`.
