---
title: Pinned designs
---

## Decision

The M1a gates run on two sky130 hd gate-level designs. Both are synthesised from public RTL with the [reference synthesis](/design/frontend-and-synthesis/reference-synthesis/) flow (Yosys 0.70, the `sky130_fd_sc_hd` typical library), so no netlist is stored in the repository. The RTL comes from nix inputs that are only fetched in `nix develop .#ref`, and each design is listed in `bench/designs.toml` (name, top, source pin, parameters, SDC path, clocks) with an SDC in `bench/designs/<name>/`. A test reads the SDC and requires the listed clocks, the pin of the nix file, the parameters of the synthesis entry and an `abc` delay target equal to the shortest clock period.

| Design | RTL | Top | Parameters |
| --- | --- | --- | --- |
| `ibex-small` | lowRISC/ibex, commit `a896ef22777a40ad3f5a2a3b97fecd5116480c4c` (`nix/ibex-src.nix`, Apache-2.0), the `ibex-small` entry of `bench/frontend/ibex.toml` | `ibex_top` | The `small` configuration of that manifest: RV32I, `RV32MFast`, `RegFileFF`, no B, no ICache, no PMP, no branch predictor, no secure mode; `MHPMCounterNum = 0`. Its files, defines (`SYNTHESIS`) and include directories are read from the manifest. |
| `cdc-fifo-gray` | pulp-platform/common_cells, tag `v1.40.0`, commit `1281545696eb3fcba50ec5b4275993476a3c710e` (`nix/common-cells-src.nix`, Solderpad Hardware License 0.51) | `cdc_fifo_gray` | `WIDTH = 8` (data bits), `LOG_DEPTH = 3` (8 entries). Each pointer synchroniser has 2 flops: `cdc_fifo_gray` does not pass `SYNC_STAGES` to the modules that hold them, which use their default. Files: `cdc_fifo_gray`, `sync`, `binary_to_gray`, `gray_to_binary`, `spill_register`, `spill_register_flushable`. Define `COMMON_CELLS_ASSERTS_OFF`. |

The tag `v1.40.0` names the design `cdc_fifo_gray`. The design has two clocks and two resets, `src_*` and `dst_*`, and gray coded pointers that cross between the clocks through two flop synchronisers.

Both designs use the script and the library entries of the reference synthesis. Changes to the shared inputs for these designs, all in `bench/reference/synth.toml` and the two scripts:

- `read_liberty -lib` declares the library cells as blackboxes, so a design can instantiate one.
- `ibex-small` uses `bench/reference/ibex/prim_clock_gating.sv`, which instantiates the library clock gate `sky130_fd_sc_hd__dlclkp_1`, in place of the behavioural latch of the frontend corpus (`BENCH/ibex/prim_clock_gating.sv`). A latch and an `and2` give a clock that `sc` cannot follow: it then times 102 of 2653 endpoints (#238).
- `read_slang` rejects `logic unused_scramble_inputs = <nets>;` in `ibex_top` ("reading net during design initialization"; #236 tracks net initialisers in our frontend). The variable is unused (lint only), so a copy of `ibex_top.sv` in `out/` turns the initialiser into `logic x; assign x = ...;`. The original stays as fetched.
- The `abc` delay target is the shortest clock period of the SDC: 17500 ps for Ibex, 2400 ps for the FIFO.

Regenerate with `nix develop .#ref -c cargo xtask bench ref-synth --design ibex-small --design cdc-fifo-gray`. The command writes `out/designs/<name>/netlist.v` (ignored by git), synthesises twice and requires byte-identical netlists, runs the sequential check, runs OpenSTA and runs `sc`. `--sec-timeout` limits the sequential check (900 s by default). `cargo xtask cache --gcroots --ref` keeps the RTL inputs in the nix store with the tools.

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

Setup worst slack, setup TNS and hold worst slack, in ns. OpenSTA 3.1.0 is the reference for the timing correlation (T18). `sc` runs `lib.load` (a library rebuilt in each run), `io.read_verilog`, `io.read_sdc` and `timing.report` with `timing.wire = none` in the two delay modes. Nothing was tuned. The tools: OpenSTA at commit `b3e1b3989809e1c70f265a9e7be33438c3ebf8bf`, kepler-formal at `48498cc5af5c42602d821ffb05d3f11a54a583e9`, Yosys 0.70, and `sc` at commit `73ba200d`. The commit that adds this page changes no crate, so `sc` behaves the same; the command prints the commit it ran with.

| Design | SDC | Tool | Setup worst | Setup TNS | Violators | Hold worst | Endpoints | Timed setup / hold | Not timed setup / hold |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `ibex-small` | full | OpenSTA | -0.1859 | -15.4289 | | 0.3886 | 4160 | 2482 / 2482 | 1678 / 1678 |
| `ibex-small` | full | `sc` correlate | -0.2688 | -22.3075 | 83 | 0.3886 | 2653 | 2482 / 2482 | 171 / 171 |
| `ibex-small` | full | `sc` estimate | 1.9171 | 0.0000 | 0 | 0.3904 | 2653 | 2482 / 2482 | 171 / 171 |
| `cdc-fifo-gray` | full | OpenSTA | -0.1509 | -7.4192 | | 0.3312 | 222 | 108 / 108 | 114 / 114 |
| `cdc-fifo-gray` | full | `sc` | not timed: `TIM0203`, `set_clock_groups` is not resolved (#201) | | | | | | |
| `cdc-fifo-gray` | without `set_clock_groups` | OpenSTA | -0.8193 | -13.0257 | | 0.3312 | 222 | 116 / 116 | 106 / 106 |
| `cdc-fifo-gray` | without `set_clock_groups` | `sc` correlate | -0.8193 | -13.0257 | 64 | 0.3312 | 116 | 116 / 116 | 0 / 0 |
| `cdc-fifo-gray` | without `set_clock_groups` | `sc` estimate | -0.8259 | -5.6138 | 8 | 0.3337 | 116 | 116 / 116 | 0 / 0 |

The two tools count endpoints differently: each tool counts endpoints by its own definition, so the totals and the not timed counts do not compare. The timed counts do, and they are equal in every pair. `sc` prints its timing diagnostics in the run output. The ones that bear on the comparison: `TIM0304` (arcs of kind recovery, removal, non-sequential setup and hold, and minimum pulse width are not timed in M1a; recovery and removal are #123, the others #124), `TIM0505` (Ibex: 171 endpoints have a capture clock and no launch reaches them), `TIM0303` (in `estimate` mode 25080 delay queries lay outside the fit range of their arc and were clamped; the FIFO has 968) and `TIM0209` (the clock and reset inputs have no driving cell, so their slew is 0).

`sc` does not resolve `set_clock_groups` yet, so for the FIFO both timers also run a copy of the SDC without that command, which `bench ref-synth` writes. Without the groups the paths between the two clocks are timed, which gives the larger negative slack. In `correlate` mode `sc` matches OpenSTA on that variant to the printed digit. On Ibex `correlate` is 83 ps more pessimistic on the worst setup slack and 6.9 ns more on TNS; `estimate` has no violation and is 2.1 ns more optimistic than OpenSTA on the worst setup slack (#237).

### Equivalence

kepler-formal `-v sec` of the golden RTL form (`bench/reference/golden.ys`) against the netlist, one reset cycle with the reset ports `rst_ni=0` (Ibex) and `src_rst_ni=0 dst_rst_ni=0` (FIFO):

- `ibex-small`: partial, 169 of 428 outputs proved at k = 0, in 2 s. The others depend on the clock gate cell, for which the tool has no usable model (`opaque internal cell core_clock_gate_i.u_clock_gate ... no initialized combinational truth table`), so they are reported inconclusive. No difference was found.
- `cdc-fifo-gray`: not run. The tool stops with `SEC cannot run on this design pair`: every output depends on a register whose next-state cone crosses clock domains (the synchronisers and the data multiplexer), and the tool does not check such cones.

## Evidence

- The runs are deterministic: two synthesis runs of each design write byte-identical netlists (checked by every run of the command).
- The sources of the choices are in the script comments and in `bench/reference/synth.toml`: the pinned inputs, the commits, the parameters and the reasons for the clock gate stand-in, the initialiser patch and the delay targets.
- The command fails on any OpenSTA warning (standard output and standard error); the allowed list is empty and the logs of a run are `out/designs/<name>/sta*.log`. Any `sc` failure fails the command, except `TIM0203` for `set_clock_groups`, which becomes the `not timed` row.

## Revisit when

`sc` resolves `set_clock_groups` and `set_false_path` (#201, #200) and times recovery and removal (#123): the FIFO is then timed with its full SDC and the reset ports can get an input delay or a false path. Also when our frontend reads net initialisers (#236) and a clock gate built from a latch and a gate (#238). Also when kepler-formal models library clock gates or checks across clock domains, when nixpkgs moves Yosys past 0.70, or when the timing correlation (T18) needs larger designs.
