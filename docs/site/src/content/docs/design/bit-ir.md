---
title: Bit IR
---

## Decision

The Bit IR (`sc_bit::BitIr`) is the bit-level circuit of synthesis. It is stored in a design as the extension `bit` (see Extension sections) and is strictly 2-state: there is no unknown and no high-impedance value inside a module.

**Logic.** A module holds an XAG: two-input AND and two-input XOR nodes over complemented edges. A literal is `node << 1 | complement` (`Lit`). Node 0 is the one constant-0 node and is in no module, so `Lit::FALSE` is 0 and `Lit::TRUE` is 1 and any module may use them. `and` stores its fanins sorted by literal. `xor` stores both fanins uncomplemented, sorted, and returns the complemented literal for an odd number of complements; an edit with `set_fanin` may store a complemented fanin, and the node then computes the XOR of its two literals. The builder does no hashing and no simplification, so the same AND twice is two nodes and a pass decides what to merge. IDs follow creation order and rows are never reused.

**Node limit.** A builder refuses to create node number `MAX_NODES = 2^31 - 1` or above (`BIT0002`), and the loader rejects a larger node count (`DB0106`). The largest literal is then `u32::MAX - 2`, so the absent value `NONE = u32::MAX` is never a real literal.

**Sequential elements.** `bit.dff` has a clock, data, an optional enable, an optional asynchronous set or reset and an optional synchronous set or reset. `bit.latch` has an enable and data. `bit.clock_gate` has a clock, an enable and a test enable. The polarity is the complement bit of the control literal: a complemented clock is the falling edge, and a complemented enable, set or reset is active low. In a `bit.dff` the priority is the asynchronous control, then the synchronous control, then the enable. The flags of an element record whether each control sets (bit 0 asynchronous, bit 1 synchronous) or resets. A sequential element is the only way to close a loop: `dff` takes a placeholder data literal and `set_seq_data` sets the real one.

**Multi-output cell nodes.** A full adder (inputs `a, b, cin`; outputs `sum, carry`), a half adder (`a, b`; `sum, carry`) and a 4:2 compressor (`a, b, c, d, cin`; `sum, carry, cout`) are cell nodes bound to a library cell. A cell makes one `cell_out` node per output pin, with consecutive IDs in pin order. The 4:2 compressor is two full adders: `(s1, cout) = FA(a, b, c)` and `(sum, carry) = FA(s1, d, cin)`. A wrong input count is `BIT0106`.

**Tri-state port nodes.** A tri-state output port is bound when it is made: `add_tri_output` stores the enable, the data and the library cell, and the port's driver is the tri-state port node, not a literal. Optimisation does not look inside it, and it is not an instance output.

**Instances.** An instance names a callee module and takes one literal per input port of the callee, in port order. It makes one `inst_out` node per output port of the callee. A callee that is missing, dead, the module itself, or has another input count is `BIT0107`.

**Region tags.** Nodes and cells carry the datapath region tag of the Word IR ops they come from. Only `clear_dp_region` and `merge_dp_region` change a tag; `Extension::retag` returns a copy edited with one of them, or nothing when no node or cell has the tag. A cell's output nodes carry the tag of the cell.

**Edits.** `set_fanin` changes one operand. `replace_uses(old, new)` rewrites every use of `old` to `new` and every use of `!old` to `!new`, except the operands of the node of `new` and the drivers of input ports. `kill_node` marks a node dead and refuses while a live row reads it (`BIT0001`); node 0 cannot be removed (`BIT0003`). The builder checks the local rules: a fanin to a dead node or to a node of another module (`BIT0101`). Whole-graph rules (cycles, widths of ports, instance shape after edits) belong to the verifier.

**Storage.** Each table is a set of columns, one checkpoint section each, under the names `bit.<table>.<column>`. Element codes are pinned by tables, never by enum order: node kind 0 const0, 1 input, 2 and, 3 xor, 4 dff, 5 latch, 6 clock_gate, 7 cell_out, 8 inst_out; port direction 0 in, 1 out, 2 tri_out; cell kind 1 full_adder, 2 half_adder, 3 compressor_4_2. The `fanin` column holds two literals for `and` and `xor`, `[port, 0]` for an input, `[element, 0]` for a sequential node, `[cell, pin]` for a cell output and `[instance, index]` for an instance output. A port's `driver` is the node literal of an input, the driving literal of an output, or the tri-state port node ID. The loader checks every code, every range and every reference, and never the semantic rules; it reads whole columns without allocating by a count from the file. Strings are one pool, `bit.strings.offsets` plus `bit.strings.bytes`, and the interner is rebuilt on load.

## Evidence

- Design spec section 4 (the Bit IR) and the XAG as a representation with cheap XOR, from Testa, Soeken, Amarù and De Micheli, "Reducing the multiplicative complexity in logic networks for cryptography and security applications", DAC 2019.
- The 4:2 compressor as two full adders: Parhami, "Computer Arithmetic: Algorithms and Hardware Designs", the chapter on multioperand addition.
- `crates/sc-bit/src/ir_tests.rs`: `codes_are_pinned`, `and_sorts_fanins`, `xor_pushes_complement`, `cell_outputs_are_contiguous`, `dff_spec_is_stored`, `node_limit_is_bit0002`, `tri_output_binds_cell`, `inst_checks_shape`, `kill_used_node_is_bit0001`, `replace_uses_rewrites_every_use`, and the property test `dp_region_tags_change_only_by_clear_or_merge` (256 cases).
- `crates/sc-bit/src/ext_tests.rs`: `bit_checkpoint_round_trip` (every node kind, a cell, an instance, a tri-state port, second write byte-identical), `bit_edit_shares_unchanged_chunks` (70 000 nodes: chunk 0 shared, chunk 1 not), `bit_load_rejects_bad_codes`, `bit_load_rejects_bad_references`, `bit_load_rejects_dp_region_out_of_range`, `bit_load_never_panics_on_damage`.

## Revisit when

- A library offers compressor cells with another pin order.
- A design needs tri-state ports below the top of an instantiated hierarchy.
