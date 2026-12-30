---
title: Antenna check
description: route.antenna_check, the partial net, the ratios and limits, the exact union, the parallel structure, and where it differs from the reference checker.
---

## Decision

`route.antenna_check` (module `antenna` of `sc-drc`) checks the regular wiring of a routed design against the antenna rules of the library. It is a query. It reports the ratios of every gate on every layer and the violations, and never edits the design. The method is the process antenna appendix of the LEF/DEF reference [@lefdef60]; where the reference leaves a point open, the choice follows the published source of the OpenROAD checker [@openroad-ant-code] and is stated below.

## Method

For each net, each oxide model and each routing or cut layer `L` from the bottom up:

1. The partial net at `L` is the connected component of the net's metal and cuts on the layers up to `L`. Two shapes connect when they touch on one layer, or when a cut touches the metal of the layer above or below it. The shapes of one cell pin are one node, so a pin joins everything it touches. The metal of a cell pin is metal of the net, whatever the cell: the metal area of a pin is its geometric metal area plus its `ANTENNAPARTIALMETALAREA` [@lefdef60, p. 67].
2. Its gates are the input pins in the component whose gate area of the model, taken at or below `L`, is above 0. A net without a gate is not checked (`nets_without_gates`). Top-level pins are not gates.
3. The area on `L` is the exact area of the union of its shapes on `L` plus the partial metal (or cut) areas of the pins in the component. The side area is the perimeter of the union times the layer thickness plus the partial side areas of the pins. The diffusion area is the sum of `ANTENNADIFFAREA` of the pins in the component, taken at or below `L`.
4. The partial area ratio is the area factor times the area over the gate area. With diffusion the numerator is the factor times the area times the `ANTENNAAREADIFFREDUCEPWL` factor at the diffusion area, minus `ANTENNAAREAMINUSDIFF` times the diffusion area, and the denominator is the gate area plus `ANTENNAGATEPLUSDIFF` times the diffusion area. `DIFFUSEONLY` factors apply with diffusion only. The side ratio is the same with the side area and the side factor.
5. The limit is the plain ratio of the layer when the diffusion area is 0 and the layer has one, else the `PWL` diffusion ratio at the diffusion area: linear between points and, below the first and beyond the last point, the line of the last segment (a table of one point is flat), the way the reference checker evaluates a table [@openroad-ant-code]. The LEF/DEF reference does not say what a table gives outside its points. The reader refuses points whose diffusion areas do not ascend (`LEF0013`), so no segment has length 0. A ratio without a limit is not checked.
6. The cumulative ratio of a gate on `L` is the sum, along the layers of the stack, of the partial ratios of the pieces that hold the gate, never below 0 (a negative layer from `ANTENNAAREAMINUSDIFF` does not hide the damage above it). A layer continues from the last layer of its own kind, or from the layer just below it of either kind when its rule has `ANTENNACUMROUTINGPLUSCUT`; side ratios follow the metal layers. The `ANTENNAMAX*CAR` values of a pin enter as the damage of the cell's own metal and are not added twice.

One row is one gate on one layer under one oxide model. The violations are the rows over a limit, one code per ratio: partial area (`DRC0201`, cut layers `DRC0205`), partial side area (`DRC0202`), cumulative area (`DRC0203`, cut layers `DRC0206`), cumulative side area (`DRC0204`).

### The open point: two pieces on one layer that reach one gate

Two pieces of metal on `L` that are connected to the same gate only through lower layers are one partial net, so their areas add and they are one row for the gate. The reference checker does the same: it merges the nodes of a layer that share a pin transitively and sums the geometry of the group (`calculateAreas`, "nodes sharing an iterm are one physical piece of metal" at line 407, "sum the geometry of each checked group's nodes" at line 423 of `AntennaChecker.cc`). The alternative, checking each piece against the gate alone, would give a smaller ratio than the physical charge on the gate and hide a violation. Pieces that are joined only through a higher layer are separate partial nets at `L`; the test `metal_joined_only_by_a_higher_layer_is_not_in_the_lower_partial_net` pins it.

## Parallel structure

```mermaid
flowchart LR
  shapes["Regular wires and vias (extract)"] --> w["Counting sort by net"]
  pins["Cell pins by net"] --> w
  w --> split["Tasks cut by cost"]
  split --> t1["Task: nets of a range"]
  split --> t2["Task: ..."]
  t1 --> join["Join in task order"]
  t2 --> join
  join --> out["Rows, counts, worst ratios, notes"]
```

- The wires and pins are grouped by net with two parallel counting sorts. The cost of a net is its shape count plus eight per pin, cut into tasks of about equal cost, so a clock net with thousands of gates is a task of its own and thousands of small nets share one. Idle threads take the next task (work stealing).
- A net is checked by one thread: a union-find over a dense local index (its own elements, then its pins), sized by the net and not by the design. Results are joined in task order, so rows, counts and notes are the same at any thread count (`the_check_is_the_same_at_any_thread_count`). The worst ratio per layer is a maximum, which does not depend on the order.
- Peak memory beyond the input: per running task, the largest net of its range (elements, parents, pieces and `models x layers x pins` piece indexes) plus the rows it keeps. Without `ratios_out` only the rows with a violation are kept.
- Serial parts: the flags of the nets with top-level pins (a pass over the I/O pins, which grow with the pins of the die, not with the shapes), the notes, and the text of the output files, which is sorted in parallel and written by one thread.

## Pins and shapes left out

A pin on a routed net is left out, with a message that gives the count and the first pin, when its instance is not placed (note `DRC0215`), when its master has no pin of that name or the instance is no library cell (warning `DRC0216`), and for each pin with a shape that leaves the coordinate range, whose shape alone is left out (warning `DRC0217`).

## Exact union and the choice of data structures

Area and perimeter of the union of rectangles come from one sweep with a segment tree of covered lengths [@bentley77-klee]: the area is the covered length times the step to the next event, the perimeter the sum of the changes of the covered length at the events, and a second sweep with the axes swapped for the other direction [@lipski80-contour]. Both are exact integers in DBU. At one coordinate the additions apply first and the removals after, and the change of the covered length is counted after each group, so the edges of two spans that end and start at one coordinate are both counted. `tests/it/antenna.rs` compares area and perimeter with a grid oracle on random rectangles with a fixed seed. `poly.rs` was not reused: it builds a grid over all coordinates of the polygon (quadratic in the rectangles of a long net, capped at `MAX_CELLS`), which is wrong for a clock net.

Crates checked first. Union-find: `petgraph::unionfind` is in the lock file through other crates but is a graph crate with a `usize` API; the structure here is twenty lines over a `Vec<u32>` that the union step needs as a dense local array and that must give the same roots at any call order (the smaller index is the root). Touching pairs: `rstar` [@rstar-013] is already a dependency of `sc-route` and `sc-cts` (licence passes `cargo deny`), used above 32 rectangles per layer, with a loop over all pairs below it. `geo` and boolean-overlay crates work in floating point and give the union polygon, not an exact integer measure.

## Where it differs from the reference checker

- `THICKNESS` is kept exactly in microns. The reference database rounds it to database units. The sky130 values are exact at 1000 per micron.
- The reference checker adds the shapes of a block pin to the net only on a layer where the pin states a partial metal area; here the shapes of every pin are metal of the net.
- All oxide models are checked, each with its own gate areas. The reference checker reads the default model only.
- A routing layer with a partial side ratio (plain or `PWL`) and no `THICKNESS` is a warning (`DRC0211`) and its side ratios are not checked; the reference checker stops with an error.
- Top-level pins and special wiring are not part of any net (as in the reference checker); `DRC0212` counts the routed nets that reach top-level pins.

## Agreement with the reference checker

`cargo xtask bench antenna-compare` runs `route.antenna_check` in process at one thread and at N threads (the ratio and violation files and the output must be identical) and the reference `check_antennas -verbose` with a report file, both on the same routed DEF and the same LEF files. Entries are matched by net, layer, gate (`instance/pin`) and ratio kind, with ours restricted to the lowest oxide model, the one the reference reads. A violation is a ratio over a limit that is not 0 on both sides.

The report prints a ratio with two decimals, so ratios agree when they differ by at most half of the last digit plus 1e-6 of the value. The agreement to 1e-6 relative cannot be shown against the report; the bench decides the entries, the violation sets and the printed digits. Two limits of the comparison, not of the checker: names are compared without the DEF escape (the reference writes `a\[1\]`), and only the default oxide model is compared.

Inputs and results (OpenROAD commit `6556255d82c707820dd400e9b8cf331b378b735e`, platform LEF files of `nix/orfs.nix`, 8 threads):

| Case | Nets | Entries matched | Ours-only | Theirs-only | Violations (both, ours-only, theirs-only) | Largest difference |
| --- | --- | --- | --- | --- | --- | --- |
| `bench/reference/routed-def/routed.def` (checked-in report, unit test) | 36 | all | 0 | 0 | 0, 0, 0 | within the printed digit |
| sky130 `ibex.minimal` routed by the reference router | 15596 | 777044 | 0 | 0 | 0, 0, 0 | 0.005 absolute; 4.9e-5 relative over ratios of 100 or more |
| the same with the diffusion ratios of the technology LEF divided by 40 (a control that has violations; both tools read the same file) | 15596 | 777044 | 0 | 0 | 78359, 0, 0 | 0.005 absolute; 4.9e-5 relative over ratios of 100 or more |
| IHP sg13g2, generated netlist of 48 flops (97 cells, 101 nets checked), routed by the reference router (`bench drc-ihp-fixture`) | 101 | 3632 | 0 | 0 | 0, 0, 0 | 0.005 absolute; 4.1e-5 relative over ratios of 100 or more |
| the same with every ratio of the technology LEF divided by 40 | 101 | 3632 | 0 | 0 | 176, 0, 0 | same |
| IHP sg13g2, generated netlist of 1500 flops (3001 cells, 3005 nets checked, `Metal1` to `Metal4`) | 3005 | 118610 | 0 | 0 | 0, 0, 0 | 0.005 absolute; 4.6e-5 relative over ratios of 100 or more |
| the same with every ratio divided by 40 | 3005 | 118610 | 0 | 0 | 6754, 0, 0 | same |
| the same with every ratio divided by 1000 | 3005 | 118610 | 0 | 0 | 31310, 0, 0 | same |

In the third case the violations are partial side area on `li1` and `met1` to `met5` and partial area on the cut layers (`mcon`, `via` to `via4`); sky130 has no plain or cumulative limit, so no cumulative ratio is over a limit. The IHP technology LEF is the other way round: the metal layers have only cumulative limits (`ANTENNACUMAREARATIO` plain, and `ANTENNACUMDIFFAREARATIO` as `PWL` with a flat start and a steep step at a diffusion area of 0.16), and the cut layers have a plain partial limit (`ANTENNAAREARATIO` with a `PWL` diffusion limit) and a cumulative one. The controls with lowered limits put violations on the cumulative area of `Metal1` to `Metal4` and the partial area of `Via1` to `Via3`, in the same sets on both sides, so the cumulative and the plain cut limits are decided alike; no side area limit exists in the IHP file, so no partial or cumulative side ratio is over a limit. The IHP designs are generated netlists placed and routed by the reference flow with the platform floorplan scripts (`nix/ihp-io.nix`), not a design of the size of `ibex.minimal`: the reference flow of `bench corpus pnr --flow orfs` has no IHP kit. The checked-in report has no violation, so the unit test pins the entries and the ratios, and a control that lowers every limit of ours must be found.

Run time on `ibex.minimal` (box loaded, load average 70 to 100, so the numbers give an order of magnitude only): ours 1.5 to 1.7 s at one thread and 0.5 to 0.9 s at eight (CPU 1.0 to 1.7 s, parallel efficiency 0.24 to 0.28, 81 to 86 % of the samples with at most one thread running; the work is 1.5 s of CPU, small for eight threads, and the box was loaded), peak resident set of the process 446 MiB after the one-thread run and 590 to 700 MiB after the eight-thread run (includes the library and the DEF); the reference 2.7 to 4.6 s reading the design included, 296 MiB.

## Evidence and what would change it

The hand-made nets of `tests/it/antenna.rs` assert exact ratios, limits, layers and codes for each rule kind. The agreement with the reference checker on routed sky130 designs is the table above. A measured disagreement on a published rule would change the choices above; the differences listed are the ones known today. The LEF files of the cases carry no repeated pin statement and no block pin, so the differences about those are not exercised by them.
