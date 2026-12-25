---
title: sc-equiv-word
description: The Word IR side of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`, and it is the one crate of the group that uses `sc-word`.

`sc-equiv-word` reads the Word IR text with the text reader of `sc-word` (`read_text`) and maps the IR onto the equivalence model (`to_model`). The mapping and its semantics are this crate's own code. `to_model` returns the model only as a `Verified` value: it has run the verifier of the model, and a design that the verifier refuses is refused here with its diagnostics (not proved).

- Every case that the format page leaves free becomes a `Free` node: `undef`, a division or remainder by zero, a `onehot_mux` off one-hot (built from the bits of the select, linear in their number). A `tristate` is a model three-state driver. A register without a reset has no initial value. An asynchronous reset keeps its constant; a synchronous reset with a constant value is a `sync_rst`, any other one goes into the data input and the enable.
- An array is one signal of `N * W` bits, element 0 in the low bits. `array_get` is a tree on the low `ceil(log2 N)` bits of the index and gives a `Free` node for an index past the end; `array_inject` is a `mux` per element on a compare of the index with the element number, and an index past the end changes nothing. An index wider than the count is cut once and its upper bits are reduced to one flag, so the nodes grow with `N * W` and not with the width of the index. `freeze` and `bitcast` copy their operand: a `Free` node of the model is one value for all its readers, which is what `freeze` means.
- A `memory` is one register of `W` bits for each row (named `name[k][W-1:0]`), with the clock of its write ports; its value is the concatenation of the rows. Each write port changes each row by `(row & ~m) | (data & m)` in the order of their priority, so the higher port wins; `m` is the mask where the enable is 1 and the address is the row, and an address past the last row is no row. `read_port` is the `array_get` tree on the rows. A memory with no write port keeps its rows.
- Names of registers follow the name grammar of the format page. A name that does not parse gives the note `EQV0213` and the register keeps an internal name. An empty name, an item with an empty identifier, a name that does not name the bits of its register, a name that repeats a bit and a name that shares a bit with another name of the module are `WRD0121`. The same rules hold for latches and clock gates.
- The cycle rules of the format page, with the bit dependency table, are checked on the IR by this crate (`WRD0104`); it does not rely on the reader for them. An instance is summarised by classes of input bits that reach the same output bits, one node per class, and the sets of reached bits live only while a later node still reads them. The bounds are the reference ones for nodes (2^27) and summary words (2^26) and 2^27 edges; a graph over them is reported as a cycle.
- Only the modules that the top reaches are mapped. A library module becomes a cell instance, `InstTarget::Cell`. A latch becomes a model latch with a high enable.
- An `icmp` of one bit that gives its complement (`eq` with 0, `ne` with 1, the constant on either side) is a `not` of the model. The Word IR keeps the latch enable `clk == 1'b0` of a clock gate as a compare, and the clock rules of the model read a `not` of a clock. A bit of the Word IR is 0 or 1, so the two are one function for every bit. A compare that gives the bit itself stays a compare.
- The source scan lets the crate name only the listed paths of `sc-word` (the text reader, the IR data types and the codes), each directly after `sc_word::`; any other mention of the name, in code, a macro or an attribute, and a dependency that renames the crate, fail the scan. The text reader is called with a sink for the `dp_region` lines that keeps no database (`text::parse_with` and `text::Detached`), so the crate opens no database or transaction; no crate of the group may name `sc_db` at all.
- An op that does not have the shape the verifier of the Word IR guarantees (operand count, register flags, predicate) is `EQV0216`.
- The codes use EQV 0200 to EQV 0299: `EQV0212`, `EQV0213`, `EQV0214`, `EQV0215` and `EQV0216`. `to_model_with` takes the Liberty cells (`CellLib`) and maps an instance of a clock gate cell to a model clock gate.

It depends on `sc-equiv-model`, `sc-word` and `sc-api`.

Design page: [Equivalence](/design/equivalence-check/).
