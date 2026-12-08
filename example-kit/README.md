# SiliconCraft example kit

The files that the examples of the SiliconCraft user guide run on: the sky130 HD standard cell
library, two designs and the Tcl flow scripts of the guide. Run every command from this folder,
with `siliconcraft` on your `PATH`.

## First try

```sh
siliconcraft run counter.tcl --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]'
```

It takes an 8-bit counter from RTL to a routed layout in a few seconds and writes
`out/counter.v`, `out/counter.def` and a run directory below `.sc/runs/`. The `--set` names the
clock buffers that clock tree synthesis may use: the library marks no cell for clock use, and a
flow script cannot set a knob.

## A processor core

`flow.tcl` takes the minimal configuration of the Ibex RISC-V core (about 11 000 cells) from RTL
to a routed layout, with the timing and power reports:

```sh
siliconcraft run flow.tcl --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]' \
  --set place.global.target_density=0.6 --set place.routability.enabled=true
```

The two placement knobs spread the cells over the core and widen the cells of congested tiles, so
the global route has room. The same steps run one script at a time, each from the checkpoint of
the one before:

```sh
siliconcraft run synth.tcl --run-dir out/synth
siliconcraft run floorplan.tcl --run-dir out/floorplan
siliconcraft run place.tcl --run-dir out/place --set place.global.target_density=0.6 --set place.routability.enabled=true
siliconcraft run cts.tcl --run-dir out/cts --set 'cts.cells=["sky130_fd_sc_hd__clkbuf_4","sky130_fd_sc_hd__clkbuf_8"]'
siliconcraft run route.tcl --run-dir out/route
```

## Contents

| Path | What it is |
| --- | --- |
| `counter.tcl` | RTL to routed layout of the counter, in one script |
| `flow.tcl` | RTL to routed layout and reports of the core, in one script |
| `synth.tcl`, `floorplan.tcl`, `place.tcl`, `cts.tcl`, `route.tcl` | The same steps, one script each |
| `library.tcl` | `load_library <corner>`: builds and loads the library of one corner |
| `steps.tcl` | The steps from a netlist to a routed layout, one procedure each |
| `design.tcl` | The design that `flow.tcl` and the step scripts run |
| `designs/counter/` | The counter: RTL, constraints (SDC) and power intent (UPF), written for the kit |
| `designs/ibex/` | The core: the RTL of the PULP benchmark suite, `files.tcl` (its file list), `design.tcl` and the constraints `ibex.sdc` |
| `sky130hd/` | The sky130 HD library: Liberty files of the corners tt, ss and ff, the technology LEF and the cell LEF files |
| `out/` | Where the scripts write their files |
| `LICENSES/` | The licence text of the kit's own files |
| `SOURCES.toml` | Every file taken from another project, with its source, commit, licence, URL and SHA-256 |

The corners are tt (typical, 25 C, 1.80 V), ss (slow, 100 C, 1.60 V) and ff (fast, -40 C,
1.95 V).

## Sources and licences

| Files | Source | Commit | Licence |
| --- | --- | --- | --- |
| `sky130hd/` | [fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd](https://github.com/fossi-foundation/skywater-pdk-libs-sky130_fd_sc_hd) | `9cb2d7cb8ed4619094263614039a61b6b2d22a88` | Apache-2.0 |
| `designs/ibex/main/`, `designs/ibex/variants/`, `designs/LICENSE*` | [pulp-platform/eda-benchmarks](https://github.com/pulp-platform/eda-benchmarks), release v0.1.0 (variant `ibex.minimal`), from [lowRISC/ibex](https://github.com/lowRISC/ibex) | `03d3d0ee9331ac1c54a535b5f8b86738bcb9eca2` | Apache-2.0 |
| everything else | the SiliconCraft repository | | Apache-2.0 |

The files are unmodified. `SOURCES.toml` lists each one with its SHA-256. The licence notice of the
PULP suite is `designs/LICENSE` and the licence of Ibex is `designs/ibex/main/LICENSE`. The text
of Apache-2.0 for the kit's own files is in `LICENSES/Apache-2.0.txt`.
