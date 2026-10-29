---
title: Equivalence
description: The external checker that decides sequential equivalence of a netlist against its RTL.
---

## Decision

Sign-off is sequential equivalence from reset (SEC) of a gate netlist against its RTL, decided by an independent external tool. Our own checks inside the synthesis passes are self-checks and never the verdict.

- **Checker: rIC3** [@ric3-cav25], version 1.5.2, commit `4d638992d8b58f5ac0295e41c690878bd9326571` [@ric3-repo]. It is a hardware model checker with a portfolio of IC3 [@ic3-vmcai11], k-induction and bounded model checking engines on its own SAT solver and on CaDiCaL and Kissat. It contains no ABC. Its `check <model> portfolio` command checks every property of the model when no `--prop` is given, and prints `UNSAT` when all hold and `SAT` with a trace when one fails [@ric3-repo].
- **Model builder: Yosys 0.70 with SBY 0.70** [@sby-docs]. Yosys reads both sides and builds the miter; SBY (`mode prove`, `multiclock on`, `make_model aig`, engine `none`) writes it as AIGER with Yosys `aigmap`. ABC is not in this path. SBY 0.70 calls rIC3 with an older command line, so rIC3 runs as its own process on the AIGER file.
- **rIC3 is the only deciding checker** (owner ruling). ABC `pdr` (through SBY `abc --keep-going pdr`, one result per output) is a cross-check column only: ABC runs in the golden script and in our flow [@abc-cav10]. kepler-formal stays a column that decides nothing.
- **Unreset flops follow the refinement rule** (owner ruling): every gold flop and latch without reset starts at x, an x bit of gold is a don't-care, and the gate must match gold wherever gold is defined. This is the rule of `sc_word::refines` for the Word IR evaluator.
- **Pass** means every output bit proved: rIC3 prints `UNSAT`. `SAT`, a timeout, an error or any output not covered is a fail.

No `cargo xtask` command runs this checker yet, and rIC3 is not in nixpkgs.

### The SEC model

```mermaid
flowchart LR
  rtl["RTL"] --> gold["gold: proc; flatten<br/>clk2fflogic, x init<br/>xprop (x mask per output)"]
  net["Netlist"] --> gate["gate: Liberty cell functions<br/>clk2fflogic, free init"]
  lib["Liberty file"] --> gate
  icg["Clock gate model"] --> gold
  icg --> gate
  gold --> top["one assert per output bit<br/>reset low in the initial state"]
  gate --> top
  top --> aig["SBY: AIGER"] --> ric3["rIC3 portfolio"]
```

- **Gold** is the RTL as Yosys elaborates it, `read_slang; hierarchy -check; proc; flatten`. No structural golden is needed: the structural form of `bench/reference/golden.ys` exists only for kepler-formal's Verilog parser.
- **Gate cells** come from the Liberty file: `read_liberty -ignore_miss_func` turns the `function`, `ff` and `latch` groups into logic. Our `.sclib` is not used.
- **Clock gate.** `read_liberty` skips `sky130_fd_sc_hd__dlclkp_1` and the other five clock gates of the library ("Missing function on output GCLK"): it does not read the `statetable` and `state_function` that describe the cell. The cell's functional Verilog in the PDK uses a user-defined primitive (`sky130_fd_sc_hd__udp_dlatch$P`), which `read_verilog` rejects and `read_slang` drops. Sign-off therefore reads a hand-written Verilog model of the cell on both sides: a latch transparent while `CLK` is low that holds `GATE`, and `GCLK = CLK & latch`, which is the structure of the PDK functional model and of the Liberty `statetable` [@liberty-rm].
- **Clocks.** `clk2fflogic` turns every flop and latch into logic on one global step; each clock is a free input, so two asynchronous clocks may tick in any order [@sby-docs]. The clock is not assumed to be always enabled. `clk2fflogic` first runs `peepopt -formalclk`, which replaces the latch and the AND of the clock gate by a flop on the falling clock edge (`replacing clock gate pattern ... with ff` in the log). That flop samples `GATE` at the falling edge, while the latch follows `GATE` until the rising edge, so a change of `GATE` while the clock is low is not modelled. Without the rewrite (`clk2fflogic -nopeepopt`) the model has combinational loops through the gated clock and `check -assert` fails.
- **Reset.** Each reset port of `bench/reference/synth.toml` is held active in the initial state and free afterwards. The resets of the pinned designs are asynchronous, so one state suffices.
- **Initial values.** Gold flops and latches without reset start at x, which the x-propagation carries to the outputs, as in [@eqy-docs]. Gate flops and latches without reset get a free initial value (`formalff -ff2anyinit`).
- **Don't-cares.** Gold is x-propagated (`xprop -formal -split-outputs -assume-def-inputs`), so each output has a value and an x mask, and the assert of an output bit is `gold_x || gold_d == gate`. An x bit of gold (`setundef` input, a `default: 'x`) matches any gate value. Inputs are assumed defined. `xprop` over the whole miter fails on Ibex ("Unhandled cell ... ($assert)"), so only the gold module is x-propagated.

### The self-check

The synthesis passes check their own work with `sc-check`: simulation and SAT sweeping on the Bit IR. It finds bugs in a pass early. It is never the verdict; sign-off stays with the checker above.

```mermaid
flowchart TD
  a["Circuit A"] --> cut["Cut at the sequential and<br/>boundary points"]
  b["Circuit B"] --> cut
  cut --> pair["Pair the points by key<br/>(no partner: CHK0101)"]
  pair --> sim["Simulate both on the same<br/>random patterns"]
  sim --> cls["Group nodes by value;<br/>candidate pairs from the groups"]
  cls --> sat["SAT on each candidate in topological order;<br/>merge the proven pairs"]
  sat --> out["Decide each output pair:<br/>Equal, Differs with an assignment, or Undecided"]
```

- **Cut.** Every register, latch and clock gate output, every cell and instance output and every module input is a free input of the cut. The outputs of the cut are the module outputs, every data, clock, enable and control pin of a register or latch, the clock, gate enable and test enable of a clock gate, the inputs of every cell (fixed cells included) and instance, and the enable and data of a tri-state port node. Because registers are cut, a flop without reset is a free input and never 0, which is the refinement rule above: gold starts at x. A set control against a reset control on the same pin differs exactly when a control can be active.
- **Pairing.** Points are paired by key. A pass that keeps element IDs uses `id_key` (port name and bit, element ID and pin role). Circuits from different passes use `name_key`, which pairs by name. A point without a partner is `CHK0101`; two points with one key are `CHK0104`.
- **Simulation.** 64 patterns per word, 16 words by default (`check.sim_words`), from SplitMix64 seeded by the caller. Nodes with equal values on all patterns (a node and its complement count as one) are candidate equivalent pairs. A differing output pattern is a counterexample at once.
- **SAT sweeping** [@kuehlmann02; @mishchenko05]. Candidate pairs of the two circuits are asked in topological order, each under a conflict budget. A proven pair is merged: its equality is added as clauses, so later queries see through it. Cones are encoded when first needed: an AND is 3 clauses and an XOR is 4 [@tseitin68]. Then each output pair is asked. The result is `Equal`, `Differs` (an assignment of every paired input; it replays through the simulator) or `Undecided` when the budget ran out (`CHK0002`). A budget stop is never reported as a difference. Budgets count conflicts, never time.
- **Deviation from the M2 spec: no induction.** The spec lists induction-based register correspondence (proving register pairs equal by induction over the transition relation). The self-check does not do it. Registers are cut: each register output is a free input and each register pin an output, so a pass that keeps its registers and their names is checked in full. A pass that adds, removes or renames a register leaves points without a partner, and the check refuses it with `CHK0101`.

## Evidence

Trials on `mac4`, `ibex-small` (library clock gate variant of `prim_clock_gating`) and `cdc-fifo-gray`, each against the Yosys reference netlist of `cargo xtask bench ref-synth` and against the negative control of that command (the first `xor2_1` swapped for an `or2_1`). Tools from nixpkgs `3ec636362e1816bc2f0888fa0fa2c69f1bc9e504`; rIC3 built from source. The host was shared (load 55 to 72 on 16 cores), so the times show only the order of magnitude. Unless noted, the runs gave gold flops without reset a free initial value instead of x; that is stricter than the refinement rule, so a proof there is also a proof under the rule.

| Checker | `mac4` | `cdc-fifo-gray` | `ibex-small` | Negative controls |
| --- | --- | --- | --- | --- |
| rIC3 portfolio | 12 of 12 proved, 0.3 s | 10 of 10 proved, 9 s, 0.7 GB | under the rule: one counterexample, an artefact of the model (below), 17 min, 1.6 GB | all three found, under 7.3 min |
| SBY `abc --keep-going pdr` | 12 of 12, 2 s | no result in 30 min | 98 outputs differ in the reset state, 162 undecided, then SBY fails converting a trace | all found except Ibex (no status) |
| nuXmv 2.1.0 `check_invar_ic3` | 12 of 12, 9 min | 10 of 10, 4 min | not run | found |
| SBY `smtbmc yices` (k-induction) | | no result: induction fails at depth 20, then a solver error | | |
| SBY `aiger avy` | | crash (signal 11) | | |
| ABC `dsec` on the miter | "equivalent" | | | missed (reads the last output as a constraint) |
| EQY | 1 partition proved | 3 of 95 partitions proved, same for the negative control | 12612 partitions, error; the negative control runs out of memory | not separated |
| Yosys `equiv_simple`, `equiv_induct` | 12 of 12 | 124 of 124 `$equiv` cells, with both clocks merged | 4574 unproven after 30 min | found |
| kepler-formal | 12 of 12 | refused (cones cross clock domains) | 169 of 428 (clock gate opaque) | found on `mac4` |
| CIRCT `circt-lec` | rejects registers | | | |

On `ibex-small` 167 of the 428 output bits are the same constant in gold and gate and are proved when the model is built.

- With free gold initial values, outputs differ already in the reset state: rIC3 finds `crash_dump_o[100]` and `instr_req_o`, and ABC lists 98 (`crash_dump_o` 63 bits, `data_addr_o` 30, `data_be_o` 4, `data_we_o` 1). These outputs show flops without reset right after reset. Under the refinement rule gold is x there, and none of them fails in the reset state.
- Under the rule, rIC3 finds one counterexample: `instr_req_o` after 10 steps (gold 0, gate 1). It is an artefact of the model, not a difference between gold and gate. In the trace, gold `core_busy_q` (the clock-gate enable) becomes x at step 8, because it depends on flops without reset, and the clock-gate latch goes to x while the clock is low in step 9. The gate keeps `GATE` at 1. At the rising edge of step 10 the true gold clock edge is therefore x, so the prefetch flop `valid_req_q` becomes x and so does `instr_req_o`. The model instead has the falling-edge flop that `peepopt -formalclk` put in place of the latch, which does not follow `GATE` while the clock is low, and reports gold 0. That rewrite is where the model departs from the circuit; the 3-valued x-propagation through it is the other suspect, and the trace does not separate the two.
- The check of the artefact: the same inputs replayed in the event-driven 3-valued simulation of Yosys (`sim`, every register at x, no `clk2fflogic`, no x-propagation, the same clock-gate model) give gold `instr_req_o` = x at step 10 and gate 1, which the rule allows. All earlier steps agree with the model. The reset sequence and the clock-gate model are not the cause: both runs use them.

So `ibex-small` is not yet proved: the model must keep the clock-gate latch exact before rIC3 can decide it.

Crate survey for the self-check (`cargo search` and `cargo info`, 2026-10-29; the SAT solver survey is on the SAT solving page):

| Crate | Licence | What it is | Fit |
|---|---|---|---|
| `raig` 0.2.0 | MIT | AIG library for verification, with its own AIG type | Own graph type; no cut points of registers, cells or instances, no conflict budgets or job accounting. Not used. |
| `aiger`, `gipsyh-aiger`, `aiger-circuit` | not checked | AIGER readers and writers | File formats only. `sc-bit` has its own AIGER reader and writer. |
| `xlsynth-g8r` 0.76.0 | Apache-2.0 | XLS IR to gate mapping | Part of another toolchain. Not used. |

No maintained crate does simulation and SAT sweeping over a graph with complemented edges and registers, cells and instances as cut points. An AND is encoded as 3 clauses and an XOR as 4, and the sweep follows SAT sweeping [@kuehlmann02] and the simulation classes of functionally reduced graphs [@mishchenko05], so `sc-check` is built on `sc-sat` directly.

Why the others are not the checker:

- **ABC** (`dsec`, `dprove`, `pdr`, `scorr`) is in the golden script and in our flow, so it cannot decide alone. `dsec` compares two networks; given one miter it reported the negative control equivalent.
- **EQY** proves partitions with every flop on one global clock (`async2sync` in its strategy scripts), so neither the gated clock nor the two asynchronous clocks are modelled, and it has no reset option. Its x reading of gold flops without reset is the refinement rule [@eqy-docs], but that does not make up for the clocks. It matches internal nets by name, and the netlist keeps only port names. Its main branch needs a Yosys newer than 0.70.
- **SBY** is the model builder, not a checker by itself. Its k-induction engine (`smtbmc`) did not prove the FIFO, `avy` crashed (it also contains ABC), and its ABC engine is the cross-check column.
- **Yosys `equiv_*`** matches nets by name, merges all clocks into one, and proves by induction over all states, not from reset.
- **nuXmv** proves `mac4` and the FIFO, but is 30 to 1600 times slower than rIC3 here and ships as a binary only.
- **kepler-formal** has no model of the library clock gate and does not check cones that cross clock domains.
- **CIRCT** `circt-lec` checks combinational equivalence of two modules and rejects the `seq` dialect.

rIC3 1.5.2 limits that the sign-off command must handle:

- It reports only the first failing property. A list of every failing output needs one run per output (`--prop`); its multi-property engines print one result (`multi-prop`) or stop with an internal error on Ibex (`polynexus`).
- Its trace leaves out the inputs the model does not use, so the trace needs those inputs added back before `yosys-witness` reads it.
- The crates.io release does not build with a stable compiler (it uses unstable features).
- Its `LICENSE` file is BSD-3-Clause and its `Cargo.toml` says GPL-3.0. Neither matters for a tool that only runs as a process.

## Revisit when

- the reviewed clock-gate model exists or Yosys reads the Liberty `statetable` of a clock gate;
- the model keeps the clock-gate latch exact (a clock-gate model or a clock transformation without the falling-edge rewrite and without loops), so that `ibex-small` can be decided;
- rIC3 reports every property in one run, its trace keeps all inputs, or it builds with a stable compiler;
- SBY calls the current rIC3 command line;
- EQY models multiple clocks and reset sequences;
- a design needs memories or other cells that `read_liberty` or the AIGER path do not support.
