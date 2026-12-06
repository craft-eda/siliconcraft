---
title: Reference synthesis
---

## Decision

The synthesis benchmarks compare our flow with an open reference: Yosys with ABC, driven by one checked-in script. Both tools, and the equivalence checkers for the results, are pinned in the flake and available only in `nix develop .#ref` (Linux only):

- **Yosys 0.70**, tag `v0.70` (commit `28ba3cb926fe376fa05ebfc1b921747d011d4557`), the nixpkgs package (`.#yosys`) of nixpkgs revision `3ec636362e1816bc2f0888fa0fa2c69f1bc9e504` (`flake.lock`); a `nix flake update` that moves it can change the result of the smoke test. Environment variable `SC_YOSYS`; the binary is `$SC_YOSYS/bin/yosys`. ISC. It reads SystemVerilog with its built-in slang frontend (`read_slang`).
- **ABC** is the copy that Yosys 0.70 carries as a submodule, commit `6c5104934c90eb3cdef9ea063318f7588908a185` of `YosysHQ/abc`, built into Yosys and also installed as `yosys-abc`. It has no separate pin. Its licence is the permissive University of California licence in its `copyright.txt`.
- **rIC3**, version 1.5.2, commit `4d638992d8b58f5ac0295e41c690878bd9326571`, in `nix/ric3.nix` (`.#ric3`). Environment variable `SC_RIC3`; the binary is `$SC_RIC3/bin/ric3`. It is the checker that decides the sequential equivalence of a netlist against its RTL (page [Equivalence](/design/frontend-and-synthesis/equivalence/)). nixpkgs does not package it; the derivation fetches the source with its dependency crates (git submodules) and builds with the stable compiler of nixpkgs. `nix develop .#ref` also provides the PDK functional models of the cells (`.#sky130-models`, `SC_SKY130_MODELS`) and Icarus Verilog (`SC_IVERILOG`) for `bench sec --model-check` (the model of the clock gate) and for `bench timing-correlate --power --simulate` (all cells).
- **kepler-formal**, commit `48498cc5af5c42602d821ffb05d3f11a54a583e9` (version 0.5.0), in `nix/kepler-formal.nix` (`.#kepler-formal`). Environment variable `SC_KEPLER`; the binary is `$SC_KEPLER/bin/kepler-formal`. Apache-2.0. nixpkgs does not package it, so the derivation uses the build recipe of its own `nix/package.nix` at that commit, with the source and its submodules fetched by hash. The fetch deletes `regress/`, whose benchmark data is GPL-3.0-only, so it is not in the source closure.

The tools are only run as separate processes by `cargo xtask bench`, never linked. They are not in the default shell, so `cargo xtask ci` never builds them. `cargo xtask cache --gcroots --ref` keeps them in the nix store.

The reference script is `bench/reference/synth.ys`. Its inputs, the library entries (Liberty file, dont_use patterns, tie cells, driving cell and output load for the constraint file) and the design entries (sources, top, `read_slang` options, delay target in ps), are in `bench/reference/synth.toml`. `read_liberty -lib` declares the library cells as blackboxes so that a design can instantiate one; `{options}` are the include directories, defines, parameter overrides and further options of `read_slang`. The gate-level designs that the benchmarks pin are on [Pinned designs](/design/frontend-and-synthesis/pinned-designs/). `cargo xtask bench ref-synth` fills the `{fields}` of the script, writes the constraint file and runs Yosys. The script:

```
read_liberty -overwrite -setattr liberty_cell -lib {lib}
read_slang {sources} --top {top} {options}
hierarchy -check -top {top}
synth -flatten -booth -arith_tree -noabc -top {top}
dfflibmap -liberty {lib} {dont_use_flags}
abc -D {target_ps} -constr {constr_file} -liberty {lib} {dont_use_flags}
setundef -zero
hilomap -singleton -hicell {tiehi_cell} {tiehi_pin} -locell {tielo_cell} {tielo_pin}
opt_clean -purge
write_verilog -noattr {out}
```

`cargo xtask bench ref-synth` is the smoke test. It synthesises `bench/reference/smoke/mac4.sv` (a 4 by 4 multiplier that accumulates into a 12 bit register) with the sky130 hd typical library twice, requires byte-identical netlists, prints the cell count and the chip area from `stat -liberty`, and requires the expected 123 cells and 1182.384000 um^2. It then runs kepler-formal on the netlist of the first run against the netlist of the second, with the Liberty file as cell library, and requires its verdict `No difference was found.` A negative control then swaps one `xor2_1` for an `or2_1` (same pins) and requires the verdict `Difference was found.`; the tool exits with 0 in both cases, so the text is matched. Then the sequential check of kepler-formal runs on the golden form of the RTL against the netlist of run 1 (next section). It is not part of CI. The pinned designs get the sign-off check of rIC3 instead, which decides ([Equivalence](/design/frontend-and-synthesis/equivalence/)); the kepler-formal check of this page is a column that decides nothing.

```mermaid
flowchart TD
  src["RTL sources, Liberty file"] --> synth["synth.ys<br/>read_slang, synth, dfflibmap,<br/>abc, hilomap"]
  src --> golden["golden.ys<br/>read_slang, synth, dfflibmap,<br/>abc -g, techmap"]
  synth --> net["Netlist"]
  golden --> gnet["Golden netlist"]
  net --> sec["kepler-formal sec"]
  gnet --> sec
  sec --> verdict["Verdict"]
```

### Golden form and sequential equivalence of kepler-formal

kepler-formal reads the golden side with the Naja Verilog parser. Two forms fail:

- `write_verilog -noattr` after `proc; flatten` writes `reg [11:0] acc;`, and Naja rejects it.
- Gate expressions (`assign x = a & b;`, from `abc -g` and `write_verilog`) fail with `Failed to match: &`.

With `-sv` both designs must be SystemVerilog, and the sky130 cells cannot be given to that side. So the check uses `-verilog` and a golden form that is a structural netlist of library cells, which Naja accepts. `bench/reference/golden.ys` builds it from the same RTL:

```
read_liberty -overwrite -setattr liberty_cell -lib {lib}
read_slang {sources} --top {top} {options}
hierarchy -check -top {top}
synth -flatten -noabc -top {top}
dfflibmap -liberty {lib} {dont_use_flags}
abc -g AND,NAND,OR,NOR,XOR,XNOR,ANDNOT,ORNOT,MUX
setundef -zero
techmap -map {golden_map}
hilomap -singleton -hicell {tiehi_cell} {tiehi_pin} -locell {tielo_cell} {tielo_pin}
opt_clean -purge
write_verilog -noattr {out}
```

`bench/reference/golden_map.v` maps each generic gate of `abc -g` to one sky130 cell (`and2_1`, `nand2_1`, `or2_1`, `nor2_1`, `xor2_1`, `xnor2_1`, `and2b_1`, `or2b_1`, `mux2_1`, `inv_1`). The golden form has no timing or area optimisation, no Booth multiplier and no carry-save tree, so it is structurally far from the reference netlist. The flops of both forms are `dfrtp_1` (same `dfflibmap`), so the check does not test the flop mapping. The golden form is not a source-level golden: it is the RTL as Yosys elaborates it.

The command, run in a temporary folder (kepler writes `miter_log_N.txt` into its working folder):

```
kepler-formal -verilog -v sec --sec-reset-cycles 1 --sec-reset-port rst_n=0 \
    golden.v netlist.v sky130_fd_sc_hd__tt_025C_1v80.lib
```

The options are those of `kepler-formal --help` at the pinned commit. Result on `mac4`: `SEC checked-output coverage: 100.00% (12/12 ...)` and `No binary-defined difference was found. SEC proved equivalence under the dual-rail steady-state abstraction at k = 5.` The negative control (the same netlist with one `xor2_1` swapped for an `or2_1`) prints `Difference was found.` with a counterexample trace. The sequential check exits with 3 on a difference (the combinational one exits with 0), so the run matches the text of both verdicts.

The proof is under kepler's dual-rail steady-state abstraction after one reset cycle with `rst_n` low; it is not a proof from an arbitrary power-on state.

The sign-off check does not use this golden form: Yosys reads the RTL of the design itself (`proc; flatten`), see [Equivalence](/design/frontend-and-synthesis/equivalence/).

Where the entries come from:

- **dont_use list.** The 36 cells of `DONT_USE_CELLS` in `flow/platforms/sky130hd/config.mk` of `The-OpenROAD-Project/OpenROAD-flow-scripts`, commit `64939f3717ad7c694199ba04cb98924b98022868` (the probe cells and the multi-power-domain `lpflow` cells), copied exactly into `bench/reference/synth.toml`. The tie cell `sky130_fd_sc_hd__conb_1` with pins `HI` and `LO` is the `TIEHI_CELL_AND_PORT` and `TIELO_CELL_AND_PORT` of the same file.
- **Driving cell and output load** (`sky130_fd_sc_hd__buf_2`, 10 fF): `proposed` placeholders. The SDCs of the pinned designs state the same values. The same file sets `ABC_DRIVER_CELL = sky130_fd_sc_hd__buf_1` and `ABC_LOAD_IN_FF = 5` for its own ABC call; they are not adopted.

### The ABC speed reference

`bench synth-compare --reference abc-speed` runs the same Yosys steps as the Yosys reference (`bench/reference/synth.ys` up to the `abc` call), then `abc -D <period> -constr <file> -liberty <lib> -script <file>`. The script file is `flow/scripts/abc_speed.script` of the pinned OpenROAD-flow-scripts (`SC_ORFS`), with `-D <period>` (picoseconds, the target of the point) added to every `&nf`, `upsize` and `dnsize` command; `&nf -h`, `upsize -h` and `dnsize -h` of the pinned `yosys-abc` give the flag. No other line changes. It is the ORFS ABC script with a delay target, not the ORFS synthesis stage, and its label says so.

- **The period is written in.** Yosys fills `{D}` only in its own default scripts (`help abc`), not in a script file, so each run writes the file with the number filled in. The file starts with a header that names the source and the edit.
- **The target acts on the sizing only.** In the pinned ABC `&nf -D` does not change the mapping: a probe gives the same gates at every target, and the cache holds the same cell count for ibex.minimal from 8.45 to 13 ns. Only `upsize` and `dnsize` use the target. The `-D` stays on `&nf` and has no effect there, so the mapping of this reference is the same at every period. The Yosys reference has the same property: its cell count is constant over the sweep of ibex.minimal.
- **It sweeps.** Each point of `--sweep` has its own period, so the script text differs per point.
- **Cache.** The key is the one of the Yosys reference, with the filled Yosys script (its `-script` call) and the text of the edited ABC script (which holds the period) in the script hash, and the `SC_ORFS` store path in the tool field.
- **No mapped netlist before buffering.** That second run cuts the default ABC script, so the side has no `map_netlist`.
- **Judge.** The same timer, constraint text and Liberty area as the other references.

### Grading a sweep

`bench synth-compare --sweep` puts a grade of the two fronts in the `sweep` member of each row. Periods are the achieved period of the one timer (ns), areas are Liberty areas (um2).

- **Margins.** For every non-dominated point of the reference front: our area at its period over its area, and our period at its area over its period (`grade::margins`, linear interpolation between our non-dominated points). A period slower than all of ours is served by our slowest point, an area above all of ours by our fastest point. A period faster than our fastest, or an area below our smallest, is a loss and prints `n/a`; the grade of the design is the worst ratio, or `n/a` with the number of points not reached when there is a loss. Below 1 is a win.
- **Hypervolume.** Of each front against one reference point: 1.1 times the largest target or achieved period and 1.1 times the largest area of both sides of the sweep. The numbers compare ours with the reference inside one record; across records the margins are the comparable grade, because the reference point moves with our areas.
- **Non-monotone points.** Per side, the pairs of targets in which the tighter target gave the larger achieved period (`inversions`) and the pairs in which a met target lies below a missed one.
- **Remap and over-delivery.** Per point, the stop reason, kept and undone rounds and the start and end worst slack of the stage `remap` of `synthesize`, and the target less our achieved period (positive: the flow gave a faster netlist than asked).
- **Area by class.** Per side, the count and area per class of cell at every point, by the Liberty function of the cell (`flop`, `latch`, `clock gate`, the combinational classes of `cell_class.rs`; cells the kit library does not describe, such as a macro view, are `unclassified`). The table shows the design period.

The reference side is cached without its classes; they are computed from the cached netlist.

### The ORFS reference

`bench synth-compare --reference orfs` replaces the Yosys script by the synthesis stage of the pinned OpenROAD-flow-scripts (`SC_ORFS`, read unmodified): the stage `1_synth` of the same run that `bench corpus pnr --flow orfs` makes, stopped after that stage, from the same RTL, Slang options and constraint text. Our flow and this reference are judged by the same OpenSTA run (no wires, one constraint text, the design period, Liberty area), so the numbers compare like with like.

- **Netlist.** The judged file is `1_2_yosys.v`, the netlist that the Yosys stage writes. `1_synth.odb` is derived from it by the next step (`synth_odb`) and holds nothing the timer needs.
- **No period.** The stage reads `abc_speed.script`, which has no `{D}` term, so ABC gets no clock period and the netlist does not depend on the target. The period reaches the flow only through the constraint file, which later stages read. The comparison therefore has one ORFS point per design, and `--sweep` is refused with this reference.
- **ABC constraints.** The stage writes its own `abc.constr` from the platform: `ABC_DRIVER_CELL = sky130_fd_sc_hd__buf_1` and `ABC_LOAD_IN_FF = 5` of `flow/platforms/sky130hd/config.mk`. They differ from the driving cell and load of the Yosys script (`buf_2`, 10 fF); the judge uses the latter for both netlists.
- **Buffering and sizing.** `abc_speed.script` ends in `buffer -c; topo; stime -c; upsize -c; dnsize -c`, so the netlist is buffered and sized by ABC, like the netlist of the Yosys script and unlike our mapped netlist before the stage `buffer`.
- **Wall time.** It is the sum of the walls of the stage `1_synth`: canonicalization, the Yosys synthesis, the `synth_odb` step and the metrics. It is not the wall time of one Yosys process.
- **Cache.** The reference is cached like the Yosys one. The key holds the design, the period, the resolved store path of `SC_ORFS`, the `config.mk` text and the constraint text of the run (the paths of the pinned tools and the sources are in the former), the hash of the contents of the sources and of the headers they include, the Liberty files and the judge. The row and the record name the pinned flow scripts.
- **Limits.** A design with memory macros is refused (the stage reads no macro views here). The stage has a wall limit of 7200 s, as the stage runs of the corpus; `--orfs-timeout` sets it. A cell name of the kit in the netlist that no Liberty file defines fails the side, because the area reader counts only the cells it knows.

## Evidence

- `-constr` selects the ABC script that ends in `buffer; upsize {D}; dnsize {D}; stime -p`. In `passes/techmap/abc.cc` at `v0.70`, `ABC_COMMAND_CTR` (with the constraint file) has that tail; `ABC_COMMAND_LIB` (without) ends at `&nf {D}; &put`. The smoke run shows the `upsize -D 2000` and `stime -p` commands in the ABC log.
- The synthesis comparison (`bench synth-compare`) also runs the script a second time with its `abc` call cut after the mapping, for the mapped netlist before buffering and sizing. The ABC script that Yosys 0.70 runs for `-D 2000 -constr -liberty` (read from its `abc.script` with `abc -nocleanup -showtmp` on the smoke design) is `strash; &get -n; &fraig -x; &put; scorr; dc2; dretime; retime -o -D 2000; strash; &get -n; &dch -f; &nf -D 2000; &put; buffer; upsize -D 2000; dnsize -D 2000; stime -p`: `-D` puts `retime -o -D <ps>` after `dretime` and writes `{D}` as `-D <ps>`. The cut run passes `-script` with that text up to the `&put` after `&nf`, with the same `-D`, `-constr` and `-liberty`, and the rest of the script unchanged. Its logic optimisation is the same sequence of commands but a separate run; the two runs are not compared, so whether they agree up to the cut is not known. The cost is one more Yosys run of the design. The record of the reference side has area, cells and flops of that netlist as `map_netlist` (the `map.netlist.*` figures of the corpus, the same library cells and reader as the final netlist), beside the figures after buffering and sizing. It has no signal pin count: that needs the reference netlist read through our netlist reader, which this comparison does not do.
- The constraint file holds `set_driving_cell <cell>` and `set_load <fF>` (`help abc`); the load is in femtofarads.
- `synth -booth -arith_tree` and `-dont_use` with glob patterns for `abc` and `dfflibmap` exist in Yosys 0.70 (`help synth`, `help abc`, `help dfflibmap`).
- The yosys-slang plugin (renamed sv-elab upstream) is part of Yosys since v0.67. The plugin repository lists Yosys 0.59 to 0.66 as the versions it builds against, so a separate plugin pin does not fit Yosys 0.70. `read_slang` of the nixpkgs build works without `plugin -i slang`; the script has no such line.
- kepler-formal: the LICENSES folder of the commit also holds GPL-3.0-only text. The REUSE file applies it only to generated benchmark data under `regress/`, which the build does not use.
- nixpkgs at the locked revision packages Yosys 0.70, so no derivation of ours is needed for it.
- The kepler-formal command line `kepler-formal -verilog -v lec <netlist1> <netlist2> <liberty>` is the first form of its `--help` text at the pinned commit. The Liberty reader warns that it leaves the truth table of latch-like clock gate cells uninitialised; the smoke design uses none.
- Measured against the ORFS synthesis (`bench synth-compare --reference orfs --no-equiv`, sky130, one run each, the design period, OpenSTA without wires, Liberty area, host load average 30 to 100 so wall times are not comparable; our flow with `opt.remap_timing.enabled` off, then on). The Yosys column is the script of this page at `abc -D <period>`.

  | design (period) | flow | path ns | area um2 | cells |
  |---|---|---|---|---|
  | ibex.minimal (13.0 ns) | ORFS synthesis | 11.724 | 137880 | 14789 |
  | | Yosys script | 18.408 | 128095 | 14528 |
  | | ours, timing pass off | 14.851 | 120433 | 14055 |
  | | ours, timing pass on | 11.929 | 125086 | 14875 |
  | cvfpu.fp32_fma (28.0 ns) | ORFS synthesis | 22.667 | 44449 | 5911 |
  | | Yosys script | 28.688 | 33085 | 4754 |
  | | ours, timing pass off | 35.917 | 30616 | 4860 |
  | | ours, timing pass on | 25.939 | 38996 | 5912 |
  | serial_link.default (4.8 ns) | ORFS synthesis | 4.589 | 101959 | 8841 |
  | | Yosys script | 4.350 | 97281 | 8997 |
  | | ours, timing pass off | 4.409 | 100832 | 10553 |
  | | ours, timing pass on | 3.912 | 101084 | 10575 |

  Ours over ORFS with the timing pass off: path 1.267, 1.584 and 0.961, area 0.873, 0.689 and 0.989. With it on: path 1.017, 1.144 and 0.852, area 0.907, 0.877 and 0.991. The ORFS synthesis is faster than the Yosys script on ibex.minimal and cvfpu.fp32_fma, at 8 and 34 percent more area.
- Smoke result: Yosys 0.70 maps `mac4` to 123 cells, 1182.384000 um^2 (300.288 um^2 sequential), identical over two runs.

## Revisit when

The benchmark set needs another Yosys version, nixpkgs moves past 0.70 in a way that changes the result, or kepler-formal is packaged in nixpkgs.
