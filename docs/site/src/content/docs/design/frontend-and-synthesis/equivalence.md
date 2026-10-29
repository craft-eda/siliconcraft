---
title: Equivalence
description: The external checker that decides sequential equivalence of a netlist against its RTL.
---

## Decision

Sign-off is sequential equivalence from reset (SEC) of a gate netlist against its RTL, decided by an independent external tool. Our own checks inside the synthesis passes are self-checks and never the verdict.

- **Checker: rIC3** [@ric3-cav25], version 1.5.2, commit `4d638992d8b58f5ac0295e41c690878bd9326571` [@ric3-repo], built by `nix/ric3.nix` (`.#ric3`, `SC_RIC3`, only in `nix develop .#ref`). It is a hardware model checker with a portfolio of IC3 [@ic3-vmcai11], k-induction and bounded model checking engines on its own SAT solver and on CaDiCaL and Kissat. It contains no ABC. Its `check <model> portfolio` command checks every property of the model when no `--prop` is given, and prints `UNSAT` when all hold and `SAT` with a witness (`--cex`) when one fails [@ric3-repo]. The crates it uses need unstable compiler features, so the build sets `RUSTC_BOOTSTRAP=1`.
- **Model builder: Yosys 0.70**, driven by `cargo xtask bench sec` with the scripts `bench/reference/sec-gold.ys`, `sec-gate.ys` and `sec-top.ys`. The last one ends with the model preparation that SymbiYosys 0.70 runs for `mode prove`, `multiclock on` and `make_model aig` (Yosys `aigmap`, copied from its log) [@sby-docs], so the AIGER model is the one the survey checked. SymbiYosys itself is not needed. ABC is not in this path.
- **rIC3 is the only deciding checker** (owner ruling). ABC `pdr` is a cross-check column at most, because ABC runs in the reference script and in our flow [@abc-cav10]. kepler-formal stays a column that decides nothing.
- **Unreset flops follow the refinement rule** (owner ruling): every gold flop and latch without reset starts at x, an x bit of gold is a don't-care, and the gate must match gold wherever gold is defined. This is the rule of `sc_word::refines` for the Word IR evaluator. Gate flops and latches without reset start at a free value.
- **Time limit.** `[sec] timeout_s` of `bench/reference/synth.toml` (10 minutes) bounds the whole check of a design: both Yosys scripts, the simulation and all checker runs. The limit is a bound on the cost of a run, not a way to pass.
- **Pass** means every output bit is proved: rIC3 prints `UNSAT` for all of them, and the RTL defines each output in some reachable state (below). A counterexample, a time limit, a refusal of the model, an error, a vacuous output and any output without a result are a fail, and a gap stays open until the owner waives it.
- **The clock gate is the hand-written model** `bench/reference/models/sky130_fd_sc_hd__dlclkp_1.v`, read on both sides, with the edge map `bench/reference/models/clk2fflogic_edge.v` for x clock edges (below).

`cargo xtask bench sec --design <name>` runs the check; `--model-check` checks the clock gate model. The command prints one row per design: `outputs`, `proved`, `differs`, `differs_unreset`, `vacuous`, `undecided` and the verdict (`proved`, `differs`, `differs_unreset`, `vacuous`, `timeout`, `partial` or `refused`), and for each output that is not proved the reason. It exits non-zero unless the verdict is `proved`. With `--negative-control` the netlist has its first `xor2_1` swapped for an `or2_1`, and the command exits zero only if the check finds a difference (`differs` or `differs_unreset` for at least one output).

### The SEC model

```mermaid
flowchart LR
  rtl["RTL"] --> gold["gold: proc; flatten<br/>clk2fflogic + edge map<br/>xprop (x mask per output)"]
  net["Netlist"] --> gate["gate: Liberty cell functions<br/>clk2fflogic, free init"]
  lib["Liberty file"] --> gate
  icg["Clock gate model"] --> gold
  icg --> gate
  gold --> top["one assert per output bit<br/>reset active in the initial state"]
  gate --> top
  top --> aig["AIGER model"] --> ric3["rIC3 portfolio"]
```

- **Gold** is the RTL as Yosys elaborates it, `read_slang; hierarchy -check; proc; flatten`. No structural golden is needed: the structural form of `bench/reference/golden.ys` exists only for kepler-formal's Verilog parser.
- **Gate cells** come from the Liberty file: `read_liberty -ignore_miss_func` turns the `function`, `ff` and `latch` groups into logic. Our `.sclib` is not used.
- **Clocks.** A design with one clock in `bench/designs.toml` is checked as a synchronous machine: one step is one cycle of the clock. The latch and AND of a clock gate become a flop on the rising edge (`peepopt -formalclk`), `formalff -declockgate` moves the flops of the gated clock to the ungated clock with the gate signal as clock enable, `async2sync` turns asynchronous resets into logic and `formalff -clk2ff` makes every flop a flop of the global step [@yosys-docs]. The state of the model is then the flops of the design. `formalff -clk2ff` assumes, without checking, that the design has one global clock [@yosys-docs], so the design after `formalff -declockgate` is written as RTLIL and the command (`src/sec/clockcheck.rs`) refuses the model unless, on both sides, every flop is clocked by the one clock port at its rising edge, and there is no latch (a clock gate that the two passes did not remove is one), no memory with a clocked port, no instance of a module that the flow does not know and no other cell that keeps state. A flop on the falling edge, on a divided or gated clock is therefore a refusal, never a proof about another design. A design without a clock entry in `bench/designs.toml` (or, for the smoke design, in `clocks` of its `synth.toml` entry) is refused; no clock is assumed. A design with more than one clock is checked with `clk2fflogic`, which turns every flop and latch into logic on one global step; each clock is a free input, so asynchronous clocks tick in any order, and no clock is assumed to be always enabled [@yosys-docs]. The clocks in `bench/designs.toml` and the resets in `bench/reference/synth.toml` must be 1 bit inputs of both sides; no other file lists them.
- **State pairs.** The netlist keeps the names of the RTL registers on the nets that drive the `Q` pin of its flops. Every such net whose name is also a public wire of the RTL side is paired with it: the wrapper adds the assertion `gold_x || gold_d == gate` for every bit of the pair, next to the assertions of the outputs. The pairs are candidate invariants, and rIC3 proves them together with the outputs in one run. The checker has no input for lemmas, but it checks all properties of the model [@ric3-repo], and IC3 proves a set of properties by an inductive strengthening that contains all of them [@ic3-vmcai11]; a pair that does not hold fails the run for all properties, so a wrong pairing never gives a proof, only a failure. The command therefore drops a false pair and runs again: first random simulation of the AIGER model (`src/sec/sim.rs`: 8 runs of 2000 steps on 64 lanes, fixed seed, resets inactive in every second run), then every pair that rIC3 shows false (with the other pairs of the same wire). A dropped pair costs no model build because the property is removed from the AIGER file. A pair that does not exist (the name is not in the RTL) is not an error: it is not asserted. A pair compares bit `i` of the vectors of the two sides, so a register that the RTL and the netlist declare with a different range (`[7:4]` against `[3:0]`, ascending against descending) is not paired (`model::range_mismatch`, read from the RTLIL of both sides). A pair never changes the model: a bit of a paired register that nothing drives stays a free value (`setundef -undriven -anyseq`), exactly as it is without the pair. `bench sec --model-check` has a netlist that lost the flop of one register bit and reads the bit: with the pair the check finds the difference, without it the model builder refuses the undriven net, and neither is a proof.
- **Reader check.** Yosys 0.70 `read_slang` replaces a register that has an asynchronous reset and a clocked branch that is constant false (`if (!rst_n) r <= 5; else if (!4'd6) r <= d;`) by constant x bits, for the whole variable, for the written bits of it, in a generate block (`g[0].r`) and in a struct. Gold x matches any value of the netlist, so gold would be weaker than the RTL. The RTLIL of such a register is the same as that of a variable that nothing drives, so the two cannot be told apart after the read. The command writes the RTLIL right after the read (`sec-gold.ys`) and refuses the RTL (`src/sec/readcheck.rs`) when a public wire that is not a port of the top module has any bit in the driven side of a `$buf` or module level `connect` whose source has an x bit (signal specifications: `\r`, `\r [3]`, `\r [3:2]`, `\g[0].r`, concatenations) and is read. A port that is x in every state is vacuous. A variable that nothing reads passes (the unused `i_dst.rptr_bin_d` of the FIFO). RTL that reads a variable that nothing drives, or assigns x to part of a variable it reads, is refused too. `bench sec --model-check` has a netlist that resets the register to another value than the RTL, for a plain register, one bit of a register and a register in a generate block: all are refused. Reads are per whole wire, so a register of which only some bits were dropped is refused when any of its bits is read.
- **Reset.** Each reset port of `bench/reference/synth.toml` is held at its active level in the initial state and free afterwards in a design with one clock: the first step is a reset step, and a flop with a synchronous reset takes its reset value at the next step. With `clk2fflogic` a flop takes the value of its data input only at a clock edge: the sampled clock starts at the level of the active edge, so there is no edge in the first step, and a flop without an initial value starts at x, which `xprop` encodes as an x mask of 1 (`passes/sat/clk2fflogic.cc`, `passes/cmds/xprop.cc` of Yosys 0.70). A synchronous reset that is active in the first step only would miss every domain whose clock ticks later, leave its flops at x, and make every output that depends on them a don't-care. So in a design with more than one clock the wrapper holds the resets active until every clock has had a rising and a falling edge (`sc_done`, flops of the global clock in the wrapper), and they are free afterwards. An asynchronous reset takes effect in the first step in both forms.
- **Assumptions.** The model has none. `chformal -assume -remove` runs on both sides and on the miter (`xprop -assume-def-inputs` adds one; inputs are modelled as defined), and the command refuses an AIGER model whose header has constraints (`C != 0`), because rIC3 would read a constraint as a restriction of the proof.
- **Definedness.** An x bit of gold matches any bit of the gate, so an output that gold leaves x in every reachable state would be proved against nothing. For every output bit the miter has a second assertion, `gold_x || $initstate || <a reset at its active level>` (and `|| !sc_done` with several clocks), that is checked on a model of its own and never as part of a proof. rIC3 violating it, or random simulation reaching the violation, shows a reachable state after reset in which the RTL output is defined. An output for which the checker proves that no such state exists (its x mask is 1 whenever the reset is not active) is `vacuous`: never counted as proved, and a fail. An output for which no answer comes is `undecided`. This runs when every output is proved. An output that is x in some states (the data of a FIFO that is empty, a register that nothing has written) is not vacuous; it is a don't-care in those states, by the refinement rule above. The check shows that a defined state exists, not that every state after reset is defined.
- **Assertions are kept.** Every assertion of the wrapper (outputs, state pairs, definedness) must be a property of the model with a label of its own. After `setattr -unset keep`, every `opt_merge` (the one in `opt -fast` too, and `opt -full`'s `opt_merge -share_all`) merges assertions with identical inputs (two outputs with the same x mask, an output and a state pair of the register it is wired to), so the assertions get `keep` after that command (`bench sec --model-check` builds a miter without it and requires the refusal), and the command refuses a model whose witness map does not name exactly `o0` to `oN`. A constant output has an assertion like any other and rIC3 proves it.
- **Failures.** rIC3 reports only the first failing property. When the run for all outputs prints `SAT`, every other output gets a run of its own (`[sec] jobs`, `per_output_s` in `bench/reference/synth.toml`), so the row counts every failing output. The portfolio of rIC3 1.5.2 ignores `--prop`: `PortfolioConfig.base.prop` is never read, and its workers compress all bad-state properties into one [@ric3-repo]. A run for one output is therefore a run on a model from which every other bad-state property (the other outputs and all state pairs) was removed from the AIGER file, and a `SAT` is the failure of that output only. Each failing output is then run again on such a model in which the unreset flops and latches of the gate start at 0. If the output holds there, the difference needs an unknown initial value of the gate and is counted as `differs_unreset`; if not, it is `differs`. Both fail the run.
- **Checker runs.** `ric3 check --cex` makes the portfolio write a certificate for every result, and its k-induction worker with the simple path constraint panics when it has to write the certificate of a proof (`src/kind.rs`: "k-induction with simple path constraint not support certifaiger"). The worker is a forked process, so the run then never ends. The command runs the portfolio without `--cex` (it prints `UNSAT`, `SAT` or `UNKNOWN`) and only a `SAT` is run once more with `--cex` to read the failing properties.
- **Processes.** Yosys and rIC3 run as separate processes, each in its own process group with a time limit (`[sec] timeout_s` for the whole design). The command kills the group when the limit passes and after the process has ended.

### The clock gate

The Ibex clock gate is the library cell `sky130_fd_sc_hd__dlclkp_1` (pins `CLK`, `GATE`, `GCLK`, no test pin). `read_liberty` skips it and the other five clock gates of the library ("Missing function on output GCLK"): it does not read the `statetable` and the `state_function` that describe the cell. The functional Verilog of the PDK uses a user-defined primitive (`sky130_fd_sc_hd__udp_dlatch$P`), which `read_verilog` rejects and `read_slang` drops [@sky130-hd-models]. So the check reads a hand-written model of the cell on both sides: a latch that is transparent while `CLK` is low and holds `GATE`, and `GCLK = CLK & latch`. Its header quotes the Liberty text of the cell (`clock_gating_integrated_cell : "latch_posedge"`, `state_function : "(CLK*M0)"`, `statetable ("CLK GATE","M0")` with `L L : - : L`, `L H : - : H`, `H - : - : N`) and cites the Liberty reference manual [@liberty-rm, p. 103 to 105] and [@liberty-rm, p. 217]. The model is not derived from our `.sclib`.

`cargo xtask bench sec --model-check` checks the model and how the flow treats it, each with controls that must fail:

1. **Against the PDK functional model, in simulation** (Icarus Verilog, `bench/reference/models/dlclkp_check_tb.v`). Every sequence of 12 moves, each a toggle of `CLK` or of `GATE`, from each of the four start values, with the latch unknown at the start: 16384 sequences, 212992 comparisons of `GCLK` with `!==`. Mismatches: 0. A latch that is open while `CLK` is high gives 44600, and a `GCLK` without the AND gives 53248. Inputs are 0 or 1; an x on `CLK` or `GATE` is outside the model.
2. **The flow form of the cell against the exact latch.** `clk2fflogic` runs `peepopt -formalclk` first. For a latch whose enable is the clock followed by an AND with the clock, that pass adds a flop on the rising clock edge that samples the enable, and feeds the AND from it (`peepopt_formal_clockgateff.pmg`: "Detects the most common clock gating pattern using a latch and replaces it with a functionally equivalent pattern based on a flip-flop") [@yosys-docs]. The latch form alone has a combinational path from `GATE` to `GCLK` after `clk2fflogic`, which is a false loop: with `clk2fflogic -nopeepopt` the Ibex model has 55 loops and `check -assert` stops. rIC3 proves, for the model with x-propagation and a gate input that may be x, that the value and the x mask of `GCLK` are equal at every step in the two forms, from the unknown start state of both: the rewrite keeps the output of the cell. A latch open while `CLK` is high on one side and a missing AND on one side are found at depth 0.
3. **An x clock edge** (`bench/reference/models/x_clock_edge.sv`, below).
4. **One clock.** A flop on the rising edge in the RTL and on the falling edge in the netlist is refused by the check of the one-clock model, and the same design with the rising edge on both sides is proved.
5. **The reset of two clocks.** A design with two clocks and a synchronous reset in each domain is proved; the same design without a reset in the second domain is reported as vacuous (that output is x in every state).
6. **Undefined outputs.** An output that is `1'bx`, and one that is `rst_n ? x_reg : 1'b0` with an `x_reg` that is never written, are vacuous and not proved.

### x clock edges

This applies to a design with more than one clock. A design with one clock has no edge detector: a gated clock becomes a clock enable, and `xprop` carries an x enable through the multiplexer of the enable, which gives x unless the data equals the state. `clk2fflogic` finds a clock edge with `$eqx` against a constant. The `xprop` pass encodes `$eqx` as a test that is always defined, so an edge that is x counts as no edge, and a gold flop whose gated clock is x holds its defined value. In 3-valued simulation the result is x: the clock may or may not have ticked. With an unreset enable flop in front of a clock gate the first cycle of Ibex shows it: gold keeps a defined 0 while the gate, whose enable flop starts at 1, takes the data, and the check reports a difference that does not exist. The map `bench/reference/models/clk2fflogic_edge.v` rewrites the `$eqx` cells that `clk2fflogic` adds as `&(A ~^ B)`, which `xprop` carries as x. The gold script applies it to those cells only (the `$eqx` cells of the RTL stay as they are). The third part of the model check proves `x_clock_edge.sv`, a design with exactly this structure, against itself, and with an empty map the check finds the difference.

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

### Differential fuzzing

`cargo xtask fuzz synth-diff` (`xtask/src/fuzz_synth.rs`) tests a synthesis flow against the sign-off check with random RTL, the way Verismith tests FPGA synthesis tools [@herklotz20], but with a far smaller generator. It is not part of CI.

- **Generator.** A module `fz` of 3 to 5 bit signals from SplitMix64, seeded by the seed of the run plus the case number, so a seed fixes the module. It has 2 to 4 inputs, up to 4 registers, up to 4 wires and 1 to 3 outputs. Registers have a reset (value 0 or a constant) and often an enable. The first clock domain has asynchronous or synchronous resets, the second domain only synchronous ones. One case in three has two clocks, each with its own reset, and registers in both domains read each other. Wires are `assign` or a `case` on two bits of a signal. Expressions use `+ - * & | ^ ~^ ~ << >>`, `?:`, comparisons, reduction operators and `&&` `||`. A test requires every construct the generator can write to be `Supported` in `sc_frontend::CONSTRUCTS`.
- **Flow and verdict.** The flow under test is `reference`, the Yosys script of `bench ref-synth`. The check is the sign-off check of this page, with a time limit of 60 s a case and 20 s an output (proposed, not measured). One clock is the synchronous mode, two clocks the multi-clock mode.
- **Three results.** A *mismatch* is a case with an output that differs (`differs` or `differs_unreset`). It is saved with its netlist and logs under `.scratch/experiments/fuzz-synth/<seed>/` and reduced by deleting statements until no single statement can go (delta debugging [@zeller02]; a signal whose statement is deleted is tied to 0, so every subset is a valid module); the command then fails. A case that the reader check refuses is counted as *refused (reader)*. An *undecided* case has no difference but is not proved: a time limit, another refusal, a vacuous or an open output. Both are counted and listed in `undecided.log` (rewritten by every run), their RTL is kept under `undecided/` and `refused/`, and they are never treated as passes and never reduced. The time to reduce a mismatch is not counted against `--seconds`. A flow that stops is counted on its own and saved, but it is not a difference.
- **Limits.** The generator makes no memories, latches, clock gates or hierarchy, so it tests the logic and flop mapping of the flow, not the clock gate model. The flow under test and the gold side of the check read the RTL with the same reader, so a bug of the reader is invisible to this fuzzing. The reader check above is what covers that bug.

## Evidence

Measurements on the pinned designs, against the netlists of `cargo xtask bench ref-synth`. Tools from nixpkgs `3ec636362e1816bc2f0888fa0fa2c69f1bc9e504`: Yosys 0.70, rIC3 `4d638992`. The host was shared (load 40 to 100 on 16 cores), so the times show only the order of magnitude.

| Design | Outputs | Proved | Differs | Vacuous | Undecided | State pairs (kept of candidates) | Time | Verdict | Negative control |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `mac4` (one clock) | 12 | 12 | 0 | 0 | 0 | 0 of 0 | 0.7 s | proved | `acc[2]` differs, 0.7 s |
| `cdc-fifo-gray` (two clocks) | 10 | 10 | 0 | 0 | 0 | 114 of 114 | 4.7 s | proved | `src_ready_o` differs, 31.0 s |
| `ibex-small` (one clock) | 428 | 0 | 0 | 0 | 428 | 386 of 2436 | 600 s limit | timeout | `data_addr_o[27]` differs, 600 s |

- **`mac4`** and **`cdc-fifo-gray`** are fully proved, and every output is defined in some reachable state (found by random simulation). The controls (first `xor2_1` swapped for an `or2_1`) stop at the first difference. Without the state pairs the FIFO proof took 9 s on a quiet host and 75 s at a load of 50.
- **`ibex-small`** is not proved. No output has a result after the limit of 600 s (428 of 428 undecided, none differs). This is a failure, and it stays open until the owner waives it. The model has 2864 bad-state properties (428 outputs, 2436 pairs). Where the time goes: the Yosys scripts take 45 to 90 s at a load of 60 (both sides and the miter); the pairing starts 2436 candidate pairs (386 are kept; the 2050 dropped pairs are 19 that fail in random simulation and 2031 that rIC3 shows false, with the other pairs of the same wire; none is dropped for another reason); rIC3 preprocessing (`scorr`) takes 30 to 80 s; the rest of the limit is the search of the portfolio, which proved no frame beyond depth 7 in the runs without pairs (84 minutes, no result) and does not finish with them. The exact latch of the clock gate is not the cause: the model with the rewritten gate is the cheaper form, and the single clock mode removed the stored past values of clocks and data inputs of `clk2fflogic`, which halves the state of the model (11955 to 5970 latches). Most registers of Ibex are not paired: the nets of its register file and of the control registers have names in the netlist that the RTL side does not carry, or the pair is dropped. A pairing that covers them is what is left to try.
- The survey runs of rIC3 without pairs (free initial values of gold, `clk2fflogic`, all clocks free): `mac4` 12 of 12 in 0.3 s; `ibex-small` found only a false counterexample, 84 minutes of the portfolio gave no proof.


Differential fuzzing of the reference flow (`nix develop .#ref -c cargo xtask fuzz synth-diff --seconds 600 --flow reference`, seed 1, once):

| Cases | Proved | Mismatches | Refused (reader) | Undecided | Flow failures | Time | Load average (1, 5, 15 min) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 391 | 385 | 0 | 6 | 0 | 0 | 600 s | 36.9, 51.6, 66.4 |

- No difference was found, so nothing was reduced. A control that swapped the first `xor2_1` of each netlist made every affected case a mismatch and reduced it (for example 3 statements of 9). The host was busy (load 37 to 66), which is why the run has fewer cases than a quiet one.
- The six refused cases (seeds 13, 104, 220, 295, 308, 368) have a register with an asynchronous reset and a constant false clocked branch, which the reader replaces by x (the reader check above).

The survey that chose the checker (`mac4`, `ibex-small`, `cdc-fifo-gray`, each against the Yosys netlist and against the negative control with the first `xor2_1` swapped for an `or2_1`):

| Checker | `mac4` | `cdc-fifo-gray` | `ibex-small` | Negative controls |
| --- | --- | --- | --- | --- |
| rIC3 portfolio | 12 of 12 proved, 0.3 s | 10 of 10 proved, 9 s, 0.7 GB | not proved (above) | found on all three, under 7.3 min |
| SBY `abc --keep-going pdr` | 12 of 12, 2 s | no result in 30 min | 98 outputs differ in the reset state, 162 undecided, then SBY fails converting a trace | all found except Ibex (no status) |
| nuXmv 2.1.0 `check_invar_ic3` | 12 of 12, 9 min | 10 of 10, 4 min | not run | found |
| SBY `smtbmc yices` (k-induction) | | no result: induction fails at depth 20, then a solver error | | |
| SBY `aiger avy` | | crash (signal 11) | | |
| ABC `dsec` on the miter | "equivalent" | | | missed (reads the last output as a constraint) |
| EQY | 1 partition proved | 3 of 95 partitions proved, same for the negative control | 12612 partitions, error; the negative control runs out of memory | not separated |
| Yosys `equiv_simple`, `equiv_induct` | 12 of 12 | 124 of 124 `$equiv` cells, with both clocks merged | 4574 unproven after 30 min | found |
| kepler-formal | 12 of 12 | refused (cones cross clock domains) | 169 of 428 (clock gate opaque) | found on `mac4` |
| CIRCT `circt-lec` | rejects registers | | | |

Crate survey for the self-check (`cargo search` and `cargo info`, 2026-10-29; the SAT solver survey is on the SAT solving page):

| Crate | Licence | What it is | Fit |
|---|---|---|---|
| `raig` 0.2.0 | MIT | AIG library for verification, with its own AIG type | Own graph type; no cut points of registers, cells or instances, no conflict budgets or job accounting. Not used. |
| `aiger`, `gipsyh-aiger`, `aiger-circuit` | not checked | AIGER readers and writers | File formats only. `sc-bit` has its own AIGER reader and writer. |
| `xlsynth-g8r` 0.76.0 | Apache-2.0 | XLS IR to gate mapping | Part of another toolchain. Not used. |

No maintained crate does simulation and SAT sweeping over a graph with complemented edges and registers, cells and instances as cut points. An AND is encoded as 3 clauses and an XOR as 4, and the sweep follows SAT sweeping [@kuehlmann02] and the simulation classes of functionally reduced graphs [@mishchenko05], so `sc-check` is built on `sc-sat` directly.

Why the others are not the checker:

- **ABC** (`dsec`, `dprove`, `pdr`, `scorr`) is in the reference script and in our flow, so it cannot decide alone. `dsec` compares two networks; given one miter it reported the negative control equivalent.
- **EQY** proves partitions with every flop on one global clock (`async2sync` in its strategy scripts), so neither the gated clock nor the two asynchronous clocks are modelled, and it has no reset option. Its x reading of gold flops without reset is the refinement rule [@eqy-docs], but that does not make up for the clocks. It matches internal nets by name, and the netlist keeps only port names. Its main branch needs a Yosys newer than 0.70.
- **SBY** is a model builder here, not a checker. Its k-induction engine (`smtbmc`) did not prove the FIFO, `avy` crashed (it also contains ABC), and its ABC engine is the cross-check column.
- **Yosys `equiv_*`** matches nets by name, merges all clocks into one, and proves by induction over all states, not from reset.
- **nuXmv** proves `mac4` and the FIFO, but is 30 to 1600 times slower than rIC3 here and ships as a binary only.
- **kepler-formal** has no model of the library clock gate and does not check cones that cross clock domains.
- **CIRCT** `circt-lec` checks combinational equivalence of two modules and rejects the `seq` dialect.

rIC3 1.5.2 limits that the command handles:

- It reports only the first failing property, so a list of every failing output needs one run per output on a model with that property only (the portfolio ignores `--prop`); its multi-property engines print one result (`multi-prop`) or stop with an internal error on Ibex (`polynexus`).
- With `--cex` the portfolio can hang on a proof (see Checker runs above).
- The crates.io release does not build with a stable compiler (it uses unstable features); the nix build sets `RUSTC_BOOTSTRAP=1`.
- Its `LICENSE` file is BSD-3-Clause and its `Cargo.toml` says GPL-3.0. Neither matters for a tool that only runs as a process.

## Revisit when

- Yosys reads the Liberty `statetable` of a clock gate, or the PDK primitive, so that the hand-written model can go;
- rIC3 reports every property in one run, or builds with a stable compiler;
- a design needs memories or other cells that `read_liberty` or the AIGER path do not support;
- a design needs the x rule for inputs, or a reset sequence of several cycles.
