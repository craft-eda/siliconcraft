---
title: Placement on sky130 designs, method
description: The pinned and generated sky130 designs used to set the defaults of global and timing-driven placement.
sidebar:
  order: 23
---

## Inputs

- **Pinned designs.** `ibex-small` (14 019 cells, one clock of 17.5 ns) and `cdc-fifo-gray` (306 cells, two clocks of 2.4 and 3.0 ns in separate clock groups), see [pinned designs](/design/frontend-and-synthesis/pinned-designs/). The netlists are those of `cargo xtask bench ref-synth` (`out/designs/<name>/netlist.v`, `sky130_fd_sc_hd`, 1000 DBU per micron, `SC_SKY130_HD`) and the SDC files of `bench/designs/` as they are.
- **Generated design.** A random sky130 netlist of N cells (seed 20261027) made by `crates/sc-app/tests/it/timing_driven.rs`: one in ten `dfxtp_1`, the rest `inv_1`, `buf_1`, `nand2_1`, `nor2_1`, `and2_1`, `xor2_1` and `a21oi_1` in 20 levels between the flops, with 200 input ports, 50 output ports and one clock. It stresses the code and says nothing about real designs.
- **Floorplan.** `floorplan.init` with utilisation 0.5, aspect ratio 1, margin 2 um, site `unithd`, layer `met2`.
- **Flow.** `place.global` (`init = center`, no timing weights unless the run says so), `place.legalize` (`scope = all`), `place.detailed` (defaults).

## Commands

Release build, one host.

| Command | What it measures |
| --- | --- |
| `nix develop -c cargo nextest run --cargo-profile release -p sc-app --run-ignored only measure_convergence --no-capture` | Overflow and HPWL per iteration and stage; `SC_GP_CONFIGS` sets `place.global` knobs per run, `SC_GP_EVERY` the print interval. |
| `nix develop -c cargo nextest run --cargo-profile release -p sc-app --run-ignored only measure_timing_driven --no-capture` | Timing-driven placement; `SC_TD_CELLS`, `SC_TD_PERIOD` and `SC_TD_CONFIGS` (`start_iter:start_overflow:interval:weight_max:alpha[:net_share]`) set the generated design and the knobs, `SC_TD_NETLIST` and `SC_TD_SDC` replace it by a netlist and a constraint file, `SC_TD_DELAY_CALC` sets `timing.delay_calc`, `SC_GP_KNOBS` sets `place.global` knobs. |

WNS and TNS are those of the setup check on the final placement, from a `Timer` with `timing.wire = steiner`. HPWL is the one `place.detailed` reports. A change is given as a share of the absolute value of the figure with the weights off.

## Gate

The suite has no gate. It sets defaults (`place.global.hpwl_ref_um`, `place.timing.start_overflow`, `place.timing.weight_max`, `timing.grain`) and records their evidence; the decisions are on [Global placement](/design/placement/global-placement/) and [Timing-driven placement](/design/placement/timing-driven-placement/). The test `sky130_reference_change_is_in_microns` pins the 6000-cell generated case at most 300 iterations.

## Results

[Placement on sky130 designs](/benchmarks/placement-sky130/) has the runs at the default knobs, read from `docs/site/data/placement-sky130.toml`, which names each log. The sweeps are on the design pages [Timing-driven placement](/design/placement/timing-driven-placement/) and [Global placement](/design/placement/global-placement/). No result file is recorded for this suite.
