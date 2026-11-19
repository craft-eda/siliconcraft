---
title: Parasitic extraction
---

## Decision

`route.extract` builds an RC network for every routed net from its wires, vias and pins. It is level-1 table extraction with the pattern tables of the open-source OpenRCX rules files of the reference platforms [@openroad-rcx-code]. The tables are an input: the networks, the storage and the timer do not depend on where they come from.

The extraction computes every term that OpenRCX computes, by the rules of OpenRCX, so that the error of each term against OpenRCX is small and terms cannot cancel. Source lines below are files of OpenRCX at the commit of [@openroad-rcx-code].

- **Wire box.** A DEF path is its centre line widened by half its width and lengthened by its extensions, half the width at both ends by default. The own length of a wire, the boxes of its neighbours, the boxes of the metal above and below, and the resistance use this box, so a wire is its width longer than its centre line. The debug trace of OpenRCX shows it: a path of 6670 on met3 is a shape of `DX=6970`.
- **Wire resistance** is the value per um of row 0 of the table `Metal m RESOVER 0` of the rules file, at the default width of the layer, times the length of the wire box (`getResCapTable` in `extmain.cpp:256-330`, `getShapeRC` in `netRC.cpp:290-400`, `extDistWidthRCTable::getRes` in `extmeasure_res.cpp:347`). OpenRCX has no width term. A wire wider than the default width of its layer has its resistance scaled by the default width over its width, because a wide wire is a parallel set of narrow ones; a narrower wire is not scaled. This differs from OpenRCX only for non-default wires. A via has the resistance of its library row, once per via, as in `getViaResistance` (`netRC.cpp:159`). For sky130 the tech LEF has no via resistance, so the library rows come from the `set_layer_rc -via` values of the platform script [@orfs-sky130hd-setrc]. A metal without a `RESOVER` table takes the library resistance and says so (`EXT0116`).
- **Wire capacitance** comes from the pattern tables, looked up by metal, width, spacing and the metals around the piece. The wire is cut where its neighbourhood changes; each cut piece takes one row per side: the fringe and the coupling column, folded into capacitance to ground.
- **Metal above and below** is found on a pixel grid, as OpenRCX measures it. Each layer has cells of its pitch across the tracks and its default width along them (`initSearchForNets`, `extFlow.cpp:267-338`; `initPlanes`, `extFlow.cpp:924-975`), counted from the lower left corner of the die (`netRC.cpp:1800`). A shape paints every cell from the one of its lower edge to the one of its upper edge, both included (`gs::box`, `gs.cpp:178-240`). The wire is looked up on the cell rows from the one of its lower edge, one more for each full cell of its width (`gs::getSeq`, `gs.cpp:290-390`), and touching cells are one run that ends one database unit before its last cell (`(end + 1) * resolution + origin - 1`). Only signal shapes across the wire are painted, and all shapes of special wiring (`addShapeOnGS` and `matchDir`, `extFlow.cpp:202-210` and `852-873`; `addNetSboxesGs`, `extFlow.cpp:900-915`). A layer without direction, pitch or width has no cells and is taken as it is (`EXT0114`, `EXT0115`). The trace of three nets confirms the rule: the length under metal of two blocks of one net is 679 and 1447 in OpenRCX, and the cells give 680 less 1 and 1450 less 3, where the exact overlaps are 480 and 490. Over the 77 blocks with one context of the three nets, 64 agree within 2 nm with the cells against 9 with exact overlaps.
- **Pairs.** OpenRCX measures a pair of neighbouring wires once, with the wire of the lower track as the source. The context and the width of the source give the row, and both wires get its fringe and its coupling (`measureRC`, `extmeasure.cpp:2502`, adding to both wire pieces at `2477-2481`). The low side of a wire therefore takes the neighbourhood and the width of its low neighbour at each position. A side with no neighbour, and a supply neighbour, take the own neighbourhood. In the trace of a 0.8 um wire the two facing blocks over the same length have the contexts `under M4` (source below) and `under M5` (source the wire).
- **Diagonal capacitance** is the `DIAGUNDER` term. For a wire on metal m and each metal k from m+1 to m+3, the part of the wire that no metal up to and including k covers directly is looked up against the wires of k that run the same way, on the tracks of k from the track of the wire outward (0, +1, -1, +2, -2, +3, -3). A position goes to the first track that has a wire there. The capacitance is the overlap times the fringe of `Metal m DIAGUNDER k` at the gap, at the width of the source (`computeDiag` and `computeDiagOU`, `extmeasure.cpp:1277-1411`; `underFlowStep`, `extmeasure.cpp:1583`; `calcDiagRC`, `extmeasure.cpp:1967`; the tracks `getDgPlaneAndTrackIndex`, `extmeasure.cpp:1237`, `buildDgContext`, `extCC.cpp:610`). It is ground capacitance of the upper wire, and capacitance of both wires when one overlap has 0.1 fF or more and the nets differ (`makeCcap` and `addFringe`, `extmeasure.cpp:1922-1965`). A supply wire as target has no segment and the capacitance is dropped. We apply the 0.1 fF rule per overlap, OpenRCX per measured block.
- **Via capacitance** is not extracted. `getViaCapacitance` (`netRC.cpp:203-290`) computes the fringe of the pad, but `setResAndCap` (`netRC.cpp:437-466`) stores it only when `getScaledCornerDbIndex` (`netRC.cpp:1269-1280`) returns a scaled corner, and it returns none whenever `_batchScaleExt` is set, which is its value in `extRCap.h:2684` and is never changed. Two process corners of one model are refused (`RCX-0433`), a rules file with two models crashes OpenRCX, and `-corner_cnt 2` gives the file of one corner. So no run of OpenRCX has via capacitance, and the reference SPEF has none.
- **Coupling** is folded into the capacitance to ground. The database stores no coupling capacitor, so a network has none, and the result says so.
- **Neighbours** are the wires of other nets on the same layer within the largest spacing of the tables, supply and special wires included. Pins and obstructions are not neighbours and not context: OpenRCX paints and searches wires only (`addNetShapesGs`, `addNetSboxesGs`, `extFlow.cpp:875-915`). The power grid is part of the context of every signal net, so it must be in the design when the extraction runs. Wires of the same net are not neighbours.
- **Layers** are numbered from the bottom: the first routing layer of the library is metal 1 of the rules. The library must have as many routing layers as the rules have metals, otherwise the command stops (`APP1434`).
- **Structure.** The network of a net is a graph of nodes and resistors built from the touching shapes, not from a nearest-wire search. A wire end on nothing stays a node with its resistance and capacitance. A loop is kept as a loop; the timer then times the net with its estimate and says so.
- **Parallel work.** Nets are extracted in parallel, one task per net, largest first. The diagonal pass runs first, over all wires in parallel, split by wire length. Its entries are grouped by net with one counting sort over the entries (a few per wire), which is serial and small next to the lookups of the wires; each net then adds its entries to its nodes. The output is the same at any thread count. Peak memory is the shared neighbour index and the entries of the diagonal pass plus, per thread, the working set of its largest net.

The same networks are read from and written to SPEF; see [SPEF reader and writer](/design/formats-and-io/spef/). A net with a stored network uses it in the timer in place of its estimate; a net without one keeps the estimate.

## Evidence

The check is `cargo xtask bench timing-correlate --design ibex.minimal --parasitics extracted` (OpenSTA and OpenROAD of `nix develop .#ref`). It extracts the routed DEF of the reference run of the pinned `ibex.minimal` netlist (sky130, 16021 nets) with `route.extract` (rules file of the sky130hd platform, corner tt), and compares per net with the SPEF that OpenRCX wrote for the same DEF. The supply nets are declared before the DEF is read, so the grid is in the design. All 16021 nets are matched by name.

OpenRCX does not report its terms, so the check splits them. The capacitance of a lookup is linear in the columns of the table it picks, and each lookup picks one table, so a run of OpenRCX on a rules file where only one column of one table group is not zero gives that term of every net. Nine such runs add up to the run with the unchanged file (140755.8 fF each, difference 0.000 %). Ours come from the `terms` parameter of `route.extract`. The error of a term of a net is its difference in fF as a share of the capacitance of the net in the OpenRCX SPEF, so the errors of the terms add up to the error of the net. The sums are over the 15481 nets with capacitance that both sides have; the error columns are over the same nets, in percent of the net.

| term (fringe or coupling column) | ours, fF | OpenRCX, fF | sum difference | median abs error | p99 abs error |
|---|---|---|---|---|---|
| over substrate, fringe | 3235.0 | 3371.7 | -4.1 % | 0.04 % | 3.84 % |
| over substrate, coupling | 11698.8 | 12082.6 | -3.2 % | 0.07 % | 6.26 % |
| over metal below, fringe | 11265.6 | 11117.6 | +1.3 % | 0.00 % | 2.50 % |
| over metal below, coupling | 14012.0 | 13718.6 | +2.1 % | 0.00 % | 2.04 % |
| under metal above, fringe | 18915.6 | 18827.4 | +0.5 % | 0.28 % | 7.11 % |
| under metal above, coupling | 39295.6 | 39035.5 | +0.7 % | 0.37 % | 8.66 % |
| over and under metal, fringe | 20000.6 | 19762.9 | +1.2 % | 0.00 % | 3.86 % |
| over and under metal, coupling | 16442.9 | 16054.0 | +2.4 % | 0.00 % | 2.59 % |
| diagonal, fringe | 3500.5 | 3784.4 | -7.5 % | 0.06 % | 3.32 % |

Per net, the total capacitance has a relative error of 0.0062 at the median, 0.0301 at p90, 0.1020 at p99 and 0.3714 at the maximum (signed median +0.0022). The sum over the nets is 141383 fF (ours) against 140756 fF (+0.45 %). The total resistance has a relative error of 0.000001 at the median, 0.0035 at p99 and 0.0155 at the maximum; the sum is 1549.4 kOhm against 1550.0 kOhm (-0.04 %). The check prints the same table for each class of nets: by wire length, by the layer with most wire and by the number of vias. The limits of `bench/reference/timing.toml` hold for every term and class.

Slack of the 2398 endpoints that both timers report, in ps:

| comparison | rho | median difference | p99 | max | worst slack |
|---|---|---|---|---|---|
| OpenSTA on our SPEF against OpenSTA on the OpenRCX SPEF | 0.9999 | 4.2 | 28.8 | 35.2 | -560.2 / -559.7 |
| our timer on our networks against OpenSTA on our SPEF | 0.9990 | 21.7 | 65.6 | 70.8 | -621.5 / -560.2 |
| our timer on our networks against OpenSTA on the OpenRCX SPEF | 0.9989 | 31.4 | 69.9 | 76.7 | -621.5 / -559.7 |

The first row compares one timer on two extractions: the difference of the slack that comes from the extraction is 4 ps at the median. The second row compares two timers on the same wires: the delay calculation on stored networks differs by 22 ps at the median, and it makes our timer the more pessimistic one on the worst path. OpenSTA reports no partially annotated driver for either file.

Cost on the routed ibex, extraction step only (the build host, load average about 3): 12.1 s of CPU, 12.2 s wall at 1 thread, 1.66 s wall at 8 threads (parallel efficiency 0.94). Peak memory of the run is 376 MiB with the design alone and 428 MiB with the extraction at 8 threads.

Agreement with OpenRCX shows that the extraction is consistent with its tables and rules. It does not show accuracy against the silicon or a field solver: the reference solver and the permittivities that produced the OpenRCX tables are not recorded.

### Known differences

- **Nets under 10 um.** The tail of the error is in short nets. In this class the net capacitance has a p99 error of 13.8 % (7738 nets) and the under-metal terms have a p99 of 9.3 % (fringe) and 11.4 % (coupling). The worst nets are met1 wires of 0.8 to 2.3 um that have 0.05 to 0.1 fF too much (one of them 0.200 fF against 0.146 fF). The sum of the error of this class is +54.0 fF in the under-metal coupling column and +15.9 fF in its fringe column over all of the 7738 nets, so 0.007 fF per net. OpenRCX applies the row of a same-net neighbour with fringe only (`OverSubRC_dist` and `_sameNetFlag`, `extmeasure.cpp:2338-2400`); we treat a same-net wire as no neighbour. It also evaluates its table lines on a 4 nm grid and truncates the distance. Neither has been measured.
- **Diagonal term.** The sum is 7.5 % below OpenRCX. The 0.1 fF rule is applied per overlap and not per measured block.
- **Non-default rules.** The resistance of a wire wider than the default width is scaled by the width ratio; OpenRCX has no width term. The reference run has no net with a non-default rule, so only a unit test covers the scaling.
- **Supply as source.** A neighbour of special wiring is measured with the own neighbourhood of the wire, not with its own.
- **Delay calculation.** The timer of `sc` differs from OpenSTA by 22 ps at the median on the same SPEF; it is not an extraction difference.

## Revisit when

Tables from a field solver on published process data exist for a platform. The extraction could then be compared with a solver, not with another extractor.
