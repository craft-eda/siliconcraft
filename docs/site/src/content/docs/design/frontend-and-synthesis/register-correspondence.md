---
title: Register correspondence
description: How synth.remove_unread finds flops that stay at one constant and flops that stay equal to or the complement of another flop, by simulation and induction, how a flop without a reset is treated, and how synth.check proves the result again.
---

## Decision

`synth.remove_unread` runs the register correspondence after the hold step and before the removal of unread nodes, in every module that is no keep boundary, and on the one body after `synth.inline` (the step `sweep_flat`). The knob `synth.seq_sweep` (default on) switches it off, in the pass and in `synth.check`.

The method is signal correspondence restricted to flops [@vaneijk00; @mishchenko08]:

1. **Candidates by simulation.** Random sequential simulation with free inputs partitions the flops into classes; a flop is normalised by its value at a reference point so that a flop and its complement fall into one class [@vaneijk00, p. 818]. A flop that never leaves its reference value is a constant candidate. Flops merge only when they have the same clock literal and the same asynchronous control literal.
2. **Proof by induction.** All candidate relations are assumed in the current state and proved for the next state, with the registers replaced by their representative or constant (speculative reduction [@mishchenko08, p. 2]); a candidate that is refuted or not decided within `sat.inproc_conflicts` conflicts is dropped and the proof runs again until a round drops nothing [@vaneijk00, p. 816]. The set that is applied is always one that a whole round proved.
3. **Application.** A proved flop is replaced by its constant, or by the representative (or its complement). It is then unread and `RemoveUnread` takes it and its logic.

## Start state and x

The design page [Semantics](/design/equivalence-check/semantics/) states the rule for a register without an initial value: it starts at its own arbitrary 0 or 1 on both sides, and the claim is that for every start of the implementation some start of gold has equal outputs (rules "Free start" and "Paired start"); the implementation may take either value where gold has an x (section "Values" and the deviation "x reaches a two-state conversion"). From that:

- A flop that provably never changes after its start may be replaced by a constant of the tool's choice: the implementation loses starts, and each start it keeps is a start of the input. The same holds for a flop that is a constant after its first load.
- Two flops without a reset that provably stay equal once equal may be merged, and a flop with a reset and one without may be merged with the reset one kept.
- So the proof has no base case. The relations only have to hold in some start state, and a closed set has one: a class has one value and a constant class one constant. Simulation starts a flop at its set or reset value, else at 0, and takes the reference point one step later; the start state itself is never sampled.

A case that the pages do not settle is not taken: a latch, a clock gate, a cell output or an instance output is a free source in every step and is never a candidate, and flops on different clock literals or different asynchronous control literals never merge.

## Relation to the hold pass

The hold pass (`synth.hold_constants`, [Unread registers](/design/frontend-and-synthesis/unread-registers/)) stays and runs first. What it finds in one module (a flop that holds its reset value) is a constant that is closed under the step, so this pass finds it too and also the flops without a reset and the equal and opposite flops. The hold pass keeps what this one does not do: the facts that cross module boundaries (a port that every parent ties to a constant) and the reset facts that give the value a flop starts at. Registers it replaced are unread and are no candidates here.

## Soundness and the check

- Nothing is applied without a proof in the pass. A candidate that simulation suggests and the induction refutes is dropped (`tests/it/regcorr.rs`, a flop that loads 1 when 40 inputs are 1).
- The self-check of the runner (`SeqRefinement`) proves the final set again on the input with no search, and rebuilds the result as the input with the proved flops replaced (`SYN1103`).
- `synth.check` finds the relations again on the golden side. The flops of the lowered Word IR that the netlist lacks and that something reads are the only flops that may go, a class keeps a flop that the netlist has as its representative, and the induction proves the set before the golden side is compared with them substituted (`regcorr/check.rs`, note `SYN1104`); a flop that is not proved stays `SYN0530`. Nothing of the pass is trusted: candidates and proof are made again. The knob `synth.seq_sweep` off disables the step.

## Parallel and scale

Modules run in parallel (costed by node count). Inside a module the simulation runs 8 columns of 64 lanes in parallel and the induction runs one task per group of obligations cut by the cost of their cones (the cone size without sharing, at most 40000 gates a task), each with its own solver and child job; results are merged in task order, so the verdict does not depend on the thread count. A task holds one solver over its cones, so peak memory is the simulation tables (8 x nodes x 8 bytes) or threads times one task. The serial parts are the topological order of a module, the sort of the class keys of a simulation round, the cutting into tasks and the merge of verdicts, each one pass over the flops or gates of the module.

## Stopping rules

The papers give no pattern count. A simulation round is 8 steps of 8 x 64 lanes; the simulation stops after 3 rounds in a row in which neither the number of classes nor the number of constant candidates changed, or after 64 rounds (the work bound). The induction stops at a round that drops nothing, or at 64 rounds, where everything still open is dropped. Both numbers are ours, not the papers'; a candidate that survives a short simulation is proved before it is applied, so they cost candidates, never correctness.

## Evidence

`cargo xtask bench corpus synth --variant <v> --threads 8`, sky130, pass off (`--set synth.seq_sweep=false`) against on, one run each on the same base, no record; the host was loaded by other jobs (load 15 to 50), so wall and CPU times are noisy and counts are exact. Map is the netlist of `synth.map`; pins are its instance pins.

| Variant, mode | Flops off / on | Map cells off / on | Map area um2 off / on | Pins off / on | Proved constants, merged, refuted | Step cost (wall s, CPU s, MiB) |
|---|---|---|---|---|---|---|
| cv32e40p.default, per module | 2133 / 2130 | 22799 / 22584 | 171731 / 171043 (-0.4 %) | 93383 / 92762 | 2, 4, 56 | sweep 0.9, 1.0, 62 |
| cv32e40p.default, flat | 2133 / 2129 | 23578 / 23430 | 167533 / 166926 (-0.4 %) | 86983 / 86369 | 0, 1, 1648 | sweep_flat 1.7, 4.2, 73 |
| cvfpu.full, per module | 6554 / 6239 (-4.8 %) | 202975 / 201513 | 1313192 / 1300905 (-0.9 %) | 853687 / 849101 | 0, 250, 164 | sweep 2.7, 3.3, 150 |
| cvfpu.full, flat | 6071 / 5260 (-13 %) | 178646 / 176370 | 1132367 / 1105195 (-2.4 %) | 656820 / 648772 | 62, 494, 2042 | sweep_flat 4.8, 16.5, 504 |

The results move by a few percent from node numbering alone, so only the cvfpu rows are larger than that. Most simulation candidates are refuted (cvfpu flat: 2087 candidates, 556 proved): 8 columns of 64 random lanes from the reset state do not reach the states that load a register. cvfpu flat, sweep step: 16.5 s CPU in 4.8 s wall at 8 threads (parallel efficiency 43 %). For `synth.check` under `hier.mode = flat` on cvfpu.full the step leaves a register that the netlist lacks unproved: the check ends with `SYN0530` on a register of the divider.

## What would change this

Only flops are related, and one frame deep (k = 1): internal gates and k-step induction [@mishchenko08] would find more. A relation that crosses a clock or an asynchronous control is not taken. A partition of the induction by supports as in [@mishchenko08, p. 3] would replace the cost-packed groups if the groups stop sharing cones.
