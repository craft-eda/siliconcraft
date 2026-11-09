---
title: Unread registers
description: How synth.remove_unread removes the registers that nothing reads from the Bit IR, how the pass is checked, and how synth.check accounts for the registers that are gone.
---

## Decision

`synth.remove_unread` runs on the Bit IR after `synth.lower` and before `synth.logic_opt`. It kills every flop, latch and clock gate that nothing reads, and the AND and XOR gates that feed only unread nodes, in one call of `BitIr::kill_nodes`.

- **What is read.** A node is read when an output port bit, an instance input, a cell input or a tri-state port node reaches it through the operands of gates and through the clock, enable, data, set and reset of registers that are themselves read. `BitIr::unread_nodes` marks from those roots with an explicit stack and lists the live gates and registers that stay unmarked. It is one pass over the live rows, linear in the size of the design. A register that only feeds itself, a chain of unread registers and a cycle of them are all unread. A clock gate is removed only when nothing reads its output, which includes the clocks of the registers that are kept.
- **Module boundary.** The pass is local to a module. An output port bit counts as read, and so does every instance input, whatever the callee does with it. A register that no parent reads through a port stays, and so does a register that feeds a callee input the callee ignores. Registers that are unread only across a module boundary stay; `synth.check` finds them (below).
- **Why the Bit IR.** The Word IR registers are vectors and a read of one bit reads the register; most unread registers in the corpus are unread bit by bit (`core_busy_q[3:1]`, 15 of 32 bits of `instr_rdata_alu_id_o`). On the Bit IR every bit is a node, a read is an edge, and the pass needs no bit-slicing. The Word IR comparison also has no key for a removed register (`SYN0003`).
- **Why before the logic optimisation.** `synth.check` recomputes the walk on the Bit IR that it lowers from the frozen Word IR, which is the Bit IR before any logic optimisation. A register that the pass removes there is one the check can show unread. A pass that ran after the optimisation could remove a register that the optimisation made unread and that the lowered Word IR still reads, and the check could not show it unobservable. Gates that nothing reads are removed at the same time, so the later passes see the smaller design.

## The pass runner

`RemoveUnread` is a `Pass<BitSubject>` of `run_pass`: the Bit IR is verified (`SYN0006`), the pass runs, the result is verified (`SYN0001`) and `BitRefinement` checks it.

The pass changes only which nodes are live; node IDs stay. So the refinement pairs the two sides by node ID. The nodes that are live before and dead after must be removable together from a copy of the input: `kill_nodes` scans every live slot and refuses when a row outside the set reads a node of the set (`SYN0603`). That scan does not share the marking of the pass, so a mark that missed a read, in a gate operand, a clock, an enable, a data, a set or a reset, makes the pass fail instead of producing a wrong Bit IR. The copy must also be equal to the result row for row (`content_eq`), so nothing else changed (`SYN0606`). The two sides must have the same number of nodes (`SYN0604`) and no node may be live again (`SYN0605`). Every cut point that remains then reads the same cone as before, and a removed node reaches no cut point.

## Report

`SYN0601` is a note for each module that lost register bits. The message and payload give the module, the register bits and the gates removed. Gates that nothing reads in a module that lost no register bit are removed without a note. The command output gives the modules that lost register bits, the totals and the register bits before and after; the metrics are `synth.remove_unread.registers_removed` and `gates_removed`.

## synth.check

`synth.check` pairs the registers of the Bit IR lowered from the frozen Word IR with the registers of the netlist by name, and a register that only one side has is `SYN0530`. The removed registers are on the Word IR side only.

The check recomputes the walk on the Bit IR lowered from the frozen Word IR, across the instance tree (`unread_nodes_across`), with the registers that the netlist keeps counted as read, and what they read stays. It is one backward walk from the output port bits of the top (the top of the netlist and every module that nothing instantiates) and from cell and tri-state pins. An instance input is not a root: the pin is read when the callee reads the matching input port bit, and an output port bit of a callee is read when an instance output node of it is read in any module. A loop through a child (parent register, child input, child register, child output, parent register) and a register that only an unread register of a child reads are therefore unread. Registers belong to modules, not to instances, so a callee node is read when any instance of it reads. Each node is marked once and an input node marks the pins of the instances of its module once, so the cost is linear in the rows of the value. The walk is serial: it is one worklist whose order the data decides, and it costs a small part of the lowering and the comparison, which run in parallel per module. A register that the netlist lacks and that is unread in that Bit IR is killed in the golden copy before the pairing, so its pins are not outputs of the comparison. The instance input pins that read a killed node and the output port bits of a callee that are driven by one go to the constant 0 in the golden copy and in the netlist (the pin or port of the same name): the callee does not depend on the input and nothing reads the output, and the callee outputs are compared as functions of its free inputs, so the netlist callee cannot depend on the pin either. A blanked output port is joined with no other port by the comparison of equal instance outputs, so a netlist parent that reads it differs from the Word IR parent and fails. Everything else is compared as before. The count is `unread_registers` in the command output. The kill is made for the whole design in one call; when it fails, it is made again for each module alone, so a module whose set cannot go together keeps its registers (they are `SYN0530`) and no other module is affected.

- **Why not skip the check or record the removal.** A record kept in the design, or a knob, would be a claim by the pass that the check has to trust. Here the claim is shown from the frozen Word IR alone, with the walk of `unread_nodes` and the scan of `kill_nodes`: if the netlist lacks a register that something reads, the register is not in the set, and it is `SYN0530` as before. A register that the netlist keeps is paired whether it is read or not, so a flow without `synth.remove_unread` checks as before.
- **What it cannot hide.** A removal is accepted only when nothing reads the register, so no output of the comparison depends on it. A wrong walk that called a read register unread cannot pass: `kill_nodes` fails on the golden copy and nothing is removed, so the register is `SYN0530`. A partial removal is refused the same way: when the netlist keeps an unread register that reads one it lacks, the set of that module cannot be removed together.

## Evidence

Measured on `ibex-small` with `cargo xtask bench synth-area --design ibex-small` (sky130 hd, typical corner), the whole flow with and without the step:

| | Without | With |
|---|---|---|
| Flip-flops | 2093 | 2037 |
| Cells | 17357 | 17148 |
| Area (um2) | 134871.85 | 133284.08 |

The 56 register bits are `ibex_prefetch_buffer` 4, `ibex_compressed_decoder` 13, `ibex_load_store_unit` 36 and `ibex_top` 3, with 41 gates that fed only them. The step alone, resumed from the lowered checkpoint (load, pass, self-check, save), takes 0.25 s to 0.4 s of wall clock. The netlist is byte-identical in two runs, placement is legal, and the sign-off proves 168 of 428 outputs with none different (the other outputs time out). `cdc-fifo-gray` has no unread register: 106 flip-flops before and after, 10 of 10 outputs proved, placement legal.

The 34 other flip-flops that a flat optimiser finds unread are unread only across a module boundary (output port bits of `ibex_if_stage` among them); they stay.

Tests in `crates/sc-bit/src/kill_tests.rs`, `crates/sc-synth/tests/it/sweep.rs`, `crates/sc-synth/tests/it/check.rs`, `crates/sc-app/tests/it/synth_remove_unread.rs` and `crates/sc-app/tests/it/synth_remove_unread_flow.rs`:

- removed: a dead register, a register read only by another unread register, a register read only through its own feedback, a cycle of two unread registers, an unread clock gate;
- kept: a register that drives an output port (also through another register), an instance input (a callee that reads it and one that ignores it), a tri-state enable or data pin, a cell input, the clock gate that clocks a kept register, and what the enable, asynchronous reset and synchronous reset of a kept flop read;
- the pass is deterministic, a second run changes nothing, and each of `SYN0603` to `SYN0606` has a pass that raises it, among them a pass that kills what a kept flop reads through a control pin;
- the whole flow (lower, remove, map, check) on a design with an unread register removes it, maps four flops fewer and passes `synth.check` with `unread_registers` 4;
- mutations: marking no output port as a root fails five tests of the pass; marking no instance input as a root fails the instance test; reading no enable, reset or set of a flop in the walk fails the control pin test; letting the rows of kept flops count as part of the set in `kill_nodes` fails the control pin test and the unit test of `kill_nodes`; pairing every unread register in `synth.check` as unpartnered fails the two tests that keep a register of the netlist; making the per-module retry do nothing fails the test with two modules.

## What would change this

A pass that removes the registers that are unread across a module boundary would use the walk of `synth.check`; the interface of the module would have to change with it. Sequential constant propagation and register merging find registers that are read but redundant; they are separate passes.
