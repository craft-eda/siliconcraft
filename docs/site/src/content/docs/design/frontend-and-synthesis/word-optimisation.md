---
title: Word IR optimisation
description: The passes that rewrite the Word IR before it is frozen and lowered, starting with value numbering, and how each is proved.
---

## Decision

`synth.elaborate` runs optimisation passes on the Word IR after the register controls and before it freezes `word.golden`. Each is a `Pass<WordSubject>` of the pass runner, in the crate of its IR (`sc-synth`), listed in the default pipeline of the command and named by the `pipeline` key of a flow step. The runner checks each result against its input by random-pattern simulation (`WordRefinement`, `synth.self_check`), and `sc equiv frontend` decides the same criterion against the RTL: every implementation choice of a free value (a `dontcare`, a division by zero, a `onehot_mux` whose select is not one-hot) is matched by some choice before the pass.

The passes keep the arithmetic mark. At Word level the mark of an op is its kind, width, operands, the array flag of a `onehot_mux` and the datapath region tag. A pass never drops one of them: it merges or rewrites only where the marks are equal, and it never adds or removes a `reg`, `latch`, `clock_gate` or `inst` (the self-check pairs those by name and position).

Today the stage has two passes of its own, `value_numbering` and `canonicalise`, after `take_controls`, `narrow_divisions` and `share_comparators`. Each of the two has a switch, `synth.word.value_numbering` and `synth.word.canonicalise`: off, the pass is not in the default pipeline, so a run with and a run without it differ in that one pass, and a `pipeline` key that names a switched-off pass is `APP0120` (one that leaves out a switched-on pass is `APP0121`).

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

## What would change it

- A measured loss on area or on the critical path that the merge causes through a longer addend tree: the rule that keeps a value out of the merge when an `add` reads it.
- A design where duplicates sit in different modules: a numbering across the instance tree, with the port facts of the whole view.
- A design whose duplicates are not literally equal but equal as functions: a SAT sweep of the Word IR (a later pass).

## Extension points

| Point | Today | Another strategy |
| --- | --- | --- |
| Key | structural, commuted operands sorted | equality up to rewriting (a later pass, with the canonical forms) |
| Scope | one module | the instance tree, with port facts |
| Representative | lowest value | the value of the shortest path to an output |
