---
title: Pinned designs
---

## Decision

Two sky130 hd gate-level designs are public RTL that `bench synth-area` (our flow, against a stored reference row) and `bench sec` (the sign-off equivalence) read. The RTL comes from nix inputs that are only fetched in `nix develop .#ref`, and each design is listed in `bench/designs.toml` (name, top, source pin, parameters, SDC path, clocks) with an SDC in `bench/designs/<name>/`. Each design also names its `frontend` entry, the design of a corpus manifest that runs it through our own frontend (`ibex-small-icg` of `bench/frontend/ibex.toml`, `cdc-fifo-gray` of `bench/frontend/common-cells.toml`); a test requires its sources (with the clock gate replacement applied), top, parameters, defines and include directories to equal the ones of the entry in `bench/reference/synth.toml` that `bench sec` reads. The timing gate (`bench timing-correlate`) runs on corpus variants, not on these designs.

| Design | RTL | Top | Parameters |
| --- | --- | --- | --- |
| `ibex-small` | lowRISC/ibex, commit `a896ef22777a40ad3f5a2a3b97fecd5116480c4c` (`nix/ibex-src.nix`, Apache-2.0), the `ibex-small` entry of `bench/frontend/ibex.toml` | `ibex_top` | The `small` configuration of that manifest: RV32I, `RV32MFast`, `RegFileFF`, no B, no ICache, no PMP, no branch predictor, no secure mode; `MHPMCounterNum = 0`. Its files, defines (`SYNTHESIS`) and include directories are read from the manifest. |
| `cdc-fifo-gray` | pulp-platform/common_cells, tag `v1.40.0`, commit `1281545696eb3fcba50ec5b4275993476a3c710e` (`nix/common-cells-src.nix`, Solderpad Hardware License 0.51) | `cdc_fifo_gray` | `WIDTH = 8` (data bits), `LOG_DEPTH = 3` (8 entries). Each pointer synchroniser has 2 flops: `cdc_fifo_gray` does not pass `SYNC_STAGES` to the modules that hold them, which use their default. Files: `cdc_fifo_gray`, `sync`, `binary_to_gray`, `gray_to_binary`, `spill_register`, `spill_register_flushable`. Define `COMMON_CELLS_ASSERTS_OFF`. |

The tag `v1.40.0` names the design `cdc_fifo_gray`. The design has two clocks and two resets, `src_*` and `dst_*`, and gray coded pointers that cross between the clocks through two flop synchronisers.

The inputs of the two designs are in `bench/reference/synth.toml`. `bench sec` checks a netlist of ours or of a reference flow against them; `cargo xtask cache --gcroots --ref` keeps the RTL inputs in the nix store with the tools.

### Constraints

`ibex-small.sdc`: one clock `clk` of 17.5 ns on `clk_i`. Input delay on every input except the clock and the two resets, and output delay on every output, 20 % of the period (3.5 ns). The two asynchronous resets have no input delay: the unbuffered reset net would be the worst recovery path of the report. Driving cell `sky130_fd_sc_hd__buf_2` and an output load of 10 fF, as in the constraint file of the synthesis script. The period was chosen from OpenSTA runs on the netlist: a first run at 10 ns had a worst setup slack of several ns below zero, and the period was raised until the slack was small and negative with a non-zero TNS.

`cdc-fifo-gray.sdc`: `src_clk` of 2.4 ns on `src_clk_i` and `dst_clk` of 3 ns on `dst_clk_i`, in separate asynchronous groups (`set_clock_groups -asynchronous`). Input and output delays are 20 % of the period of the clock of their domain (0.48 ns and 0.6 ns). The same driving cell and load. The resets have no input delay for the same reason. The periods were chosen the same way: a first run at 8 ns and 12 ns had 4.5 ns of slack, and they were cut until the slack was small and negative.

### Our synthesis flow

`cargo xtask bench synth-area --design ibex-small --design cdc-fifo-gray` (`nix develop .#synth`) runs our own flow on the `frontend` entry of each design: `lib.load`, `read`, `elaborate`, `lower` stage, `dce` stage, `logic_opt` stage, `clock_gating` stage, `io.read_sdc`, `map` stage, `ties` stage, `uniquify` stage, `timing.drc`, the stage `buffer`, `timing.drc`, `synth.check`, `io.write_verilog`, `design.flatten`, `timing.report` (`timing.wire = none`, both delay modes), `floorplan.init`, `place.global`, `place.legalize`, `place.detailed` and `place.check` (`require = legal`), from `bench/flows/synth-area.toml`. The flow is flat: `lower` stage copies every instance into the top, so `dce` stage, `logic_opt` stage, the stage `buffer`, `synth.check` and the placement see one module, as in the corpus flow. `synth.dont_use` is the `dont_use` list of the library entry of `bench/reference/synth.toml`, and `opt.buffers`, `synth.wire.site`, `synth.wire.io_layers_horizontal` and `synth.wire.io_layers_vertical` are its `buffers`, `site`, `io_layers_horizontal` and `io_layers_vertical`. The flow runs twice and the netlists must be byte-identical (they are). The netlist is then checked against the RTL by the sign-off (rIC3, [Equivalence](/design/frontend-and-synthesis/equivalence/)), and the command exits non-zero unless the placement is legal and every output is proved. Area has no gate and the flow has no delay target.

| Design | Cells | Flip-flops | Clock gates | Area (um^2) | Reference area (um^2) | Flow time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | 17357 | 2093 | 1 | 134871.852800 | 123990.166400 | 78 |
| `cdc-fifo-gray` | 444 | 106 | 0 | 4399.219200 | 4638.198400 | 0.5 |

Cells, flip-flops, clock gates and area are those of the design with every module instance counted (a module instantiated twice counts twice; the reference netlist is flat); the reference columns are `bench/reference/synth-area.toml`. The flow time is that of `lower` to the timing report. Timing of our netlist, no wires, same columns as the table above (`siliconcraft` only):

| Design | Mode | Setup worst | Setup TNS | Violators | Hold worst | Endpoints | Timed setup / hold |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | `sc` correlate | -13.9821 | -19181.7912 | 1992 | 0.3096 | 2522 | 2353 / 2353 |
| `cdc-fifo-gray` | `sc` correlate | -1.5513 | -30.8705 | 77 | 0.3312 | 116 | 108 / 108 |

The clock reaches the flops through the library clock gate of Ibex (2353 timed setup endpoints, not 102), and the FIFO times both clocks (108 timed endpoints, the 8 first synchroniser flops are reached only by the other clock). The Ibex netlist has 142 flip-flops more than the reference and 129 fewer timed setup endpoints than its 2482; 169 endpoints are reached only from constant nets (the reference netlist has 171).

| Design | Outputs | Proved | Differs | Vacuous | Undecided | `place.check` |
| --- | --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 10 | 10 | 0 | 0 | 0 | not run: `FLP0006` |
| `ibex-small` | 428 | 168 | 0 | 0 | 260 | not run: `FLP0006` |

`cdc-fifo-gray` is proved in 2.3 s. On `ibex-small` the sign-off proves 168 outputs and decides nothing for 260 within the 600 s limit; no output differs. `floorplan.init` stops on both designs with `FLP0006` ("flatten the design first"): `map` stage keeps the module hierarchy and the floorplan takes a flat top module, so the placement steps after it do not run.

### Equivalence

The sign-off is rIC3 on the RTL against the netlist (`cargo xtask bench sec`, [Equivalence](/design/frontend-and-synthesis/equivalence/)): sequential equivalence from reset, gold flops without reset at x, reset ports `rst_ni=0` (Ibex) and `src_rst_ni=0 dst_rst_ni=0` (FIFO). The time limit is 600 s per design.

| Design | Outputs | Proved | Differs | Vacuous | Undecided | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 10 | 10 | 0 | 0 | 0 | proved, 2.3 s |
| `ibex-small` | 428 | 168 | 0 | 0 | 260 | timeout |

`cdc-fifo-gray` passes. `ibex-small` fails: 260 outputs have no result within the limit. No output differs. The failure stays until the owner waives it. The negative control (the first `xor2_1` swapped for an `or2_1`) is found for `cdc-fifo-gray` (6.2 s). For `ibex-small` it is not found within the limit at a load average of 220 (model building took 237 s of the 600 s), and the check does not claim it.

## Evidence

- The sources of the choices are in the comments of `bench/reference/synth.toml`: the pinned inputs, the commits, the parameters and the reasons for the clock gate stand-in and the initialiser patch.
- The tables above are those of `bench synth-area` and `bench sec` at commit `9c5bd9ee44`; the reference area column is the stored row `bench/reference/synth-area.toml`.

## Revisit when

`siliconcraft` times recovery and removal: the reset ports can then get an input delay or a false path. Also when our frontend reads net initialisers and a clock gate built from a latch and a gate, or when nixpkgs moves Yosys past 0.70.
