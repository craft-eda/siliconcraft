---
title: Word IR optimisation
description: The passes that rewrite the Word IR before it is frozen and lowered, starting with value numbering, and how each is proved.
---

## Decision

`synth.elaborate` runs optimisation passes on the Word IR after the register controls and before it freezes `word.golden`. Each is a `Pass<WordSubject>` of the pass runner, in the crate of its IR (`sc-synth`), listed in the default pipeline of the command and named by the `pipeline` key of a flow step. The runner checks each result against its input by random-pattern simulation (`WordRefinement`, `synth.self_check`), and `sc equiv frontend` decides the same criterion against the RTL: every implementation choice of a free value (a `dontcare`, a division by zero, a `onehot_mux` whose select is not one-hot) is matched by some choice before the pass.

The passes keep the arithmetic mark. At Word level the mark of an op is its kind, width, operands, the array flag of a `onehot_mux` and the datapath region tag. A pass never drops one of them: it merges or rewrites only where the marks are equal, and it never adds or removes a `reg`, `latch`, `clock_gate` or `inst` (the self-check pairs those by name and position).

Today the stage has three passes of its own, `value_numbering`, `canonicalise` and `narrow`, after `take_controls` and `share_comparators`. `value_numbering` and `canonicalise` have a switch, `synth.word.value_numbering` and `synth.word.canonicalise`: off, the pass is not in the default pipeline, so a run with and a run without it differ in that one pass, and a `pipeline` key that names a switched-off pass is `APP0120` (one that leaves out a switched-on pass is `APP0121`). `narrow` is always in the pipeline; its switch `synth.word.narrow` turns the facts off, and the pass then narrows only the dividends of guarded divisions.

## Value numbering

`value_numbering` (`sc-synth` `value_numbering.rs`, key and numbering in `sc-word` `numbering.rs`) makes equal values of a module one value: hash-based value numbering of a DAG [@cocke70; @click95], which is structural hashing in the circuit setting [@kuehlmann02]. A table maps the key of an op to the first value that had it. The operands of a key are the numbers of the values, so a duplicate of a duplicate is found in the same pass.

- **Key.** Kind, attribute words, result width, datapath region tag and operands. A constant is keyed by its bits, not by its place in the constant pool. The operands of `and`, `or`, `xor`, `add`, `mul` and of `icmp eq`/`ne` are sorted, and an `icmp` is keyed by the predicate with the smaller code of its mirror pair, so `ugt(a, b)` and `ult(b, a)` are one key (the same for `uge`, `sgt` and `sge`). Any other swap of operands is another value.
- **No key.** `input`, `output`, `reg`, `latch`, `clock_gate`, `inst`, `tristate` and `dontcare`. A port, a state element and an instance is one object, and each `dontcare` is its own free choice.
- **Marks.** The tag and the array flag are part of the key, so two ops merge only when their marks are equal and the survivor keeps them. An arithmetic op that merges is one op, and `synth.lower` makes one region record for it. The representative is the lowest value, whatever order the module was walked in.
- **Free values.** Ops that merge are the same function of the same operands, so the merged value has the free value that each of them had, now shared. That refines the module before the pass, and the golden lowering fixes the free values of equal ops the same way, so the lowered circuits of the two sides are equal.
- **Cycles.** The Word IR may hold a cycle of words that is no cycle of bits. A value on such a cycle, and every value that reads one, gets no number and merges with nothing (`numbering.cyclic`). The ops are numbered in a topological order of the keyed ops.
- **Modules.** The pass works inside one module. Equal values of two modules are two definitions; after `synth.lower` inlines them the Bit IR hash merges the literal-identical gates.
- **Trees.** A merged `add` that another `add` reads now has more than one reader, so the addend tree of its readers ends there. The pass merges anyway (area first) and counts these cases (`value_numbering.tree_cuts`).

Optimistic partitioning [@alpern88] is not used: it would merge registers, which `regcorr` proves with induction.

### Cost and parallelism

Each module is numbered on its own, in parallel, from a read-only view, costed by its op count (`try_map_costed`). The plans are applied one module after the other in module order: one `replace_uses_map` and one `kill_ops` for each module that has a duplicate. That part is serial and edit-sized; the numbering is the work. Memory is the plans in flight plus the tables of one module for each thread (dense, indexed by the rank of the value in the module). The result is the same at any thread count (`tests/it/value_numbering.rs`): the representative is the lowest ID and no output depends on the order of the table.

### Metrics

`synth.elaborate.value_numbering.numbered` (ops with a key), `merged` (ops removed), `cyclic` (ops with a key that got no number) and `tree_cuts`. The runner adds the op counts before and after (`synth.value_numbering.*`).

## Canonicalisation and folding

`canonicalise` (`sc-synth` `canonicalise.rs`; the rules and the graph in `sc-word` `fold.rs`) is peephole rewriting [@mckeeman65] in the form that MLIR and CIRCT's `comb` dialect give it [@circt-comb]: constants fold, identities drop an operand, bit moves become one slice or concat, selects with known or equal arms disappear, and every compare has one canonical predicate. Each rule is proved on its own, at each width, in the way of Alive [@lopes15].

The module is read into a dense graph with one node for each value. The combinational nodes are visited in a topological order, lowest op first, and each is rebuilt by one constructor: it folds an op whose operands are all constants with the reference evaluator (a result with a don't-care bit is never folded, so a division by zero stays), applies the first rule that matches, and otherwise interns the node in the table of `value_numbering`. A rule builds what it needs with the same constructor, so its operands and its result are already in normal form, and folding and merging of equal values are one fixed point. A second run changes nothing (`tests/it/canonicalise.rs`).

- **Rules.** Each has a name and a count (`synth.elaborate.canonicalise.rule.<name>`).
  - Constants: `const_fold`.
  - Identities: `and_zero`, `and_ones`, `and_self`, `and_not_self`, `or_ones`, `or_zero`, `or_self`, `or_not_self`, `xor_zero`, `xor_self`, `add_zero`, `sub_zero`, `sub_self`, `mul_one`, `mul_zero`, `shift_zero`, `double_not`, `double_neg`.
  - Bit moves: `slice_full`, `slice_of_slice`, `slice_of_concat`, `slice_of_zext`, `slice_of_sext`, `concat_flatten`, `concat_adjacent`, `zext_of_zext`, `replicate_one`.
  - Selects: `mux_const_select`, `mux_same`, `mux_bool`, `mux_not_bool`, `mux_not_select`, `mux_nested`, `onehot_const`, `dontcare_arm`.
  - Compares: the canonical predicates `pred_ne`, `pred_ugt`, `pred_uge`, `pred_ule`, `pred_sgt`, `pred_sge`, `pred_sle`; `cmp_self`, `ult_zero`, `zero_ult`, `ult_one`, `ones_ult`, `ult_ones`, `eq_zext`, `eq_concat`, `slt_zero`, `or_eq_ult`.
- **Canonical predicates.** Every unsigned order compare is `ult(x, y)` or its `not`, every signed one `slt(x, y)` or its `not`, and `ne` is `not eq`: `ugt(a, b)` is `ult(b, a)`, `uge(a, b)` is `not ult(a, b)`, `ule(a, b)` is `not ult(b, a)`. The compares of one operand pair are then one op and one `not`, and the lowering makes one carry chain for them. `or(eq(a, b), ult(a, b))` is `not ult(b, a)`. `sgt(x, 0)` is not the sign bit (it also needs `x != 0`), so only `slt(x, 0)` and `sge(x, 0)` read it.
- **Free values.** Every rule is an equality on the Word semantics but one: `dontcare_arm` makes `mux(s, d, b)` the value `b` when the `dontcare` `d` has no other reader, which resolves the free value. With another reader the free value is shared and the rule does not fire. A `onehot_mux` folds only when its select is a constant with exactly one bit set; a constant beside a variable bit may give a select that is not one-hot, which is a free value.
- **Marks.** A node with a datapath region tag, a `onehot_mux` that is the read of an array and every state, port and instance op are frozen: rules do not see through them, they are never rewritten, merged or killed, so no tag or array flag changes. No rule makes two arithmetic ops from one. An op that lost its last reader to a rewrite is killed with the ops only it read, but an op that had no reader before is left; `synth.elaborate.canonicalise.arith_removed` counts the arithmetic ops (`add`, `sub`, `mul`, `neg`, divisions, shifts, order compares) removed on balance, which makes the fold of an adder visible.
- **Order.** A plan adds its ops at the end of a module, after their readers. After the plans, each module that got an op is put in order: `WordIr::topological_order` (`sc-word` `order.rs`, read only) gives every combinational op before the ops that read it, a stable depth-first order over the operands, and `WordIr::reorder_module` kills the rows of its ops and adds them again in that order. Port rows stay (the verifier requires them: `WRD0120`), so an output port of that module comes before the moved ops and reads the new value. Registers, latches, clock gates and instances do not pull their operands, and they, the ports and every source keep their relative order, which the pairing of state by name and of instances by position relies on. The IDs of that module are new; names, marks, places, port indices, `inout` ports and attach lists are kept, and other modules are not touched. The orders are found in parallel, one task per module that got an op (`try_map_costed`), and the rows are rewritten in module order, which is serial and costs the size of the module; the result is the same at any thread count.
- **Cycles.** An op on a cycle of words, and every op that reads one, is not visited (`canonicalise.cyclic`).
- **Work.** The constructor counts its calls and stops applying rules past `64 * nodes + 4096` (`canonicalise.over_budget`), and rules nest at most 48 deep. Both bound work, never time.

### Cost and parallelism

Each module is read, folded and planned on its own, in parallel and costed by its op count (`try_map_costed`), from a read-only view. The plans (the ops to add, the values to replace, the ops to kill) are applied one module after the other in module order, which is serial and edit-sized. The visit inside a module is in topological order, which is inherently ordered; its work is the module. Peak memory is one graph per thread, so threads times the largest module, plus the plans. The result is the same at any thread count (`the_result_is_the_same_at_any_thread_count`, 1, 8 and 16 threads, printed text equal).

### Proof of the rules

Each rule has a positive case, a negative case where it must not fire, and a check of the marks, on a small module (`sc-synth` `tests/it/canonicalise.rs`). Every case runs at widths 1 to 4 and at 8 and 16. At widths 1 to 4 it is exhaustive with the reference evaluator, with each `dontcare` an input shared by its readers: for every input and every choice on the rewritten side, some choice on the original side gives the same outputs. At 8 and 16 the two modules are lowered with the free values as inputs and proved equal by SAT, the original side with the choice that the rule makes. The golden lowering is never the oracle, because it fixes each free value and would pass a rule that dropped its side condition. A mutation of each rule fails its test: switching off any one rule fails its positive test (53 of 53), and a dropped side condition fails its negative test (the reader count of `dontcare_arm`, the single set bit of `onehot_const`, the freeze of tagged ops, the adjacency of `concat_adjacent`, the operand pair of `or_eq_ult`, the extension kind of `eq_zext` and `zext_of_zext`, the bound of `ult_ones`, the operand of `sub_zero`, the straddle of `slice_of_zext`, the select of `mux_nested`, the ones of `and_ones`, and a wrong constant or polarity in `cmp_self` and `pred_uge`).

## Narrowing

`narrow` (`sc-synth` `narrow.rs`; the analysis in `sc-word` `facts/`, the rules in `fold/narrowing.rs`, the guards of divisions in `guards.rs`) finds, for every value of a module, the bits that are known, the range of its unsigned value and the bits that its readers need, and gives each op the width it needs. It is bitwidth analysis [@stephenson-bitwise-2000] with the known-zero and known-one bits of [@budiu00] and a backward analysis of the bits that a result needs [@mahlke01]. Every rule is derived from the table of the ops in `formats/word-text.md`, not copied from a compiler: a division by zero and a `onehot_mux` whose select is not one-hot are free values, a shift by the width or more gives 0 or the sign fill.

- **Facts.** Forward: the bits that are 0 and the bits that are 1 for every input and every choice of the free values, and for a value of at most 64 bits an interval `lo..=hi`, each made from the facts of the operands (`add`, `sub` and `neg` by the carry into each bit, `mul` by trailing zeros and the product of the ends, `divu` and `modu` only by a divisor that is not 0, the bitwise ops, the reductions, `icmp` by a known bit that differs or ranges that do not overlap, shifts by a constant amount or a range of amounts, `slice`, `concat`, `replicate`, the extensions, `mux`). A `onehot_mux` has facts only for a constant one-hot select. A `dontcare`, a port, a register, a latch, a clock gate, an instance output and a `tristate` have none. The known bits and the interval are made to agree after each op. Backward: the bits of a value that some reader needs, the union over its readers. The low `k` bits of `add`, `sub`, `neg`, `mul` and `shl` need the low `k` bits of the operands (a shift needs the whole amount); `shru` and `shrs` need the bits from the lowest bit that is read; `slice`, `concat`, `replicate` and the extensions move the mask; `and` and `or` skip the bits that a constant operand decides; a `mux` needs its select when it is read; compares, reductions and divisions read their operands whole; whatever a port, a register, a latch, a clock gate or an instance reads is read whole.
- **Where a known bit may be used.** A rule never uses a fact about a value to drop a bit of another operand that the same pass changes: a demanded rule reads the known bits of a constant, or of a value that is demanded whole (the select of a `mux`, a shift amount). Otherwise two operands that each leave out the bits the other decides could both change them.
- **Cycles.** A value on a word cycle, and every value that reads one, has no fact and its operands are read whole.
- **Rules.** Each has a name and a count (`synth.elaborate.narrow.rule.<name>`).
  - `known_const`: a value whose demanded bits are all known is the constant of its known ones.
  - `add_narrow`, `sub_narrow`, `mul_narrow`, `neg_narrow`, `shl_narrow`: with `k` the least of the highest demanded bit plus one and the highest bit that can be set plus one, the op is `zext(op_k(slice(a, 0, k), ...))`. The low `k` bits of these results depend on the low `k` bits of the operands only. A shift amount of `k` or more still gives 0: when the amount may be `k` or more it is `or(slice(b, 0, k), replicate(or_r(slice(b, k, W - k)), k))`, all ones when a high bit is set. The op keeps its kind, so an arithmetic op stays one, of the smaller width, and the sums of an addend tree get one width each (a `slice` of a `zext` is the operand, so the inner sum is still the direct operand of the outer one when the widths agree).
  - `icmp_prefix`: operands whose top bits are known and equal compare the rest; a signed compare becomes unsigned, because the sign is in the equal part.
  - `shift_amount`: an amount that is below `2^j` is `zext(slice(b, 0, j))`.
  - `div_dividend`, `guarded_dividend`: the dividend of a `divu` or `modu` is `zext(slice(d, 0, k))` when its range ends below `2^k` by its facts, or by the guards around the result of the division (the conditions of a one-bit `and` or `mux` on the private path of the result, as before: `guards.rs`). The lowering then builds a `k`-bit divider.
- **Why it is sound.** A node is replaced by a value that agrees with it on the bits that its readers need, and every reader of a replaced operand needs at most what the operand agrees on. The known bits and intervals are facts of the module before the pass, and the pass changes a value only on bits that no reader needs, or to the same value; the free values of the module before the pass are the free values after it (a division by zero stays one). The self-check of the runner (`WordRefinement`) and `sc equiv frontend` decide the same criterion as for the other Word passes.
- **Marks.** An op with a datapath region tag and the read of an array are frozen as in `canonicalise`: never changed. A narrowed op keeps its kind; no rule makes two arithmetic ops from one. New ops are built by the constructor of the graph, so they are in canonical form and merged with equal values; the module is put in topological order again after the plans, as `canonicalise` does.
- **Limits.** Registers and instance outputs are full range (a sequential range needs an inductive claim), and a fact that every instance of a module gives about an input port is not used (a module is analysed alone, a top as it is).

### Cost and parallelism

Each module is analysed and narrowed on its own, in parallel and costed by its op count (`try_map_costed`), from a read-only view. The masks are limb vectors sized by the value, the tables dense by the rank of the value in the module. The plans are applied one module after the other in module order, which is serial and edit-sized. The forward and the backward visit are in topological order, which is inherently ordered. Peak memory is one graph and its facts per thread. The result is the same at any thread count (`narrow_rules::the_result_is_the_same_at_any_thread_count`, 1, 8 and 16 threads).

### Proof of the rules

`tests/it/narrow_facts.rs` has a positive and a negative case for each rule of the analysis and `tests/it/narrow_rules.rs` for each narrowing. The oracle copies the module with every free value of the format page as an input shared by its readers (a `dontcare`, a division by zero as `mux(b == 0, free, div)`, a `onehot_mux` as `mux(one_hot(sel), onehot_mux, free)`). At widths 1 to 4 the reference evaluator runs every input and every choice of the free values: each known bit and each interval must hold, a demanded mask must leave every output unchanged when the undemanded bits are arbitrary (the value is replaced by `(v & D) | (x & !D)`), and a narrowed module must refine the one before (some choice before matches every choice after). At 8 and 16 bits the claims of the facts are outputs of a module that is proved equal to constants by SAT on the lowered circuits, and a narrowed module is proved equal to the one before, both with the free values as inputs. Every rule has a mutation (`FactRule` and `NarrowRule`: a carry in of 1, a wrong end of an interval, a fill with ones, offsets swapped, one bit too few, a signed compare left signed, a shift amount that is not saturated, a `dontcare` read as 0, and so on) that the oracle must reject at some width; a second run of the pass changes nothing.

## Proof of the value numbering rules

Each rule of the key has its own unit test on a small Word IR module (`sc-synth` `tests/it/value_numbering.rs`): a duplicate merges, commuted operands merge, a different tag, array flag, attribute, width or kind does not, the ops without a key never merge, and the survivor keeps the marks. Each test is exhaustive with the reference evaluator at widths 1 to 4, and proved by SAT on the lowered circuits at wider widths (8 and 16; `mul` at 8). The merge has no side condition, so the golden lowering is a valid oracle for it. A rule with a side condition needs the free values as inputs of the proof and is proved that way. A mutation of each rule (the tag dropped from the key, no operand sorting, no mirror, a `dontcare` or `tristate` with a key, the constant by its pool range, the attributes dropped, the highest value as representative, the width dropped) fails at least one test.

## Evidence

Paired runs of `bench corpus synth` (sky130, 8 threads) with the pass on and off in the same binary, one after the other on a loaded host (load average 30 to 130), so the times are not a result. Ops are the live ops of the non-library modules of the Word IR before and after the pass; cells and area are after `synth.map`.

| Variant | Ops before | Ops after | Merged | Cells off | Cells on | Area off (um2) | Area on (um2) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ibex.minimal` | 10013 | 5908 | 4105 | 12308 | 12154 | 112727 | 111406 |
| `cvfpu.fp32_fma` | 1052 | 815 | 237 | 5457 | 5457 | 33242 | 33242 |
| `serial_link.default` | 3466 | 2764 | 702 | 10350 | 10350 | 101386 | 101386 |
| `cv32e40p.default` | 11148 | 7511 | 3637 | 19733 | 19733 | 159870 | 159870 |

A fifth of the ops of a design, and four in ten for `ibex.minimal`, are duplicates that the frontend leaves (one `slice` or `const` for each read of a field). The Bit IR hash merges the literal-identical gates, so the cell count moves only where the duplicates were not literally equal bottom-up: `ibex.minimal` has 1.3 percent fewer cells and 1.2 percent less area, the others the same. No variant loses. `numbering.cyclic` and `tree_cuts` are 0 on all four. The 20 circuits of the EPFL suite (`--corpus epfl`) are bit-level and give the same LUT-6 counts and levels on and off.

### Canonicalisation

Paired runs of `bench corpus synth` (sky130, `--buffering off`), `canonicalise` on and off with `--set synth.word.canonicalise=false` in the same binary, one after the other on a loaded host (load average 50 to 70). The Word IR before the pass has the ops of the `off` row (the value numbering ran). Cells and area are after `synth.map`; AND nodes after `synth.lower` (inlined). `synth.check` proves every output in all eight runs.

| Variant | Ops off | Ops on | AND off | AND on | Cells off | Cells on | Area off (um2) | Area on (um2) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ibex.minimal` | 5908 | 5094 | 27387 | 27332 | 11870 | 11848 | 108140.0 | 107843.4 |
| `cvfpu.fp32_fma` | 815 | 722 | 8059 | 7982 | 5435 | 5453 | 33063.0 | 33103.0 |
| `serial_link.default` | 2764 | 2208 | 18850 | 18845 | 9638 | 9731 | 98099.1 | 98788.5 |
| `cv32e40p.default` | 7511 | 6860 | 49726 | 47664 | 18857 | 18712 | 154817.2 | 154031.5 |

The pass removes 8 to 20 percent of the Word ops and 0 to 4 percent of the AND nodes. Area is 0.3 percent lower on `ibex.minimal` and 0.5 percent on `cv32e40p.default`, 0.1 percent higher on `cvfpu.fp32_fma` and 0.7 percent higher on `serial_link.default` (1.0 percent more cells). The Bit lowerer folded most of what the rules fold, so the effect is in what it does not: the AND nodes of `cv32e40p.default` fall 4.1 percent. The 20 circuits of the EPFL suite (`--corpus epfl`) give the same LUT-6 counts and levels on and off (measured before the topological order was added).

`serial_link.default`, traced step by step (canonicalise on and off, ops in topological order):

| Step | Off | On |
| --- | ---: | ---: |
| AND nodes after `synth.lower` | 18850 | 18845 |
| datapath regions | 28 | 26 |
| `synth.logic_opt` input, AND | 17952 | 17949 |
| `synth.logic_opt` input, area (um2) | 66859 | 66848 |
| `synth.logic_opt` jobs, accepted | 30, 12 | 29, 15 |
| `synth.logic_opt` output, AND | 14115 | 14229 |
| `synth.logic_opt` output, area (um2) | 52722 | 53171 |
| cells after `synth.map` | 9638 | 9731 |

The input of the logic optimisation is 3 ANDs and 11 um2 smaller with the pass on, and its output is 114 ANDs and 449 um2 larger: the step that turns equal sizes into a loss is `synth.logic_opt` (the ABC window jobs), not the lowering or the map. Switching off one group of rules at a time (cells with the group off, on is 9731): the canonical predicates, the selects, the bit moves, the sum and xor identities and `or_eq_ult` change nothing; the compares against constants (`cmp_self`, `ult_*`, `eq_zext`, `eq_concat`, `slt_zero`) give 9760 and a logic optimisation output of 14136; the `and`/`or` identities 9683 and 14196. So three groups of rules that each only remove a handful of ANDs move the output of the logic optimisation by 40 to 115 ANDs in both directions. The order of the ops matters the same way: the same graph with the new ops appended at the end of the module (before the reordering) gave 9887 cells and in topological order 9731. With the pass off, putting the ops in topological order (and in the order of the operands reversed) changes nothing: 9638 in all three, because the frontend's order is already topological. The cause is the sensitivity of the window jobs of `synth.logic_opt` to small differences in the input; no tie order of a named pass has been found, which needs the result of each job (the per-job record) on both sides. No rule is frozen on this evidence: a rule that is wrong would change the function, and these change its structure by a few ANDs.

### Narrowing

Paired runs of `bench corpus synth` (sky130, `--buffering off`, 8 threads), the same binary one after the other on a loaded host (load average 12 to 50, so no time is a result), `synth.word.narrow` on and off (`--set synth.word.narrow=false`; off narrows only guarded divisions, as before). Ops are the Word IR ops after `synth.elaborate`; AND nodes are after `synth.lower` (inlined) and as the input of `synth.logic_opt` (after `synth.remove_unread`); cells and area are after `synth.map`. `synth.check` proves every output in all eight runs.

| Variant | Ops off | Ops on | AND lower off | AND lower on | AND opt input off / on | AND opt output off | AND opt output on | Cells off | Cells on | Area off (um2) | Area on (um2) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `ibex.minimal` | 5094 | 5093 | 27332 | 27323 | 21149 / 21149 | 14856 | 14856 | 11849 | 11849 | 107847.2 | 107847.2 |
| `cvfpu.fp32_fma` | 722 | 732 | 7982 | 7909 | 7613 / 7613 | 6875 | 6871 | 5454 | 5470 | 33106.8 | 33093.0 |
| `serial_link.default` | 2208 | 2173 | 18845 | 18811 | 17312 / 17312 | 13792 | 13855 | 9732 | 9882 | 98792.2 | 98793.5 |
| `cv32e40p.default` | 6860 | 6852 | 47664 | 47438 | 35808 / 35808 | 27119 | 27381 | 18713 | 18649 | 154035.2 | 154290.5 |

What the pass does on these (`synth.elaborate.narrow.*`): `ibex.minimal` 767 `known_const`, 6 `add_narrow`, 1 `sub_narrow`, 4 `mul_narrow`, 7 `icmp_prefix`, 288 result bits removed, 2 arithmetic ops removed; `cvfpu.fp32_fma` 30, 8, 4, 0 `mul`, 1 `neg_narrow`, 2 `shl_narrow`, 281 bits, no arithmetic op removed; `serial_link.default` 101, 20, 3, 0, 24 `icmp_prefix`, 696 bits, 25 arithmetic ops removed (compares and sums whose value is known); `cv32e40p.default` 314, 7, 3, 2, 80, 215 bits, 18 arithmetic ops removed. None of the four designs has a division narrowed (`div_dividend`, `guarded_dividend` count 0) or a shift amount narrowed (`shift_amount` 0: an amount in the RTL is already a zero extension). The 20 circuits of the EPFL suite (`--corpus epfl`) are bit-level and give the same ops, AND nodes and logic optimisation result on and off.

The area is the same on `ibex.minimal` and 0.04 percent lower on `cvfpu.fp32_fma`. `serial_link.default` has the same area (+1.3 um2) with 150 more cells (1.5 percent); `cv32e40p.default` has 64 fewer cells and 0.17 percent more area. The AND nodes of the lowered netlist fall by 0.03 to 0.5 percent, and the logic optimisation gets the same number of AND nodes in every variant, so the Word IR is smaller where the facts remove ops and the lowered logic is smaller before the sweep. Where the area moves, the cause is `synth.logic_opt`, not the narrowing:

- The map without `synth.logic_opt` (the flow without that step, cells / area after `synth.map`): `ibex.minimal` 14194 / 121930.7 both ways, `cv32e40p.default` 20059 / 177179.9 both ways, `serial_link.default` 10799 / 106343.2 off and 10798 / 106345.7 on, `cvfpu.fp32_fma` 5363 / 34752.1 off and 5361 / 34744.6 on. The narrowed Word IR gives the same netlist, to one cell, where the logic optimisation does not run; the input of the logic optimisation has the same number of AND nodes in all four.
- The result of the logic optimisation moves with the structure of its input. Switching off `canonicalise` or `value_numbering` (same function, other structure, narrowing off) moves the area of `cv32e40p.default` between 154035 and 154821 um2 (0.5 percent), the cells of `serial_link.default` between 9614 and 9882 and its area between 98103 and 98794 um2, and the area of `ibex.minimal` between 107847 and 108939 um2 (1.0 percent). The two losses above are inside that range: it is the sensitivity of the window jobs of the logic optimisation to small differences in the input (the same effect as in the table of `canonicalise`), and the narrowing changes the arithmetic regions that cut those jobs (`cv32e40p.default` 76 regions off, 73 on; `serial_link.default` 26 and 25).
- A sum that is the one operand of another sum takes the width of that sum (`narrow_k` in `narrowing.rs`, `an_inner_sum_keeps_the_width_of_its_tree`), not the width of its own known bits. Narrowing each sum alone was measured on `cvfpu.fp32_fma`: 0.2 percent more area before the logic optimisation, because the lowering takes an addend tree through an operand only at the width of its root, so the `zext` between two sums made the inner sum an adder of its own (one fused tree lost, another gained).

Cost, measured on a synthetic design of 48 modules and 6.5 million ops in which every op is narrowed (1.09 million rewrites, the largest module 0.5 million ops; 16 threads, load average 12 to 40): the analysis and plans take 5.1 s on one thread and 1.1 to 1.4 s on 8 and 16 threads (a speed-up of 4 to 4.6, limited by the largest module, whose visit is in order); applying the plans takes 5.5 to 7 s, of which 5.3 s is `WordIr::reorder_module`, which rewrites every row of a module that got an op. That serial part grows with the design and not with the edits, as for `canonicalise`; on the four designs above the pass visits 985 to 10116 nodes (`synth.elaborate.narrow.visited`) and rewrites 51 to 164 ops. A faster way to put a module in order again (or no new IDs) is a change to `order.rs`, not to the pass.

## What would change it

- A design with registers or ports whose ranges are known: sequential ranges as inductive claims, and the facts that every instance gives about an input port, with the change to the self-check that draws the inputs of a module under them.
- A measured loss on area or on the critical path that the merge causes through a longer addend tree: the rule that keeps a value out of the merge when an `add` reads it.
- A design where duplicates sit in different modules: a numbering across the instance tree, with the port facts of the whole view.
- A design whose duplicates are not literally equal but equal as functions: a SAT sweep of the Word IR (a later pass).

## Extension points

| Point | Today | Another strategy |
| --- | --- | --- |
| Key | structural, commuted operands sorted | equality up to rewriting (a later pass, with the canonical forms) |
| Scope | one module | the instance tree, with port facts |
| Representative | lowest value | the value of the shortest path to an output |
