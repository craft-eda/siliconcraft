---
title: Reference synthesis
---

## Decision

The synthesis benchmarks compare our flow with an open reference: Yosys with ABC, driven by one checked-in script. Both tools, and the equivalence checkers for the results, are pinned in the flake and available only in `nix develop .#ref` (Linux only):

- **Yosys 0.70**, tag `v0.70` (commit `28ba3cb926fe376fa05ebfc1b921747d011d4557`), the nixpkgs package (`.#yosys`) of nixpkgs revision `3ec636362e1816bc2f0888fa0fa2c69f1bc9e504` (`flake.lock`); a `nix flake update` that moves it can change the result of the smoke test. Environment variable `SC_YOSYS`; the binary is `$SC_YOSYS/bin/yosys`. ISC. It reads SystemVerilog with its built-in slang frontend (`read_slang`).
- **ABC** is the copy that Yosys 0.70 carries as a submodule, commit `6c5104934c90eb3cdef9ea063318f7588908a185` of `YosysHQ/abc`, built into Yosys and also installed as `yosys-abc`. It has no separate pin. Its licence is the permissive University of California licence in its `copyright.txt`.
- **rIC3**, version 1.5.2, commit `4d638992d8b58f5ac0295e41c690878bd9326571`, in `nix/ric3.nix` (`.#ric3`). Environment variable `SC_RIC3`; the binary is `$SC_RIC3/bin/ric3`. It is the checker that decides the sequential equivalence of a netlist against its RTL (page [Equivalence](/design/frontend-and-synthesis/equivalence/)). nixpkgs does not package it; the derivation fetches the source with its dependency crates (git submodules) and builds with the stable compiler of nixpkgs. `nix develop .#ref` also provides the PDK functional model of the clock gate (`.#sky130-models`, `SC_SKY130_MODELS`) and Icarus Verilog (`SC_IVERILOG`) for `bench sec --model-check`.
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

## Evidence

- `-constr` selects the ABC script that ends in `buffer; upsize {D}; dnsize {D}; stime -p`. In `passes/techmap/abc.cc` at `v0.70`, `ABC_COMMAND_CTR` (with the constraint file) has that tail; `ABC_COMMAND_LIB` (without) ends at `&nf {D}; &put`. The smoke run shows the `upsize -D 2000` and `stime -p` commands in the ABC log.
- The synthesis comparison (`bench synth-compare`) also runs the script a second time with its `abc` call cut after the mapping, for the mapped netlist before buffering and sizing. The ABC script that Yosys 0.70 runs for `-D 2000 -constr -liberty` (read from its `abc.script` with `abc -nocleanup -showtmp` on the smoke design) is `strash; &get -n; &fraig -x; &put; scorr; dc2; dretime; retime -o -D 2000; strash; &get -n; &dch -f; &nf -D 2000; &put; buffer; upsize -D 2000; dnsize -D 2000; stime -p`: `-D` puts `retime -o -D <ps>` after `dretime` and writes `{D}` as `-D <ps>`. The cut run passes `-script` with that text up to the `&put` after `&nf`, with the same `-D`, `-constr` and `-liberty`, and the rest of the script unchanged. Its logic optimisation is the same sequence of commands but a separate run; the two runs are not compared, so whether they agree up to the cut is not known. The cost is one more Yosys run of the design. The record of the reference side has area, cells and flops of that netlist as `map_netlist` (the `map.netlist.*` figures of the corpus, the same library cells and reader as the final netlist), beside the figures after buffering and sizing. It has no signal pin count: that needs the reference netlist read through our netlist reader, which this comparison does not do.
- The constraint file holds `set_driving_cell <cell>` and `set_load <fF>` (`help abc`); the load is in femtofarads.
- `synth -booth -arith_tree` and `-dont_use` with glob patterns for `abc` and `dfflibmap` exist in Yosys 0.70 (`help synth`, `help abc`, `help dfflibmap`).
- The yosys-slang plugin (renamed sv-elab upstream) is part of Yosys since v0.67. The plugin repository lists Yosys 0.59 to 0.66 as the versions it builds against, so a separate plugin pin does not fit Yosys 0.70. `read_slang` of the nixpkgs build works without `plugin -i slang`; the script has no such line.
- kepler-formal: the LICENSES folder of the commit also holds GPL-3.0-only text. The REUSE file applies it only to generated benchmark data under `regress/`, which the build does not use.
- nixpkgs at the locked revision packages Yosys 0.70, so no derivation of ours is needed for it.
- The kepler-formal command line `kepler-formal -verilog -v lec <netlist1> <netlist2> <liberty>` is the first form of its `--help` text at the pinned commit. The Liberty reader warns that it leaves the truth table of latch-like clock gate cells uninitialised; the smoke design uses none.
- Smoke result: Yosys 0.70 maps `mac4` to 123 cells, 1182.384000 um^2 (300.288 um^2 sequential), identical over two runs.

## Revisit when

The benchmark set needs another Yosys version, nixpkgs moves past 0.70 in a way that changes the result, or kepler-formal is packaged in nixpkgs.
