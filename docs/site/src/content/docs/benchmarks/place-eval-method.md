---
title: Placement scoring, method
description: One scorer for placed designs, built on siliconcraft.
sidebar:
  order: 27
---

`cargo xtask bench place-eval` scores placed DEF files with `siliconcraft` itself, with no other tool involved. The comparison with the reference flow is two rows of the same metrics of `bench corpus pnr`, ours and the ORFS row ([ORFS reference flow, method](/benchmarks/orfs-method/)), both measured by the one judge on the written DEF; it is on the design page [Comparison with the reference flow](/design/placement/reference-comparison/).

## Command

`cargo xtask bench place-eval --def [NAME=]FILE ... --sdc FILE --kit sky130|asap7 [--out FILE] [--threads N] [--timeout S] [--mem-cap-gib G] [--macros DIR] [--route LEVEL [--region X0,Y0,X1,Y1]... [--iterations N] [--place-log NAME=FILE]...]`

Each `--def` is one placement; its name is `NAME`, or the file stem. `--macros DIR` adds the generated views of memory macros (every `<name>.sclib` of the folder with its `<name>.lef` and `<name>.lib`, the `views/` folder of a `bench corpus pnr` variant) to the kit, so a placement with macros is scored with the views it was placed with. All placements share the SDC and the kit. `--threads` is `run.threads` of `siliconcraft` (default: the physical cores of the host). Each scoring run has a wall time limit (default 1800 s) and a memory cap (default 8 GiB), and a cap above the memory available on the host is refused, as in the ORFS runner. The scoring needs `nix develop`. Not part of CI.

## What `siliconcraft` measures

The release `siliconcraft` runs one flow per placement under the hidden `bench corpus measure`, which gives the wall time, the CPU time and the peak memory (`ru_maxrss` and the sampled sum of the resident sets) of the scoring:

| Step | Command | Gives |
| --- | --- | --- |
| `load` | `lib.load` | the compiled library of the kit |
| `def` | `io.read_placed_def` | netlist, die, rows, tracks, I/O pins, blockages, special wiring and placement, all from the file (build mode); every instance must be placed |
| `constraints` | `io.read_sdc` | the SDC |
| `hpwl` | `place.check` (`require = report`) | `place.hpwl.dbu`: the half-perimeter wirelength of every net, a pin at the centre of the bounding box of its shapes in the instance, an I/O pin at the centre of its box |
| `rudy` | `place.rudy` (`tile_um` of the kit) | the RUDY wire demand: `place.rudy.peak` and `place.rudy.top_1` (um of wire per square um) |
| `congestion` | `place.congestion` (`tile_um`, `min_layer`, `max_layer` of the kit, `map_out = out/congestion.tsv`) | demand, free track length and overflow in um, overflowed tiles, peak and top 1 % utilisation, and the tile map |
| `estimate` | `route.estimate` (the same grid and layers, `map_out = out/estimate.tsv`, `nets_out = out/estimate-nets.tsv`) | the routing estimate: wire length (and between GCell centres, and with one GCell side per straight run), runs, vias, nets ripped up, overflow, peak and top 1 % utilisation, its map and its per-net lengths; the step times of `rudy`, `congestion` and `estimate` come from `stream.jsonl` |
| `write` | `io.write_def` (`special_via_form = path`) | the design as `sc` holds it; its `COMPONENTS` give the cells |
| `report` | `timing.report` | setup WNS, TNS and violating endpoints, the `(total) all` row of `summary.txt` |
| `drc` | `timing.drc` (`nets = all`) | the pins above their transition limit, the drivers above their capacitance and fanout limits |

The two timing steps carry their own knobs, so the checkpoints of the other steps do not depend on them: `timing.wire = steiner` (the placement wire estimate of the timer: a Steiner tree per net on the placed pins), `timing.delay_calc = correlate` (delays from the Liberty tables) and the unit RC of the kit as `wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`, `wire.clock_r_kohm_per_um` and `wire.clock_c_ff_per_um`. The RC is the kit data of `bench/reference/synth.toml` (`wire_signal`, `wire_clock`), copied from the `setRC.tcl` of the pinned ORFS platform: on sky130 the signal wires are met1 and the clock wires met3 [@orfs-sky130hd-setrc], on ASAP7 the file gives both directly [@orfs-asap7-setrc]. Clocks are ideal: the SDC has no `set_propagated_clock`, and there is no clock tree.

The routing grid of the kit sets the two routing steps. sky130: tiles of 6.9 um, the GCell that OpenROAD `global_route` takes on the sky130hd platform (72 by 72 GCells on the 496.81 um die of the ORFS placements, read back with `getGCellGrid`), over the routing layers `met1` to `met5` of the platform `config.mk` [@orfs-sky130hd-config]. ASAP7 has no routing grid yet: its rows have no routing numbers and the command prints that. The capacity model is on the design page [grid and capacity](/design/routing/grid-and-capacity/).

Cells are every component; buffers are the cells whose Liberty cell has one input, one output whose `function` is that input, no `ff` or `latch` group, no clock gating and no `three_state`; `physical_only` counts the components with no Liberty cell (well taps); the area is the sum of the Liberty `area` of the others.

## Result file

One JSON file per call: `target/bench/place-eval/<UTC time>-place-eval-<kit>.json`, or `--out`. It has the kit, the SDC and its SHA-256, the commit, the threads, the wire RC, the load average at the start and the end and one row per placement: name, DEF and its SHA-256, `hpwl_dbu`, `cells` (`cells`, `buffers`, `physical_only`, `area_um2`), `setup` (`wns_ns`, `tns_ns`, `violating_endpoints`), `drc` (`transition`, `capacitance`, `fanout`), the wall time, CPU time and peak memory of the scoring, and `routing` (`tile_um`, `rudy_peak`, `rudy_top_1`, `demand_um`, `capacity_um`, `overflow_um`, `overflow_tiles`, `peak_overflow_um`, `peak_utilisation`, `utilisation_top_1`) on a kit with a routing grid. With a routing grid the row also has `estimate` (the numbers of `route.estimate`, its runs and length with one GCell side per run, its length between GCell centres per layer, and the three step times) and the file names the routing grid (`route_grid`). The tile map of `siliconcraft` stays in the working folder. The working folders with the flow, the scripts and the logs are under `out/place-eval/<UTC time>/<name>/`; the checkpoints and the written DEF are deleted.

## Routability levels

`--route LEVEL` adds the routability score of each placement to its row, under the key `route`. Each level contains the one before. The score is in the units of the router: a GCell of the routing grid of the kit, the free track length and the wire demand of each layer, and the violations of the detailed router. The reasons are on the design page [Placement quality](/design/placement/placement-quality/#routability-score).

| Level | Runs | Gives |
| --- | --- | --- |
| 1 | `place.rudy` (`map_out`), `place.congestion`, `route.estimate` and `route.global` with their maps | per provider (`place.rudy`, `route.estimate`, `route.global`): the use of each layer (demand over free track length: mean over the die, 95th percentile and peak over the GCells with free tracks) and ACE 0.5, 1, 2 and 5 percent (`sc_grid::rank`, [@glare12]) of the use of the GCells; per group of GCells, the GCells per use band (below 0.6, 0.6 to 0.7, 0.7 to 0.8, 0.8 to 0.85, above 0.85) of the window around them, on windows of 17 x 17 GCells (`w117`, 117 um at 6.9 um) and 3 x 3 GCells (`w3`); on whole windows (at least the radius and three GCells from the die edge) the 50th, 90th and 99th percentile of the cell density, the signal pins per um squared, the RUDY wire per um squared, the wire per pin (um of RUDY wire per signal pin) and the use of `route.global`; the signal pins per site; the share of windows above the clean envelope per metric |
| 2 | one iteration 0 of `route.detailed` (`route.detailed.iterations = 0`, `violations_out`, `anatomy_out`) | the violations per GCell by lower-left corner of the marker, per group and band of the window use of each provider (`place.rudy`, `route.estimate`, `route.global`), with for each provider Spearman's rank correlation of the window use with the violations per GCell and the band error (the sum over the GCells of the distance between its violations and the mean of its band, over all violations; 0 is perfect, and it can pass 1); by rule and layer the share that touches a signal pin shape (gap 0), is within 0.2 um of one, has a supply net among its owners and lies in the region; per cell master the violations observed over the number expected from the density of violations of the 3 x 3 GCells around each of its instances times its area (masters with 1000 instances or 1 % of the located violations); the predicted residual |
| 3 | `route.detailed` with `--iterations N` (default 5) | per group and band the violations at iteration 0 and after N, and the kept share; the kept-share rows of the run, which are the rows of `bench/reference/route-kept-share.toml` when a reviewed change takes them |

The predicted residual of a group is the sum over the bands of the iteration 0 violations of the band times its kept share in `bench/reference/route-kept-share.toml` (one row per band, with the design, commit, iterations and source of the run it comes from); a band with violations and no row is an error that names the band. The clean envelope is `bench/reference/route-envelope.toml`: the largest value of each window metric over the windows of `ibex.minimal` and `cv32e40p.default`, which route to zero violations. Both data files carry the kit and the GCell side they were measured on, and the kept-share rows also the iterations and the commit of the tool that made them; a file for another kit, GCell side or number of iterations is an error that names both values, and the commit of the rows is printed with the predicted residual.

`--region X0,Y0,X1,Y1` (DBU, repeatable, the union) splits the GCells into the group `region` and the group `rest`, by the centre of the GCell, in the coordinates of the die (the grid starts at the lower-left corner of the first tile of the map, not at 0, 0); without it there is one group `all`. No region is built in. `--place-log NAME=FILE` names the log of the `place.global` that made the placement `NAME`; the row says whether the routability passes ran (`passes_ran`, the note `PLC0412` in the log), so a change that only re-seeds a placement is told apart from an effect.

The levels run their own `siliconcraft` flows after the scoring flow (level 1 and 2 in one, level 3 in a second one that runs `route.global` and `route.detailed`), each under `measure`: the wall time, CPU time, peak memory and load average of each are in `route.cost`. The score has no time in it: the same inputs give the same JSON apart from `cost`, and the `siliconcraft` runs give the same files at any thread count. The kept-share and anatomy numbers read the files that `siliconcraft` writes: the `map_out` files of `place.rudy` (per tile the RUDY demand, the area of the cells with their centre in the tile, filler cells excluded, and the pins of the nets), `place.congestion`, `route.estimate` and `route.global`, and the `violations_out` and `anatomy_out` files of `route.detailed` (`anatomy_out` has per violation the gap in DBU to the nearest signal pin shape of a cell on the layer of the violation or, for a routing layer, the routing layer below it through one cut (a `met1` wire reaches an `li1` pin through `mcon`); for a via rule, on the routing layers it joins; a pin shape of any other layer never counts; none within half a micron: empty, whether a supply net or the unconnected power or ground pins are among its owners (`1` or `0`), and the master under the centre of its rectangle; `instances_out` has the master and box of every placed instance). The masters table reads the instance file, so it uses the library `siliconcraft` loaded. Every percentile of the report is the smallest value that the share of the values does not exceed (index `ceil(q n) - 1` of the sorted values).

## Gate

The command is a measurement and has no gate.
