---
title: Bit lowering
description: How the Word IR becomes the Bit IR, op by op, and what the lowering checks.
---

## Decision

`synth.lower` turns each module of the Word IR into a module of the Bit IR. The rules are local: an op becomes a fixed pattern of bit nodes, and a later pass cleans up. The result is checked against the reference evaluator before it is committed.

- **Modules and ports.** One Bit IR module for each live Word IR module that is not a library module, with the same name and one port per bit (`a[0]`, `a[1]`, ...). A module is lowered after the modules it instantiates, because an instance needs the ports of its callee; otherwise modules go in ID order.
- **Order inside a module.** The input ports first. Then the other ops, each after the ops it reads, the lowest op ID first among those that are ready. Then the data inputs of registers and latches, then the output ports. A register, latch, clock gate or instance can read a value that depends on its own result, for example two instances that read each other's registered outputs. When no op is ready, the lowest of these ops is lowered with a placeholder node for each value it still waits for, and the placeholder is replaced and removed when the value exists. A register and a latch do not wait for their data input at all. Only a loop through logic cannot be ordered (`SYN0107`), and the Word IR verifier refuses it first.
- **Constants and bit moves** make no node. `const` is the constants 0 and 1, `slice`, `concat` (first operand most significant), `replicate`, `zext` and `sext` rearrange literals.
- **`and`, `or`, `xor`** of any number of operands, and the reductions `and_r`, `or_r`, `xor_r`, are balanced trees: the list is cut in the middle, so the depth is the base-2 logarithm of the length, rounded up. `or` is an AND of complements. `not` is a complemented edge and makes no node.
- **Folding at construction.** A gate whose operands are a constant, equal or opposite makes no node (`a & 1`, `a & !a`, `a ^ a`, `a ^ 1`). Nothing else is simplified: the same gate twice is two nodes. Structural hashing and rewriting belong to the logic optimisation.
- **`mux`** is `(s & t) | (!s & f)` per bit: three AND nodes. **`onehot_mux`** is the AND-OR form: bit `k` is the OR over `i` of `sel[i] & d_i[k]`, a balanced tree. A select that is not one-hot is a don't-care in the Word IR, and the AND-OR value is the one the lowering gives it.
- **`dontcare`** takes 0, the value that costs the least; every candidate has the same cost, so the tie goes to 0. The note `SYN0102` is raised once for each module and counts the bits. The self-check compares care bits only, so it never holds the 0 against the evaluator.
- **Registers.** A `reg` is one `dff` per bit, named by the declared name of the bit (`sc_word::bit_names`): bit 1 of a register that holds `q[7:4]` is `q[5]`. The clock, enable, asynchronous reset and synchronous reset are the controls of the flop, in the priority the Word IR defines (asynchronous reset, synchronous reset, enable). A reset to a constant is a set or reset control, chosen per bit by the bit of the constant. A synchronous reset to a value that is not constant becomes a multiplexer in front of `d`, and the enable becomes `en | rst`, because the reset wins over the enable. The data input is set last. **`latch`** is one `latch` per bit and **`clock_gate`** one `clock_gate` element, named the same way.
- **Instances.** An instance of a module is an `inst` with one literal for each input bit of the callee, port by port, and one output literal for each output bit. An instance of a library module is a fixed cell on the library cell of the same name; each pin is named by its index in the master, and the instance name is the cell name. A library module that the loaded library does not match (no cell, no such pin, a port wider than one bit) is `SYN0108`.
- **Tri-state.** A `tristate` keeps the Bit IR value of its data, and its enable is noted on each bit through `concat`. A bit that reaches an output port becomes a tri-state port node bound to the enable, the data and the smallest usable cell with a three-state output; the other bits of that port are ordinary port bits. A module without a usable such cell is `SYN0103`. A `tristate` that feeds logic, a register, an instance or nothing is `SYN0105`: the Bit IR holds a tri-state driver only as a port node. A module with a tri-state port cannot be instantiated (`SYN0106`), because the Bit IR does not instantiate it.
- **Region tags.** Every node an op makes carries the datapath region tag of the op, including the elements and the cells.
- **Not lowered.** `add`, `sub`, `neg`, `mul`, the divide and remainder ops, `icmp` and the shifts are `SYN0101`. Arithmetic on full-adder and half-adder cell nodes, internal tri-state nets and the Booth and Wallace multipliers are not provided.

```mermaid
flowchart TD
  w["Word IR module"] --> in["Input ports"]
  in --> body["Ops in dependency order"]
  body --> late["Data of registers and latches"]
  late --> out["Output ports and tri-state ports"]
  out --> v["Bit IR verifier"]
  v --> sc["Self-check against the evaluator"]
  sc --> c["Commit"]
```

## The self-check

With `synth.self_check` on (the default), `sc_synth::lower::check::self_check` draws random values for the free values of each Word IR module: its inputs and the results of its registers, latches, clock gates and instances. It gives the same bits to the matching inputs of the cut of the Bit IR module (`sc_check::comb_cut`), evaluates the Word IR with `sc_word::Evaluator` and the Bit IR with `sc_check::simulate`, and compares every Word IR value with its literals on the care bits of the evaluator. `check.sim_words` words of 64 patterns are drawn for each module, from a seed that depends on the run seed and the module. A difference is `CHK0001`, which names `synth.lower`, the module, the value, the bit and the pattern.

The pairing of a value with its literals is the `ValueMap` that `lower` returns, so no key is needed and the in-place key `id_key` is not used. This is a check of our own work. Sign-off is the external checker.

## Evidence

- The rules above are checked against the evaluator. Tests in `crates/sc-synth/tests/lower.rs`: `logic_ops_match_eval` (2 to 5 operands), `reductions_are_balanced` (depth of 2, 5, 8, 9, 16 and 33 bits), `n_ary_trees_are_balanced`, `mux_chain_priority`, `onehot_mux_and_or` (a decoded select, and a select that is not one-hot), `reg_with_async_reset_and_enable`, `sync_reset_to_a_constant_and_to_a_value`, `seq_elements_are_named`, `latch_and_clock_gate_lowered`, `register_feedback_needs_no_placeholder`, `cross_coupled_instances_use_placeholders`, `library_cell_instance_is_fixed_cell` (`dlclkp_1` of `sky130_hd`), `tristate_port_binds_cell`, `internal_tristate_is_syn0105`, `region_tags_carried`, `unlowered_op_is_syn0101`, and `lower_is_deterministic` (one thread and eight threads give the same Bit IR, map and notes).
- The self-check can fail: `self_check_finds_a_wrong_lowering` breaks one AND node after lowering and expects `CHK0001` with the module, the op and the bit. Reversing the operand order of `concat`, using XOR in place of OR in `onehot_mux`, cutting the trees at the first element and swapping set and reset in the asynchronous controls each make tests fail.
- `crates/sc-app/tests/synth_lower.rs` runs the command: the contract row, the registered knobs, the Bit IR it commits and its counts, the errors that leave the epoch as it was, `SYN0005` when the self-check is off, and the work of the self-check set by `check.sim_words`.

## Revisit when

A design needs tri-state nets inside a module. A measurement shows that the three AND nodes of a `mux` or the structure of the trees cost more after optimisation than another lowering of the same op. The self-check becomes the bottleneck of a large design: the evaluator runs one pattern at a time, so a bit-parallel Word IR evaluator would remove it.
