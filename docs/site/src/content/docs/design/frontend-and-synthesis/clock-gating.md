---
title: Clock gating
description: How synth.clock_gate puts clock gates in front of registers that share an enable, how the result is checked, and which registers it leaves alone.
---

## Decision

`synth.clock_gate` runs on the Bit IR after `synth.logic_opt` and before `synth.map`. It puts one clock gate in front of every group of rising-edge flops that share a clock and an enable literal. The method is the one of the published clock gating of Yosys: the enable the RTL already has becomes the enable of a gate, and a group is every set of flops with the same clock and enable of at least `synth.clock_gate.min_width` bits [@yosys-clockgate]. The step is off by default (`synth.clock_gate.enable`) until its gain is measured. The grouping is by equal enable literal only. Groups below the width stay as they are.

The step runs after the logic optimisation so that enables of equal function are already one literal in most cases. It runs on the Bit IR, where every register bit is a node with its clock and enable, and not on the Word IR, whose registers are vectors and whose state ops are paired by name with the golden copy.

## Method

- **Lowering keeps the enable.** With the knob on, `synth.lower` keeps every register enable on the Bit IR flop (a clock gate counts as a carrier of the enable), so the pass reads it as a literal and not as a multiplexer. A register that no gate takes keeps its enable, and `synth.map` builds it like any register with an enable: a pin when a flop has one, else a multiplexer in front of `d`. In `sky130_fd_sc_hd` no flop has an asynchronous reset and an enable, so such a register gets the multiplexer.
- **RTL gates first.** The step takes the latches in clock-gate form (`c & latch(!c, en | te)`) as `ClockGate` nodes, with the function of the map (`take_clock_gates_with`) and raises the notes `SYN0419` to `SYN0422` for the ones it leaves. The registers behind an RTL gate then trace to a module input through it. `synth.map` still takes gates, so flows without the step work; when the step has run, the map takes without raising those notes again (the design stores the record `clock_gate_run`).
- **Keys.** The clock of every flop is followed to a module input through clock gates, library gate cells and buffers. A flop bit is keyed by its module, the clock literal and edge, the chain of gates in front of it, the enable literal (a literal and its complement are two keys) and the synchronous reset when it wins over the enable. A reset that wins over the enable makes the gate enable `en | srst`: one OR node per such group, and the flop keeps its reset. Asynchronous set and reset do not need the clock and are not in the key.
- **Gates.** A key with at least `min_width` flop bits gets one `ClockGate` node, clocked by the clock behind it, with the key enable as its enable and the test enable tied to 0. The flops move behind it and drop their enable. A gate never spans two modules. The step chooses no cell: `synth.map` binds each gate to the smallest usable latch-based gate cell (`plan_gate`), as it binds the gates of the RTL. A library without such a cell gets one note and no change.
- **Published reference points.** The group size is 0 for Yosys `clockgate` [@yosys-clockgate] and 10 instances for OpenROAD `cgt` [@openroad-cgt]. The knob default is 1 until the measurement sets it.

## Proof

1. **Self-check of the pass.** The pass records every take, every OR and every gate and move. `ClockGateRefinement` applies the record to a copy of the input and requires the copy to be the result (`content_eq` over all elements and nodes). It requires for each moved flop that the gate has no test enable, the gate clock is the old clock, and the enable along the new clock with the enable the flop keeps is the old enable. A difference fails the step and restores the input (`SYN1211`). The relations of a record are proved again from the Bit IR with a fresh solver within `sat.inproc_conflicts` conflicts. An open answer is the warning `SYN1212` and a count, and keeps the result; a refutation fails the step.
2. **`synth.check`.** The comparison against the frozen Word IR reads a gated clock as an enable on the netlist side.
3. **Sign-off.** The external checker reads a gated clock as an enable of the register behind it.

## Classes

Every flop and latch bit is in exactly one class. Notes are one per module and class, in module order.

| Class | Code | Meaning |
|---|---|---|
| gated in a group | `SYN1201` | A new gate shares the enable literal. |
| no enable | `SYN1203` | The enable is absent or constant. |
| below the width | `SYN1204` | The group has fewer than `min_width` bits. |
| falling edge | `SYN1207` | The clock is falling or inverted. |
| clock not traced | `SYN1208` | The clock does not reach a module input through gates and buffers. |
| latch | `SYN1209` | The pass gates flops only. |
| no library gate | `SYN1210` | No usable latch-based gate cell; one note per run. |

A second run of the step on its own output gates nothing: the gated flops have a gate output as clock and no enable, so they are in the class "no enable".

## Scale and parallel

The element rows are listed by row (`BitIr::seq_count`) and keyed in chunks of 4096 rows that run in parallel. The keyed flops are sorted by (module, key, node), a total order, so the output is the same at any thread count. Groups are cut at the changes of the key and checked for width in parallel segments. The serial parts are edit-sized: the numbering of gates (one step per gated group), the node creation (one gate and at most one OR per group, serial because the Bit IR is one arena whose node IDs follow creation order) and one batched write of the moved flops. The arrays are sized by the registers of the pass, not by the nodes of the design. Memory is the threads times one chunk, plus one entry per keyed flop and one record entry per moved flop. The self-check sizes the cones of the relations in parallel and runs one query per relation in parallel.

## What would change it

- Gating by equal functions of different literals, by implied enables, and by the OR of several enables is not part of the step.
- Searched gating conditions per register, proved by simulation and SAT, would find conditions the RTL does not write [@hurst-dac2008; @openroad-cgt].
- The default of `enable` and `min_width` changes when replay power after clock tree synthesis, area and timing are measured on the designs of the benchmark set.
