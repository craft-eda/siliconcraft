---
title: Register correspondence
description: How synth.remove_unread finds flops that stay at one constant and flops that stay equal to or the complement of another flop, by simulation and induction, how a flop without a reset is treated, and how synth.check proves the result again.
---

## Decision

`synth.remove_unread` runs the register correspondence after the hold step and before the removal of unread nodes, in every module that is no keep boundary, and on the one body after `synth.inline` (the step `sweep_flat`). The knob `synth.seq_sweep` (default off, see "Soundness and the check") switches it on, in the pass and in `synth.check`.

The method is signal correspondence restricted to flops [@vaneijk00; @mishchenko08]:

1. **Candidates by simulation.** Random sequential simulation with free inputs partitions the flops into classes; a flop is normalised by its value at a reference point so that a flop and its complement fall into one class [@vaneijk00, p. 818]. A flop that never leaves its reference value is a constant candidate. Flops merge only when they have the same clock literal and the same asynchronous control literal.
2. **Proof by induction.** All candidate relations are assumed in the current state and proved for the next state, with the registers replaced by their representative or constant (speculative reduction [@mishchenko08, p. 2]); a candidate that is refuted or not decided within `sat.inproc_conflicts` conflicts is dropped and the proof runs again until a round drops nothing [@vaneijk00, p. 816]. The set that is applied is always one that a whole round proved.
3. **Application.** A proved flop is replaced by its constant, or by the representative (or its complement). It is then unread and `RemoveUnread` takes it and its logic.

## Start state and x

The design page [Semantics](/design/equivalence-check/semantics/) states the rule for a register without an initial value: it starts at its own arbitrary 0 or 1 on both sides, and the claim is that for every start of the implementation some start of gold has equal outputs (rules "Free start" and "Paired start"); the implementation may take either value where gold has an x (section "Values" and the deviation "x reaches a two-state conversion"). From that:

- A flop that provably never changes after its start may be replaced by a constant of the tool's choice: the implementation loses starts, and each start it keeps is a start of the input. The same holds for a flop that is a constant after its first load.
- Two flops without a reset that provably stay equal once equal may be merged, and a flop with a reset and one without may be merged with the reset one kept.
- So the proof has no base case. The relations only have to hold in some start state, and a closed set has one: a class has one value and a constant class one constant. Simulation starts a flop at its set or reset value, else at 0, and takes the reference point 32 steps later (`WARMUP`, our own value): a register that reads registers that first settle at step k settles by step k + 1, and a relation is a candidate only from the reference point on; the start state and the transient are never sampled.

Two-state registers. The Bit IR has no marker for them: the lowering has no initial values, so every flop is free-start here. The equivalence model starts a two-state register of gold at 0 (rule "Free start" and the deviation "Initial value of a register" of the Semantics page) and masks the first `equiv.reset_steps` steps (default 1). A flop that is made a constant only differs from gold in a step that is masked, as long as `equiv.reset_steps` is at least 1; with 0 a constant 1 for a two-state register that gold starts at 0 would differ at step 0. The pass does not know which registers are two-state, so with `equiv.reset_steps = 0` the sign-off decides.

`synth.seq_sweep` is a knob of the steps `sweep` and `sweep_flat` and of `synth.check`; a step knob in the flow (`knobs = { "synth.seq_sweep" = true }` on one step) switches the pass on for that step only, while `--set` replaces it in every step. `synth.check` runs its step whenever the knob is on in the check step.

A case that the pages do not settle is not taken: a latch, a clock gate, a cell output or an instance output is a free source in every step and is never a candidate, and flops on different clock literals or different asynchronous control literals never merge.

## Relation to the hold pass

The hold pass (`synth.hold_constants`, [Unread registers](/design/frontend-and-synthesis/unread-registers/)) stays and runs first. What it finds in one module (a flop that holds its reset value) is a constant that is closed under the step, so this pass finds it too and also the flops without a reset and the equal and opposite flops. The hold pass keeps what this one does not do: the facts that cross module boundaries (a port that every parent ties to a constant) and the reset facts that give the value a flop starts at. Registers it replaced are unread and are no candidates here.

## Soundness and the check

- Nothing is applied without a proof in the pass. A candidate that simulation suggests and the induction refutes is dropped (`tests/it/regcorr.rs`, a flop that loads 1 when 40 inputs are 1).
- The self-check of the runner (`SeqRefinement`) proves the final set again on the input with no search, and rebuilds the result as the input with the proved flops replaced (`SYN1103`).
- `synth.check` finds the relations again on the golden side (candidates by simulation again, the proof by the same induction). The flops of the lowered Word IR that the netlist lacks and that something reads are the only flops that may go, a class keeps a flop that the netlist has as its representative, and the induction proves the set before the golden side is compared with them substituted (`regcorr/check.rs`, note `SYN1104`); a flop that is not proved stays `SYN0530`. Nothing of the pass is trusted: candidates and proof are made again. The knob `synth.seq_sweep` off disables the step.

The check compares combinationally, with registers as cut points paired by name, so the golden side must be reduced with the very relations that the netlist was reduced with: another closed set (a register equal to a constant in one set and to another register in the other) gives a different function of the remaining registers and is `CHK0001` although both sets are sound. The check finds its relations again by simulation, so it may choose other ones than the pass did: `ff_reset_if_param` in flat mode gives `CHK0001` with the knob on, and cvfpu.full in flat mode leaves 5 flops unproved. That is why the knob is off by default. The condition for turning it on: the pass records the relations it applied by register name (a design extension, one set per step), and `synth.check` seeds its proof with them and proves them jointly with the hold claims; a test then has the two-stage case and the `ff_reset_if_param` flow with the knob on.

## Registers without a reset and the sign-off

A flop without a reset that is merged or made constant is justified by the Paired start rule: the specification bit keeps its free start and the implementation lost one of its starts. The external sign-off pairs registers by name only: the unpaired specification bit keeps its free start and its confirm check ends in `EQV0016`, although the rule allows two specification bits to share one flop. So for such flops the sign-off needs the pairs emitted; the pass does not emit them and this page does not decide it. The step output counts them (`seq.no_reset`, the removed flops with no asynchronous or synchronous control): 0 of the 561 on cvfpu.full flat and per module, and 0 on cv32e40p (all of its removed registers have a reset).

## Parallel and scale

Modules run in parallel (costed by node count). Inside a module the simulation runs 8 columns of 64 lanes in parallel and the induction runs one task per group of obligations cut by the cost of their cones (the cone size without sharing, at most 40000 gates a task), each with its own solver and child job; results are merged in task order, so the verdict does not depend on the thread count. The cut into tasks counts the gates an obligation adds to its task with sharing (obligations with common cones fall into one task and encode them once), where the paper partitions by structural support with attraction and repulsion terms [@mishchenko08, p. 3]; the packing, `TASK_COST` (40000 gates) and `TASK_OBLIGATIONS` (4096) are ours, and a design of many small tasks or of a few huge cones would change them. Every round of the induction encodes the cones of the open obligations again (the substitution changes), up to 64 rounds, so a long chain of dependent drops pays the encoding that many times; a retry of the class refinement proves only its new relations. A task holds one solver over its cones, so peak memory is the simulation tables (8 x nodes x 8 bytes) or threads times one task. The serial parts are the topological order of a module, the sort of the class keys of a simulation round, the cutting into tasks and the merge of verdicts, each one pass over the flops or gates of the module.

## Stopping rules

The papers give no pattern count. A simulation round is 8 steps of 8 x 64 lanes; the simulation stops after 3 rounds in a row in which neither the number of classes nor the number of constant candidates changed, or after 64 rounds (the work bound). The induction stops at a round that drops nothing, or at 64 rounds, where everything still open is dropped. Both numbers are ours, not the papers'; a candidate that survives a short simulation is proved before it is applied, so they cost candidates, never correctness.

## Evidence

`cargo xtask bench corpus synth --variant <v> --threads 8`, sky130, pass off (`--set synth.seq_sweep=false`) against on (the default when these runs were made), one run each on the same base, no record; the host load at the start of a run was 9 to 17, so wall and CPU times are noisy and counts are exact. Map is the netlist of `synth.map`; pins are its instance pins. Flat is `--set hier.mode=flat --set logic_opt.windows=true`.

| Variant, mode | Flops off / on | Map cells | Map area um2 | Pins | Proved constants, merged (no reset), refuted | Step cost (wall s, CPU s, MiB) | `synth.check` |
|---|---|---|---|---|---|---|---|
| cv32e40p, per module | 2133 / 2130 | 21979 / 21793 | 171723 / 171043 (-0.4 %) | 92557 / 91976 | 2, 4 (0), 85 | sweep 0.9, 1.0, 63 | ok |
| cv32e40p, flat | 2133 / 2129 | 22734 / 22687 | 167512 / 166914 (-0.4 %) | 86154 / 85627 | 0, 1 (0), 3038 | sweep_flat 1.5, 1.9, 56 | ok |
| cvfpu.full, per module | 6554 / 6243 (-4.8 %) | 199969 / 198564 | 1313243 / 1301118 (-0.9 %) | 850753 / 846389 | 0, 249 (0), 192 | sweep 2.9, 3.5, 150 | ok |
| cvfpu.full, flat | 6071 / 5259 after the sweeps | 175133 / 174233 | 1132411 / 1103872 | 653344 / 648873 | 62, 499 (0), 3073 | sweep_flat 7.5, 12.8, 483 | off: ok; on: `SYN0530` |

The results move by a few percent from node numbering alone, so only the cvfpu rows are larger than that. Most simulation candidates are refuted (cvfpu flat: 2106 candidates, 561 proved): 8 columns of 64 random lanes from the reset state do not reach the states that load a register. No removed register on these designs lacks a reset. cvfpu flat, sweep step: 12.8 s CPU in 7.5 s wall at 8 threads (parallel efficiency 21 %). In the flat on-run of cvfpu.full the check proves 805 of the 810 relations of the two stages on the golden side and then ends with `SYN0530` on a register of the divider, and the row figures after the step are the figures of the pass alone. The relations that the golden side does not find again depend on the form the pass saw after the first stage and after the hold step; the check does not yet see them.

## What would change this

Only flops are related, and one frame deep (k = 1): internal gates and k-step induction [@mishchenko08] would find more. A relation that crosses a clock or an asynchronous control is not taken. A partition of the induction by supports as in [@mishchenko08, p. 3] would replace the cost-packed groups if the groups stop sharing cones.
