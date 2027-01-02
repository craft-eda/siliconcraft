---
title: Wire data from one file
---

## Decision

The resistance and capacitance of wires and vias come from one file, the interconnect model file of the kit ([the format](/design/formats-and-io/interconnect-model/)). `lib.build` takes it with the parameter `rc_model`, checks it against the technology LEF and stores it in the library. Every command reads the library. No command opens the file again, and no flow configuration repeats its numbers.

`rc_model` has six fields:

| Field | Meaning |
| --- | --- |
| `file` | The model file. |
| `corner` | The corner the library is for. The file must have it (`RCM0301`). |
| `temp_c` | The temperature of the resistance in degrees Celsius. |
| `track_fill` | The share of the tracks taken as occupied where no placement or route says more: above 0, at most 1. |
| `layer_map` | `LEF=name` for a routing layer with another name in the file, `LEF=` for a layer that is not in it. Optional. |
| `nominal_resistance` | The wire layers and vias of the file that are taken at their nominal resistance although `temp_c` is another temperature. Optional, see below. |

The first four have no default, and a value out of range is `LB0179`. A library is one corner at one temperature, so a flow with several corners has several libraries, as it has for the delays, all from the one file. Their layers differ in the resistance and the capacitance alone, which the database takes for two libraries with a model and for no others (`DB0211`). The estimate before the detailed route takes the wires of the first corner for every corner. `route.extract` takes the model in the library of the corner that reads the RC corner; two corners with one RC corner and different models are `APP1494`.

`temp_c` is for the resistance only: the capacitance does not change with the temperature, and no voltage enters the model file or its lookup. The Liberty files of the build have a temperature of their own (`nom_temperature`, or that of their default operating conditions). When it is not `temp_c`, the build warns with both values (`LB0184`) and goes on, because some signoff corners pair different ones on purpose. A Liberty file without a temperature is not compared.

## Who reads wire data

| Reader | Without a model | With a model |
| --- | --- | --- |
| `route.extract`, and the extraction inside `route.repair_setup` | The pattern tables of the library (`rcx_rules`) or the file `rules`; resistance of a layer or via that the tables lack from the library layers | The model, with the temperature of the library |
| Resistance per um of a layer (`Layer::r_kohm_per_um`): the wire estimate of the timer, the layer cost of the global router (`route.estimate.layer_r_weight`) | `RESISTANCE` of the technology LEF, or `layer_rc` | The model at the default width, its mean over the neighbours of `track_fill` |
| Capacitance per um of a layer (`Layer::c_ff_per_um`): the mean of the layers in the wire estimate | `CAPACITANCE` and `EDGECAPACITANCE` of the technology LEF, or `layer_rc` | The model at the default width, its mean over the neighbours and crossing wires of `track_fill` |
| Resistance of a cut (`Layer::via_r_kohm`) and of a via definition (`ViaDef::r_kohm`): via stacks of the wire estimate | `RESISTANCE` of the technology LEF, or `via_rc` | The model for the cut and the pads of the via definition; the layer takes the first default via |
| Signal wires before a route, `timing.wire = steiner` (the timer, `optimize`, buffering, `io.write_spef`) | `wire.signal_r_kohm_per_um`, `wire.signal_c_ff_per_um`, else resistance per segment of two layers and capacitance from a table by net length for known libraries, else the mean of the layers | Resistance and capacitance of the same two layers, the lowest of each direction in use, with the via stacks between them |
| Clock wires (`cts.build`, `cts.refine`, the timer) | `wire.clock_r_kohm_per_um`, `wire.clock_c_ff_per_um`, else the mean of `wire.clock_layer_range`, else the clock row of the kit with the resistance of the layers, else the signal estimate | The mean of `wire.clock_layer_range`, else the signal estimate |
| `timing.wire = table`: rates by layer and tile from the global route | The expected value of the pattern tables | The expected value of the model |
| Cells before a placement | No wire, or the wire-load models of the Liberty file when the constraints select one | The same. A wire load is data of the cell library, not of the wires |

A library with a model has no fitted number in any of these. The table by net length, the rise with the wire density (`wire.signal_c_slope_ff`) and the sink stub (`wire.signal_c_sink_ff`) were fitted on routed designs and are not read.

## The expected value

Before the detailed route the neighbours of a wire are not known, only how full the tracks are. The rate of a wire is then the mean of the answers of the model over what can be beside and across it. The rules are those of the estimate from the pattern tables ([extraction](/design/timing/extraction/)):

- Each other track of the layer is occupied with the same probability, independently. The nearest wire on a side is then `k` tracks away with the geometric law, up to ten tracks, and past that there is none. The law is written twice, in `craft_rckit::expected` and in `craft_rcx_rules::Expect`: a model and the pattern tables share no crate, the model asks both sides at once and the tables one, and each has a test against values worked out by hand.
- The wires that cross on the next layer below and above have the default width and the spacing that gives the covered share: pitch over fill, less the width. A layer with no fill has no wires. Signal wires count only on a layer that runs across the wire, supply wires on every layer.
- Both sides of the wire are asked at once, as in the extraction, so the coupling to one side knows the gap on the other.

Left out: neighbours of another width, the metal of the cells, and wires of the net itself beside each other. The masks of wires are not known before the route and are given as none. A layer whose data needs a mask has no answer then, and the build says so. A factor between two masks counts as 1.

The rate at a fill is read between nine equal steps of the fill below and above. The table of a layer is made once for each command, so a tile costs a few multiplications.

## Vias in the estimate

A wire that ends at a via has more capacitance than its length gives, and a stack that passes a layer has a landing there. For a short net that is most of its capacitance. The estimate takes it from the same model (`craft_rckit::vias`), at the track fill of the build:

- the **end of a wire** on a via is the capacitance of an end of the layer and half of the pad of the default via along the layer;
- a **landing** is the whole pad and two ends;
- at each **cut** the metals below and above are one conductor, and each loses what the other one takes from it: the overlap as plates, and a quarter of the rest of a full crossing for each of the two that is a wire. The extraction knows the shapes and needs no such rule ([own metal](/design/timing/extraction/)).

The Steiner estimate has a stack at each pin, at each bend and at each branch. A wire that goes on past a pin or a branch has no end there. The estimate from the global route has the ends of each run and the stacks between the runs and to the pins. Both are 0 for a library without a model, and the rates by length that a repair plans with have none of it, as they have no resistance of vias. A layer without a number for its ends, and the layer of the pins when the map leaves it out, counts 0 with the warning `TIM0462`, in both estimates.

## No mixing

- `rc_model` together with `layer_rc`, `via_rc` or `rcx_rules` is `LB0178`. Values of the technology LEF are replaced, never added to, and the build says for how many layers (`LB0182`).
- A routing layer that the file does not have and the map does not leave out is `LB0180`. A layer without an answer for its own default wire, or a cut layer without an answer for any of its vias, is `LB0181`. A single via definition without an answer has no resistance, with the warning `LB0183`, and a cut layer without a via definition has none, with the warning `LB0185`. A layer that the map leaves out has no values at all, so a reader that needs it stops with its own diagnostic.
- On a library with a model, `rules`, `terms`, `model`, `model_corner`, `temp_c` and `layer_map` of `route.extract` and `rules` of `route.repair_setup` are refused (`APP1493`), and so are the knobs that give wire values (`TIM0461`).

## A resistance without temperature coefficients

A source can give the resistance of a layer at its nominal temperature and nothing about its change. A library for another temperature then has no value for the layer, and the build stops (`LB0181`). That is the default, because the error of going on is large: the resistance of copper rises by roughly 0.3 to 0.4 % per degree, so at 125 degrees Celsius the value from 25 degrees can be a third too low, and the delay of long wires with it.

`nominal_resistance` is for the case where a library is needed all the same. It names the layers and vias, by their names in the file, and their nominal value is used at `temp_c` without a change. There is no entry for all of them, and a name that is not in the file, or that has coefficients, is refused (`RCM0302`): the list says exactly what is assumed. The choice is stored in the library, and the warning `RCM0303` with the names and the two temperatures comes with the build and with every `route.extract` that uses the library.

## Router statistics

These numbers describe the router and not the technology. They are not in the file, and a model does not change them:

- The detour factors by sink count (`wire.signal_detour_by_sinks`, and for known libraries the factors stored with `sc-timing`): routed length over Steiner length.
- The share of wire length by layer of a global route, and the law of its run lengths.
- `track_fill`: an assumption of the build, stated in the library.
- The reserve of tracks of the global router (`route.estimate.reserve_*`).

## Storage

The library holds the bytes of the file with the corner, the temperature, the fill and the layer names, after the other content, and parses them once at the build and at the load. The identity and the input hash of a library cover them. A library without a model has no byte for it.

## Evidence

- The mean of a wire is checked against values worked out by hand for a made-up model: no neighbour, one on every track, half of the tracks, and crossing wires on half of the tracks. The table between the steps of the fill is within half a percent of a direct question there.
- A build from a made-up file gives each layer, cut and via the value worked out by hand, at another temperature than the nominal one, and each of the refusals above is a test.
- On a routed design, the extraction with the library is byte for byte that of `route.extract` with the same file, corner and temperature, and the rate of every layer in every tile with wires is within one percent of a direct question at the fill of the tile.

## What would change this

- A kit whose corners must be one library: the corner would become a choice of the command.
- A measured error of the estimate that the metal of the cells explains.
