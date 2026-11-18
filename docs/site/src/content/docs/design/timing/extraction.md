---
title: Parasitic extraction
---

## Decision

`route.extract` builds an RC network for every routed net from its wires, vias and pins. It is level-1 table extraction with the pattern tables of the open-source OpenRCX rules files of the reference platforms [@openroad-rcx-code]. The tables are an input: the networks, the storage and the timer do not depend on where they come from.

- **Wire resistance** is the sheet resistance of the layer from the library, scaled by the default width over the width of the wire. A via has the resistance of its library row. For sky130 the tech LEF has no via resistance, so the library rows come from the `set_layer_rc -via` values of the platform script [@orfs-sky130hd-setrc].
- **Wire capacitance** comes from the pattern tables of the rules file, looked up by metal, width, spacing and the metals around the piece. The result is capacitance to ground and coupling capacitance per piece.
- **Via capacitance** is the fringe of the top pad of the via.
- **Coupling** is folded into the capacitance to ground. The database stores no coupling capacitor, so a network has none, and the result says so.
- **Neighbours** are the shapes of other nets on the same layer within the largest spacing of the tables: routed wires, pins, obstructions, and supply and special wires. The power grid is therefore part of the context of every signal net, and it must be in the design when the extraction runs.
- **Layers** are numbered from the bottom: the first routing layer of the library is metal 1 of the rules. The library must have as many routing layers as the rules have metals, otherwise the command stops (`APP1434`).
- **Structure.** The network of a net is a graph of nodes and resistors built from the touching shapes, not from a nearest-wire search. A wire end on nothing stays a node with its resistance and capacitance. A loop is kept as a loop; the timer then times the net with its estimate and says so.
- **Parallel work.** Nets are extracted in parallel, one task per net, largest first. The output is the same at any thread count. Peak memory is the shared neighbour index plus, per thread, the working set of its largest net.

The same networks are read from and written to SPEF; see [SPEF reader and writer](/design/formats-and-io/spef/). A net with a stored network uses it in the timer in place of its estimate; a net without one keeps the estimate.

## Evidence

The check is `cargo xtask bench timing-correlate --design ibex.minimal --parasitics extracted` (OpenSTA and OpenROAD of `nix develop .#ref`). It routes the pinned `ibex.minimal` netlist (sky130, 16021 nets) with the reference flow, extracts the routed DEF with `route.extract` (rules file of the sky130hd platform, corner tt), and compares per net with the SPEF that OpenRCX wrote for the same DEF. The supply nets are declared before the DEF is read, so the grid is in the design. Every net is matched by name: 16021 of 16021 (134 of them by the port, see the SPEF page). The NAS load average was 11 at the start and 10 at the end; the run is deterministic and the load does not change the numbers.

| | median | p90 | p99 | max | signed median |
|---|---|---|---|---|---|
| net total C, relative error | 0.0443 | 0.1131 | 0.2191 | 0.4977 | -0.0363 |
| net total R, relative error | 0.0833 | 0.1553 | 0.2019 | 0.2462 | -0.0833 |

Sums over the 16021 nets: C 128779 fF (ours) against 140756 fF (-8.5 %), R 1357 kOhm against 1550 kOhm (-12.4 %). A negative signed error means ours is smaller.

The capacitance error grows with the metal: the median signed error is -0.026 for nets with most wire on met1, -0.044 on met2, -0.119 on met3, -0.133 on met4 and -0.198 on met5 (8 nets). By length it is -0.009 below 10 um and -0.091 from 200 um up.

Slack of the 2398 endpoints that both timers report, in ps:

| comparison | rho | median difference | p99 | max | worst slack |
|---|---|---|---|---|---|
| our timer on our networks against OpenSTA on the OpenRCX SPEF | 0.9960 | 191.8 | 355.7 | 559.0 | -344.6 / -559.7 |
| our timer on our networks against OpenSTA on our SPEF | 0.9996 | 25.2 | 67.8 | 71.3 | -344.6 / -280.3 |
| OpenSTA on our SPEF against OpenSTA on the OpenRCX SPEF | 0.9974 | 232.2 | 356.1 | 554.3 | -280.3 / -559.7 |

The second row compares timers on the same wires: they differ by 25 ps at the median, so the delay calculation on stored networks is not the main source of the difference. The third row compares one timer on two extractions: the difference of the slack comes from the extraction. OpenSTA reports no partially annotated driver for either file.

Agreement with OpenRCX shows that the extraction is consistent with its tables. It does not show accuracy against the silicon or a field solver: the reference solver and the permittivities that produced the OpenRCX tables are not recorded.

### Known differences

- The wire resistance is about 8 % below the OpenRCX value at the median. We take the sheet resistance from the library; OpenRCX takes the resistance of its rules file, and the two sources differ.
- The upper metals read low. The area capacitance to metal that crosses a wire on another layer and the diagonal coupling to wires on the layers above and below are not modelled, and the share of such capacitance grows with the layer.
- Short nets (a few tenths of a um) read up to 50 % high. The worst of them are the nets with a via, where we add the pad fringe of the via. OpenRCX gives several of these nets less via capacitance than ours; the cause is not traced.
- The worst slack of the run is optimistic by 215 ps against OpenSTA on the OpenRCX SPEF, with a median difference of 192 ps over all endpoints.

## Revisit when

Tables from a field solver on published process data exist for a platform. The extraction could then be compared with a solver, not with another extractor.
