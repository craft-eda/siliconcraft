---
title: Clock gating
description: How synth.clock_gate puts clock gates in front of registers that share an enable, how the result is checked, and which registers it leaves alone.
---

## Decision

`synth.clock_gate` runs on the Bit IR after `synth.logic_opt` and before `synth.map`. It puts one clock gate in front of every group of rising-edge flops that share a clock and an enable. The method is the one of the published clock gating of Yosys: the enable the RTL already has becomes the enable of a gate, and a group is every set of flops with the same clock and enable of at least `synth.clock_gate.min_width` bits [@yosys-clockgate]. Gates are shared in two ways. Groups whose enables are equal functions, written as different literals, share one gate (S1, by equal function). A group below the width whose enable implies the enable of a gated group of the same clock joins that gate and keeps its own enable (S2, by implication; `synth.clock_gate.implication`). Every equality and implication is proved by SAT, and the pass applies only a relation it proved. The step is off by default (`synth.clock_gate.enable`). The defaults (off, `min_width` 1, implication on, 1000 conflicts, 8 candidates) are proposed, not measured.

The step runs after the logic optimisation so that enables of equal function are already one literal in most cases. It runs on the Bit IR, where every register bit is a node with its clock and enable, and not on the Word IR, whose registers are vectors and whose state ops are paired by name with the golden copy.

## Method

- **Lowering keeps the enable.** With the knob on, `synth.lower` keeps every register enable on the Bit IR flop (a clock gate counts as a carrier of the enable), so the pass reads it as a literal and not as a multiplexer. A register that no gate takes keeps its enable, and `synth.map` builds it like any register with an enable: a pin when a flop has one, else a multiplexer in front of `d`. In `sky130_fd_sc_hd` no flop has an asynchronous reset and an enable, so such a register gets the multiplexer. That logic is built after `synth.logic_opt`, so the optimisation never sees it. This is the cost of the knob on the registers that no gate takes, and it applies whenever the knob is on, also without the step in the flow. `synth.lower` raises `SYN0130` for each module with the register bits whose enable no library flop carries, with the count and the first names.
- **RTL gates first.** The step takes the latches in clock-gate form (`c & latch(!c, en | te)`) as `ClockGate` nodes, with the function of the map (`take_clock_gates_with`). The registers behind an RTL gate then trace to a module input through it. The step raises none of the notes `SYN0419` to `SYN0422`: a latch it refuses stays a latch and is counted and named in the class `SYN1209`, and `synth.map` takes again, refuses the same latches and raises each note once. Flows without the step work as before.
- **Keys.** The clock of every flop is followed to a module input through clock gates, library gate cells and buffers. A flop bit is keyed by its module, the clock literal and edge, the chain of gates in front of it, the enable literal (a literal and its complement are two keys) and the synchronous reset when it wins over the enable. A reset that wins over the enable makes the gate enable `en | srst`: one OR node per such group, and the flop keeps its reset. Asynchronous set and reset do not need the clock and are not in the key.
- **Gates.** A key with at least `min_width` flop bits gets one `ClockGate` node, clocked by the clock behind it, with the key enable as its enable and the test enable tied to 0. The flops move behind it and drop their enable. A gate never spans two modules. The step chooses no cell: `synth.map` binds each gate to the smallest usable latch-based gate cell (`plan_gate`), as it binds the gates of the RTL. A library without such a cell gets one note and no change.
- **Equal enable functions (S1).** The enable literals of the groups of one family (module, clock, synchronous control) are simulated on 4 words of 64 patterns. A leaf pattern is a function of the seed, the node and the word, so the signatures are the same at any thread count. Groups with equal signatures are paired with the first of their class, and each pair is proved equal by SAT. A proved group merges into the first: one gate, and the flops of both move behind it. A pair that is refuted (the patterns met no difference) stays apart. A pair that is not decided within `synth.clock_gate.implication_conflicts` conflicts stays apart and is counted (`SYN1206`). The width test is made on the merged group, so two groups below the width can reach it together. A merge that does not reach the width is not applied.
- **Implied enables (S2).** With `synth.clock_gate.implication` on, each group below the width asks the first `synth.clock_gate.max_candidates` gated groups of its family whose signature contains its own (a necessary condition for the implication). It proves its enable implies theirs, one query per candidate, and joins the gate with the fewest ones in its signature among those proved, ties by group order. The flops move behind that gate and keep their own enable, so they load only when it holds. An implication that is not decided leaves the group ungated (`SYN1205`). A flop whose own enable is not the enable of its gate is the only case where a flop has both a gate and an enable.
- **Published reference points.** The group size of Yosys `clockgate` is a set of at least `-min_net_size` flip-flops [@yosys-clockgate], and its source gives the default 0 [@yosys-clockgate-src]. OpenROAD `cgt` gates for at least 10 corresponding registers [@openroad-cgt]. The knob default is 1.

## Proof

1. **Proof of a relation.** An equality or implication is a query on the cone of the two enables with every register and port free, the query of the hold prover. Each has a fresh solver and `synth.clock_gate.implication_conflicts` conflicts, so the answer depends on the query alone. A relation that is not proved is never applied.
2. **Self-check of the pass.** The pass records every take, every OR and every gate and move. `ClockGateRefinement` applies the record to a copy of the input and requires the copy to be the result (`content_eq` over all elements and nodes). It requires for each moved flop that the gate has no test enable, the gate clock is the old clock, and the enable along the new clock with the enable the flop keeps is the old enable. A difference fails the step and restores the input (`SYN1211`). The relations of a record are proved again from the Bit IR with a fresh solver within `sat.inproc_conflicts` conflicts, a budget of its own. An open answer is the warning `SYN1212` and a count, and keeps the result; a refutation fails the step.
3. **`synth.check`.** The comparison against the frozen Word IR reads a gated clock as an enable on the netlist side.
4. **Sign-off.** The external checker reads a library clock-gate cell as the model gate `clk & latch(en | te)` from the Liberty clock-gate pins of the cell, and traces the clock of the registers behind it through the gate ([Liberty cells](/design/equivalence-check/liberty-cells/)).

## Classes

Every flop and latch bit is in exactly one class. Notes are one per module and class, in module order.

| Class | Code | Meaning |
|---|---|---|
| gated in a group | `SYN1201` | A new gate shares the enable, as a literal or as an equal function. |
| joined an implied gate | `SYN1202` | The enable implies the gate enable; the flop keeps its own enable. |
| no enable | `SYN1203` | The enable is absent or constant. |
| below the width | `SYN1204` | The group has fewer than `min_width` bits. |
| implication not decided | `SYN1205` | The proof of an implication to a gated enable was not decided; the group stays ungated. |
| equality not decided | `SYN1206` | The proof of an equality was not decided; the groups stay apart. The note also counts the bits of these groups that have a gate. |
| falling edge | `SYN1207` | The clock is falling or inverted. |
| clock not traced | `SYN1208` | The clock does not reach a module input through gates and buffers. |
| latch | `SYN1209` | The pass gates flops only. |
| no library gate | `SYN1210` | No usable latch-based gate cell; one note per run. |

A second run of the step on its own output gates nothing for the flops that dropped their enable: they have a gate output as clock and no enable, so they are in the class "no enable". A flop that joined an implied gate keeps its enable, so a second run keys it again.

## Scale and parallel

The element rows are listed by row (`BitIr::seq_count`) and keyed in chunks of 4096 rows that run in parallel. The keyed flops are sorted by (module, key, node), a total order, so the output is the same at any thread count. Groups are cut at the changes of the key in parallel segments. The groups of one family are next to each other in that order, so a family is found by a binary search. Sharing is parallel by group, pair and task: signatures in chunks of 256 groups, the classes by a parallel sort on (family, signature, group), the equality proofs and the implication proofs by `try_map_costed` with the cone sizes computed in parallel, and the classes counted per group in chunks. Only a family with at least two groups is simulated. A small group scans the gated groups of its family for signature candidates, so a family with many small and many gated groups costs the product of the two in word compares, in parallel over the small groups. The take of the RTL gates is serial over the design: a scan of the nodes of every module for latches and one `BitIr::reads_of` over the latches found. It is the take that `synth.map` always ran, so the step adds no cost to a flow: the take of the map then finds no latch left that it can take, and scans for latches only. The serial parts of the pass itself are edit-sized: the merge of the proof answers (one step per proof or per joined group), the numbering of gates (one step per gated group), the node creation (one gate and at most one OR per group, serial because the Bit IR is one arena whose node IDs follow creation order) and one batched write of the moved flops. The arrays are sized by the registers of the pass, not by the nodes of the design. Memory is the threads times one chunk, plus one entry per keyed flop, one per group (with its 32-byte signature) and one record entry per moved flop, plus, for the sharing, the threads times the union cone of the enables of one signature chunk and the threads times the largest pair cone with one solver per proof. The self-check sizes the cones of the relations in parallel and runs one query per relation in parallel.

## What would change it

- The defaults of `enable`, `min_width`, `implication`, `implication_conflicts` and `max_candidates` change when replay power after clock tree synthesis, area and timing are measured on the designs of the benchmark set, with the run "knob on, nothing gated" against "knob off" for the cost of the enables that stay on flops.
- Searched gating conditions per register, proved by simulation and SAT, would find conditions the RTL does not write [@hurst-dac2008; @openroad-cgt].

## Extension points

| Extension | Where it goes |
|---|---|
| Gating by the OR of several enables, two-level gating | A new key before the group cut; the record and the self-check name each relation. |
| Searched conditions | A new source of enable literals; the record and the self-check stay. |
