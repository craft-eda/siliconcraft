---
title: Word IR optimisation
description: The passes that rewrite the Word IR before it is frozen and lowered, starting with value numbering, and how each is proved.
---

## Decision

`synth.elaborate` runs optimisation passes on the Word IR after the register controls and before it freezes `word.golden`. Each is a `Pass<WordSubject>` of the pass runner, in the crate of its IR (`sc-synth`), listed in the default pipeline of the command and named by the `pipeline` key of a flow step. The runner checks each result against its input by random-pattern simulation (`WordRefinement`, `synth.self_check`), and `sc equiv frontend` decides the same criterion against the RTL: every implementation choice of a free value (a `dontcare`, a division by zero, a `onehot_mux` whose select is not one-hot) is matched by some choice before the pass.

The passes keep the arithmetic mark. At Word level the mark of an op is its kind, width, operands, the array flag of a `onehot_mux` and the datapath region tag. A pass never drops one of them: it merges or rewrites only where the marks are equal, and it never adds or removes a `reg`, `latch`, `clock_gate` or `inst` (the self-check pairs those by name and position).

Today the stage has one pass, `value_numbering`.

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

## Proof of the rules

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
