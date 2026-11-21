---
title: Pinned designs
---

## Decision

The M1a gates run on two sky130 hd gate-level designs. Both are synthesised from public RTL with the [reference synthesis](/design/frontend-and-synthesis/reference-synthesis/) flow (Yosys 0.70, the `sky130_fd_sc_hd` typical library), so no netlist is stored in the repository. The RTL comes from nix inputs that are only fetched in `nix develop .#ref`, and each design is listed in `bench/designs.toml` (name, top, source pin, parameters, SDC path, clocks) with an SDC in `bench/designs/<name>/`. A test reads the SDC and requires the listed clocks, the pin of the nix file, the parameters of the synthesis entry and an `abc` delay target equal to the shortest clock period. Each design also names its `frontend` entry, the design of a corpus manifest that runs it through our own frontend (`ibex-small-icg` of `bench/frontend/ibex.toml`, `cdc-fifo-gray` of `bench/frontend/common-cells.toml`); a test requires its sources (with the clock gate replacement applied), top, parameters, defines and include directories to equal the ones of the reference synthesis.

| Design | RTL | Top | Parameters |
| --- | --- | --- | --- |
| `ibex-small` | lowRISC/ibex, commit `a896ef22777a40ad3f5a2a3b97fecd5116480c4c` (`nix/ibex-src.nix`, Apache-2.0), the `ibex-small` entry of `bench/frontend/ibex.toml` | `ibex_top` | The `small` configuration of that manifest: RV32I, `RV32MFast`, `RegFileFF`, no B, no ICache, no PMP, no branch predictor, no secure mode; `MHPMCounterNum = 0`. Its files, defines (`SYNTHESIS`) and include directories are read from the manifest. |
| `cdc-fifo-gray` | pulp-platform/common_cells, tag `v1.40.0`, commit `1281545696eb3fcba50ec5b4275993476a3c710e` (`nix/common-cells-src.nix`, Solderpad Hardware License 0.51) | `cdc_fifo_gray` | `WIDTH = 8` (data bits), `LOG_DEPTH = 3` (8 entries). Each pointer synchroniser has 2 flops: `cdc_fifo_gray` does not pass `SYNC_STAGES` to the modules that hold them, which use their default. Files: `cdc_fifo_gray`, `sync`, `binary_to_gray`, `gray_to_binary`, `spill_register`, `spill_register_flushable`. Define `COMMON_CELLS_ASSERTS_OFF`. |

The tag `v1.40.0` names the design `cdc_fifo_gray`. The design has two clocks and two resets, `src_*` and `dst_*`, and gray coded pointers that cross between the clocks through two flop synchronisers.

Both designs use the script and the library entries of the reference synthesis. Changes to the shared inputs for these designs, all in `bench/reference/synth.toml` and the two scripts:

- `read_liberty -lib` declares the library cells as blackboxes, so a design can instantiate one.
- `ibex-small` uses `bench/reference/ibex/prim_clock_gating.sv`, which instantiates the library clock gate `sky130_fd_sc_hd__dlclkp_1`, in place of the behavioural latch of the frontend corpus (`BENCH/ibex/prim_clock_gating.sv`). A latch and an `and2` give a clock that `sc` cannot follow: it then times 102 of 2653 endpoints (#238).
- `read_slang` rejects `logic unused_scramble_inputs = <nets>;` in `ibex_top` ("reading net during design initialization"). The variable is unused (lint only), so a copy of `ibex_top.sv` in `out/` turns the initialiser into `logic x; assign x = ...;`. The original stays as fetched. Only the Yosys side needs this: our frontend reads the original `ibex_top.sv`.
- The `abc` delay target is the shortest clock period of the SDC: 17500 ps for Ibex, 2400 ps for the FIFO.

Regenerate with `nix develop .#ref -c cargo xtask bench ref-synth --design ibex-small --design cdc-fifo-gray`. The command writes `out/designs/<name>/netlist.v` (ignored by git), synthesises twice and requires byte-identical netlists, runs the sign-off check (rIC3, 600 s), the sequential check of kepler-formal (`--sec-timeout` limits it, 900 s by default), OpenSTA and `sc`. A design that is not fully proved fails the command after the other columns are printed. `cargo xtask cache --gcroots --ref` keeps the RTL inputs in the nix store with the tools.

## Results

Yosys 0.70, `sky130_fd_sc_hd__tt_025C_1v80`, no wires.

| Design | Cells | Flip-flops | Clock gates | Area (um^2) |
| --- | --- | --- | --- | --- |
| `ibex-small` | 14019 | 1951 | 1 | 123990.166400 |
| `cdc-fifo-gray` | 306 | 106 | 0 | 4638.198400 |

### Constraints

`ibex-small.sdc`: one clock `clk` of 17.5 ns on `clk_i`. Input delay on every input except the clock and the two resets, and output delay on every output, 20 % of the period (3.5 ns). The two asynchronous resets have no input delay: `sc` does not time recovery and removal checks yet (`TIM0304`, #123), so a reset path would be timed by OpenSTA only, and the unbuffered reset net would be the worst path of its report. Driving cell `sky130_fd_sc_hd__buf_2` and an output load of 10 fF, as in the constraint file of the synthesis script. The period was chosen from OpenSTA runs on the netlist: a first run at 10 ns had a worst setup slack of several ns below zero, and the period was raised until the slack was small and negative with a non-zero TNS.

`cdc-fifo-gray.sdc`: `src_clk` of 2.4 ns on `src_clk_i` and `dst_clk` of 3 ns on `dst_clk_i`, in separate asynchronous groups (`set_clock_groups -asynchronous`). Input and output delays are 20 % of the period of the clock of their domain (0.48 ns and 0.6 ns). The same driving cell and load. The resets have no input delay for the same reason. The periods were chosen the same way: a first run at 8 ns and 12 ns had 4.5 ns of slack, and they were cut until the slack was small and negative.

### Timing

Setup worst slack, setup TNS and hold worst slack, in ns. OpenSTA 3.1.0 is the reference for the timing correlation (T18). `sc` runs `lib.load` (a library rebuilt in each run), `io.read_verilog`, `io.read_sdc` and `timing.report` with `timing.wire = none` in the two delay modes. Nothing was tuned. The tools: OpenSTA at commit `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf`, kepler-formal at `48498cc5af5c42602d821ffb05d3f11a54a583e9`, Yosys 0.70, and `sc` at the commit that adds `bench timing-correlate`; the command prints the commit it ran with.

| Design | SDC | Tool | Setup worst | Setup TNS | Violators | Hold worst | Endpoints | Timed setup / hold | Not timed setup / hold |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | full | OpenSTA | -0.1859 | -15.4289 | | 0.3886 | 4160 | 2482 / 2482 | 1678 / 1678 |
| `ibex-small` | full | `sc` correlate | -0.1859 | -15.4290 | 83 | 0.3886 | 2653 | 2482 / 2482 | 171 / 171 |
| `ibex-small` | full | `sc` estimate | 2.0086 | 0.0000 | 0 | 0.3904 | 2653 | 2482 / 2482 | 171 / 171 |
| `cdc-fifo-gray` | full | OpenSTA | -0.1509 | -7.4192 | | 0.3312 | 222 | 108 / 108 | 114 / 114 |
| `cdc-fifo-gray` | full | `sc` correlate | -0.1509 | -7.4193 | 56 | 0.3312 | 116 | 108 / 108 | 8 / 8 |
| `cdc-fifo-gray` | full | `sc` estimate | 0.2679 | 0.0000 | 0 | 0.3337 | 116 | 108 / 108 | 8 / 8 |

The two tools count endpoints differently: each tool counts endpoints by its own definition, so the totals and the not timed counts do not compare. The timed counts do, and they are equal in every pair. `sc` prints its timing diagnostics in the run output. The ones that bear on the comparison: `TIM0509` (pins with recovery, removal or minimum pulse width checks, which the timer does not do; recovery and removal are #123, the others #124), `TIM0275` (Ibex: 171 endpoints are reached only from constant nets), `TIM0303` (in `estimate` mode delay queries, the queries of the input driving cells included, lay outside the fit range of their arc and were clamped; the clock-to-output queries at ideal clock pins are `TIM0309`) and `TIM0209` (the clock and reset inputs have no driving cell, so their slew is 0).

On the FIFO both timers read the full SDC, so no path between the two asynchronous clocks is timed. In `correlate` mode `sc` matches OpenSTA on the worst setup and hold slack to the printed digit and on TNS to 0.1 ps (-7.4193 against -7.4192 ns, the rounding of the sum), with the same 108 timed endpoints. The 8 endpoints `sc` does not time are the first flops of the synchronisers, which only the other clock reaches (`TIM0510`); the recovery and removal pins of the resets are listed as not checked (`TIM0509`). `estimate` has no violation on the FIFO and is 0.42 ns more optimistic than OpenSTA on the worst setup slack. On Ibex `correlate` also matches OpenSTA on the worst setup and hold slack to the printed digit and on TNS to 0.1 ps; per endpoint the two agree within 0.0042 ps on both designs (see [Timing correlation references](/design/timing/timing-correlation/)). `estimate` has no violation on Ibex and is 2.2 ns more optimistic than OpenSTA on the worst setup slack, from the gain clamp of the fitted model on unbuffered high-fanout nets: estimate mode clamps the gain to the fit range, so a driver outside it (an unsized, overloaded gate) is optimistic; optimisation is what brings such drivers back in range.

### Our synthesis flow

`cargo xtask bench synth-area --design ibex-small --design cdc-fifo-gray` (`nix develop .#synth`) runs our own flow on the `frontend` entry of each design: `lib.load`, `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.remove_unread`, `synth.inline`, `synth.remove_unread` (`flat_only`), `synth.logic_opt`, `synth.clock_gate`, `io.read_sdc`, `synth.map`, `synth.insert_ties`, `design.uniquify`, `timing.drc`, `opt.buffer`, `timing.drc`, `synth.check`, `io.write_verilog`, `design.flatten`, `timing.report` (`timing.wire = none`, both delay modes), `floorplan.init`, `place.global`, `place.legalize`, `place.detailed` and `place.check` (`require = legal`), from `bench/flows/synth-area.toml`. The flow is flat: `synth.inline` and the flat `synth.remove_unread` (`sweep_flat`) follow the first sweep, so `opt.buffer`, `synth.check` and the placement see one module, as in the corpus flow. `synth.dont_use` is the `dont_use` list of the library entry of `bench/reference/synth.toml`, and `opt.buffers`, `synth.wire.site`, `synth.wire.io_layers_horizontal` and `synth.wire.io_layers_vertical` are its `buffers`, `site`, `io_layers_horizontal` and `io_layers_vertical`. The flow runs twice and the netlists must be byte-identical (they are). The netlist is then checked against the RTL by the sign-off (rIC3, [Equivalence](/design/frontend-and-synthesis/equivalence/)), and the command exits non-zero unless the placement is legal and every output is proved. Area has no gate and the flow has no delay target.

| Design | Cells | Flip-flops | Clock gates | Area (um^2) | Reference area (um^2) | Flow time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | 17357 | 2093 | 1 | 134871.852800 | 123990.166400 | 78 |
| `cdc-fifo-gray` | 444 | 106 | 0 | 4399.219200 | 4638.198400 | 0.5 |

Cells, flip-flops, clock gates and area are those of the design with every module instance counted (a module instantiated twice counts twice; the reference netlist is flat); the reference columns are `bench/reference/synth-area.toml`. The flow time is that of `lower` to the timing report. Timing of our netlist, no wires, same columns as the table above (`sc` only):

| Design | Mode | Setup worst | Setup TNS | Violators | Hold worst | Endpoints | Timed setup / hold |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | `sc` correlate | -13.9821 | -19181.7912 | 1992 | 0.3096 | 2522 | 2353 / 2353 |
| `ibex-small` | `sc` estimate | 5.0063 | 0.0000 | 0 | 0.3126 | 2522 | 2353 / 2353 |
| `cdc-fifo-gray` | `sc` correlate | -1.5513 | -30.8705 | 77 | 0.3312 | 116 | 108 / 108 |
| `cdc-fifo-gray` | `sc` estimate | 0.0854 | 0.0000 | 0 | 0.3337 | 116 | 108 / 108 |

The clock reaches the flops through the library clock gate of Ibex (2353 timed setup endpoints, not 102), and the FIFO times both clocks (108 timed endpoints, the 8 first synchroniser flops are reached only by the other clock). The Ibex netlist has 142 flip-flops more than the reference and 129 fewer timed setup endpoints than its 2482; 169 endpoints are reached only from constant nets (the reference netlist has 171).

| Design | Outputs | Proved | Differs | Vacuous | Undecided | `place.check` |
| --- | --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 10 | 10 | 0 | 0 | 0 | not run: `FLP0006` |
| `ibex-small` | 428 | 168 | 0 | 0 | 260 | not run: `FLP0006` |

`cdc-fifo-gray` is proved in 2.3 s. On `ibex-small` the sign-off proves 168 outputs and decides nothing for 260 within the 600 s limit; no output differs. `floorplan.init` stops on both designs with `FLP0006` ("flatten the design first"): `synth.map` keeps the module hierarchy and the floorplan takes a flat top module, so the placement steps after it do not run.

### Equivalence

The sign-off is rIC3 on the RTL against the netlist (`cargo xtask bench sec`, [Equivalence](/design/frontend-and-synthesis/equivalence/)): sequential equivalence from reset, gold flops without reset at x, reset ports `rst_ni=0` (Ibex) and `src_rst_ni=0 dst_rst_ni=0` (FIFO). The time limit is 600 s per design.

| Design | Outputs | Proved | Differs | Vacuous | Undecided | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| `cdc-fifo-gray` | 10 | 10 | 0 | 0 | 0 | proved, 2.3 s |
| `ibex-small` | 428 | 168 | 0 | 0 | 260 | timeout |

`cdc-fifo-gray` passes. `ibex-small` fails: 260 outputs have no result within the limit. No output differs. The failure stays until the owner waives it. The negative control (the first `xor2_1` swapped for an `or2_1`) is found for `cdc-fifo-gray` (6.2 s). For `ibex-small` it is not found within the limit at a load average of 220 (model building took 237 s of the 600 s), and the check does not claim it.

kepler-formal `-v sec` of the golden form (`bench/reference/golden.ys`) is a column that decides nothing: `ibex-small` 169 of 428 outputs, the others inconclusive because the tool has no model of the clock gate cell; `cdc-fifo-gray` refused, because every output depends on a register whose next-state cone crosses clock domains.

## Evidence

- The runs are deterministic: two synthesis runs of each design write byte-identical netlists (checked by every run of the command).
- The sources of the choices are in the script comments and in `bench/reference/synth.toml`: the pinned inputs, the commits, the parameters and the reasons for the clock gate stand-in, the initialiser patch and the delay targets.
- The command fails on any OpenSTA warning (standard output and standard error); the allowed list is empty and the logs of a run are `out/designs/<name>/sta*.log`. Any `sc` failure fails the command.

## Revisit when

`sc` times recovery and removal: the reset ports can then get an input delay or a false path. Also when our frontend reads net initialisers and a clock gate built from a latch and a gate. Also when kepler-formal models library clock gates or checks across clock domains, when nixpkgs moves Yosys past 0.70, or when the timing correlation (T18) needs larger designs.
