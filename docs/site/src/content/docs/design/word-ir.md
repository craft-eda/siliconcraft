---
title: Word IR
---

## Decision

The Word IR is the word-level circuit of synthesis (`sc_word::WordIr`). It has modules, ops and values. A value is one result of an op and has a fixed width of 1 to `MAX_WIDTH` (2^24) bits. Hierarchy is kept: an `inst` op instantiates another module. There is no memory op, no 4-state value and no inout port.

**Structure.** `WModuleId`, `OpId`, `ValueId` and `StrId` are row indexes. IDs are allocated in creation order and never reused. A killed op keeps its row and its values. Operands live in one pool (`args.value`) and each op holds a `[start, count]` range of it, so an edit of one operand changes one entry. Results are consecutive `ValueId`s: an op with three results (an `inst` of a module with three outputs) gets three IDs in a row, all above the values of earlier ops. Ports are numbered per direction in creation order: input `i` is operand `i` of an `inst` and output `j` is its result `j`. An operand must be a value of the same module as its op (`WRD0103`). An `inst` takes the callee inputs in port order and returns the callee outputs in port order.

**Ops.** Op codes are pinned, not taken from enum order. Names are `word.<op>`.

| Code | Op | Operands | Result | Attribute |
|---|---|---|---|---|
| 1 | `input` | none | `iW` | name, port index |
| 2 | `output` | `x` | none | name, port index |
| 3 | `const` | none | `iW` | pool start, word count |
| 4 | `dontcare` | none | `iW` | none |
| 10 | `add` | 2 or more, all `iW` | `iW` | none |
| 11 to 16 | `sub`, `mul`, `divu`, `divs`, `modu`, `mods` | exactly 2, `iW` | `iW` | none |
| 17 | `neg` | `iW` | `iW` | none |
| 20 to 22 | `and`, `or`, `xor` | 2 or more, all `iW` | `iW` | none |
| 23 | `not` | `iW` | `iW` | none |
| 24 to 26 | `and_r`, `or_r`, `xor_r` | `iW` | `i1` | none |
| 30 | `icmp` | `a, b: iW` | `i1` | predicate 0 to 9: `eq ne ult ule ugt uge slt sle sgt sge` |
| 40 to 42 | `shl`, `shru`, `shrs` | `a, b: iW` | `iW` | none |
| 50 | `slice` | `iW` | `iR`, `low + R <= W` | `low` |
| 51 | `concat` | 2 or more, first is most significant | sum of widths | none |
| 52 | `replicate` | `iW` | `i(W*N)`, `N >= 1` | `N` |
| 53, 54 | `zext`, `sext` | `iW` | `iR`, `R > W` | none |
| 60 | `mux` | `sel: i1, t, f: iW` | `iW` | none |
| 61 | `onehot_mux` | `sel: iN, d0..d(N-1): iW`, `N >= 2` | `iW` | none |
| 70 | `tristate` | `en: i1, data: iW` | `iW` | none |
| 80 | `reg` | `clk: i1, d: iW`, then `en: i1` if flagged, then `rst: i1, rst_value: iW` if flagged | `iW` | flags |
| 81 | `latch` | `en: i1, d: iW` | `iW` | none |
| 82 | `clock_gate` | `clk, en, te: i1` | `i1` | none |
| 90 | `inst` | callee inputs in port order | callee outputs in port order | callee module, instance name |

The `reg` flags are bit 0 enable, bit 1 reset, bit 2 asynchronous reset. Bit 2 without bit 1, or any bit above 2, is `WRD0109`. The reset value of an asynchronous reset must be the result of a `const` op (`WRD0109`); a synchronous reset value may be any value of the data width.

**Semantics.** They follow the CIRCT `comb` and `seq` ops, except where stated here.

- Results wrap to the result width.
- `divu`, `divs`, `modu` and `mods` by zero give `dontcare`. `divs` truncates toward zero. `mods` takes the sign of the dividend. `divs` of the most negative value by -1 wraps.
- Shift amounts are unsigned. An amount at or above the width gives 0 for `shl` and `shru`, and the sign fill for `shrs`.
- `mux` picks `t` when `sel` is 1.
- `onehot_mux` gives `d_i` when exactly one bit `i` of `sel` is set. With zero, or two or more, bits set the value is a don't-care. Lowering uses the AND-OR value: the OR of `d_i` over the set bits `sel[i]`.
- `dontcare` may take any value. Lowering picks the lowest-cost value, ties to 0.
- `tristate` is `en ? data : dontcare` inside a module and a high-impedance driver at an output port.
- `reg` is rising-edge. Reset has priority over enable. A falling edge or an active-low control is a `not` on the operand. A register with no reset has an unknown initial value.
- `latch` is transparent while `en` is 1.
- `clock_gate` is `clk & latch(en | te)`, with the latch transparent while `clk` is 0. `te` is required: tie it to `const 0`.

**Builder.** `WordIr::add_op` checks the local rules of the table and fails without a change: `WRD0003` on a golden value (every edit method refuses a frozen copy), `WRD0103` for a missing or dead module, callee or operand, or an operand of another module, `WRD0002` for an op kind that does not fit the spec form, `WRD0102` for the operand count, `WRD0101` for widths (including width 0 and above `MAX_WIDTH`), `WRD0109` for attributes, `WRD0106` for an instance that does not match its callee. `Bits::from_u64` and `Bits::from_words` give `WRD0115` when a bit is set above the width. `set_arg` and `replace_uses` keep widths and the asynchronous reset rule. `kill_op` gives `WRD0001` while a live op reads a result, except the op itself.

**Storage.** A `WordIr` is an extension of the design (`word`) and its frozen copy `golden()` is another (`word.golden`). Both write the same 17 sections under their own prefix, as copy-on-write columns: operand pool, constant pool, module, op and value tables, and a string pool (`strings.offsets` and `strings.bytes`). The load checks codes, ranges and references and gives `DB0106` for a violation. Beyond codes and ranges it checks the shape that later calls rely on: one result for every op except `output` (none) and `inst` (any), one operand for `output`, a known `icmp` predicate, and the constant pool range. It never checks the semantic rules; that is the verifier. The derived string index and port lists are shared by clones. A reader never allocates by a count from the file.

**Region tags.** Each op has a datapath region tag (`ops.dp_region`). No method changes a tag except `clear_dp_region` and `merge_dp_region`, which are what `Extension::retag` calls for a working value. A golden value keeps its tags. A tag is checked against the row count of the core region table on load (`DB0106`); a dissolved region is allowed.

## Evidence

- Spec section 3 of the M2 synthesis design.
- CIRCT `Combinational.td`, `SeqOps.td` and the Comb dialect rationale at commit `59b984a55383732e1b15eb5924c66b306574b21c`: op semantics, signedness on the ops, `onehot` selects and clock gates.
- Tests in `crates/sc-word/src`: `op_codes_are_pinned`, `add_op_checks_local_rules`, `reg_checks`, `async_reset_value_not_const_is_wrd0109`, `reset_flag_bits_not_valid_is_wrd0109`, `results_follow_op_order`, `kill_used_op_is_wrd0001`, `replace_uses_counts`, `dp_region_tags_change_only_by_clear_or_merge` (256 cases), `word_checkpoint_round_trip` (second write byte-identical), `word_edit_shares_unchanged_chunks` (70 000 ops, one operand changed: the chunks before it are shared), `word_load_rejects_bad_codes`, `word_load_rejects_dp_region_out_of_range`, `retag_changes_working_not_golden`, `word_sections_match_def`.

## Revisit when

- Before the first optimisation pass: add `kill_ops(&[OpId])` (one sweep that also removes dead cycles), a pass-local `Users` index (`kill_op` and `replace_uses` scan every op today) and `ops_by_module()` (`ops_of` scans every op today).
- A design needs inout ports, memory nodes or a value wider than `MAX_WIDTH`.
