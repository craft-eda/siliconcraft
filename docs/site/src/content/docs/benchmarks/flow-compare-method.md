---
title: Ours against ORFS, method
description: How bench flow-compare runs our flow and OpenROAD-flow-scripts side by side and measures both the same way.
sidebar:
  order: 27
---

`cargo xtask bench flow-compare --variant ID --kit sky130|asap7 --threads N --record` (in `nix develop .#ref`) writes one record per variant and kit to `bench/results/flow-compare/flow-compare-<kit>/`. The [comparison page](/benchmarks/flow-compare/) draws them.

## Runs

- **Ours.** The corpus flow of `bench corpus pnr` for the variant ([method](/benchmarks/corpus-pnr-method/)), from synthesis through detailed routing.
- **ORFS.** The pinned OpenROAD-flow-scripts ([inputs](/benchmarks/ref-pnr-method/#inputs)) from the file list of the variant with its own synthesis, every stage through the final report. Its run is kept under a key of the pinned tools, its configuration and the constraint text, and read again while the key is the same.
- **Same inputs.** The RTL, the constraint file that our flow wrote (so both run at the clock period of the variant), the kit, the utilisation, aspect ratio, core margin and pin layers.

## Measures

The same external tool judges both sides where one exists:

| Rows | Measure |
|---|---|
| Synthesis cells and area | the written netlist with the Liberty areas of the kit |
| Placement HPWL | the same half-perimeter procedure after detailed placement |
| Clock latency, skew and worst pair skew | OpenSTA in OpenROAD on each post-CTS DEF, propagated clocks, platform RC |
| Clock buffers | `cts.adopt` of each tree |
| Global route wire, vias, overflow | each tool's own report |
| Detailed route wire and vias | `report_wire_length -detailed_route` and the vias of each routed DEF |
| Detailed route violations | `drt::check_drc` on each routed DEF |
| Setup and hold WNS, TNS at CTS | OpenSTA in OpenROAD on each post-CTS DEF, propagated clocks, platform RC, the I/O delays moved by the median latency of the register clock pins |
| I/O latency | that median, in ps |
| Setup and hold WNS, TNS after routing | standalone OpenSTA on each netlist with the placement estimate of each routed DEF, with the same median |
| Extracted timing | the final report of ORFS; we have no extraction |
| Wall, CPU, peak memory | per stage, every process of the stage |

The latency of the ports is the rule of `timing.set_io_latency` written in Tcl for both sides: the SDC is read with `set_input_delay` and `set_output_delay` recorded, every clock, clock group, uncertainty and exception is read as written, the real clocks are propagated, and each recorded delay is issued again on its own clock with the median (the lower middle of an even count) of the late rising arrivals at the register clock pins of that clock folded in: an input delay plus the median, an output delay minus it, with its min, max, rise, fall and `-add_delay` options. A delay with `-network_latency_included` or `-reference_pin` is issued as written. A virtual clock of the SDC that a delay refers to gets the median of the real clock with the same period and the most register pins as its latency. Our own timer is not read for it, so a tree is judged by the same script on both sides. Our flow runs the same timing and hold steps as the corpus flow.

Each row carries a note on how far it is like for like; the page shows it as a short label with the note as its tooltip. A number that a tool has no step for is absent, one that could not be read is failed with the reason; neither is drawn as a zero. A failed step of one flow does not stop the other.

## Trends

Each recorded run is one point per variant and flow in the watchlist of a row. A change of `bench/flow-changes/` that names a stage of a section is listed with the first run that contains it; the timing and cost rows list a change of any stage. Times compare only between runs of one host.
