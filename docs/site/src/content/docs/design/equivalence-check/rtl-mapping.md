---
title: RTL mapping
description: The inventory of the slang kinds that the equivalence check can meet in gold, and the construct table that says which the RTL mapping supports and which it refuses.
---

## The inventory

The inventory lists every enumerated value of the pinned slang (version 12.1, built by `nix/slang.nix`) that the AST serializer can write [@slang-docs]. It is not the list of the kinds that the frontend's emitter handles, because that list only holds what the frontend supports and so cannot say what the check is missing. It is read from the package root of the pinned slang, which the tool manifest names (`root`):

- Every `SLANG_ENUM` and `SLANG_ENUM_SIZED` enum, and every `enum class` (also nested ones and the `SLANG_BITMASK` flag types), in the headers under `include/slang/ast/`, `include/slang/numeric/` and `include/slang/analysis/`. This covers the kinds of symbols, expressions, statements and timing controls, the operators, the flag types such as `VariableFlags` and `InstanceFlags`, and the enums outside `ast/` that the AST uses, such as `TimeUnit`, `LiteralBase` and `DriverKind`.
- The enum `KnownSystemName` of `include/slang/parsing/KnownSystemName.h`, which lists the system subroutines that slang knows.
- The system subroutine names (`SystemSubroutine`, written `$name`). The headers do not list them: they are string literals of the library. They are read from the object file `KnownSystemName.cpp.o` inside `lib/libsvlang.a`, as every literal that is `$` followed by identifier characters. A method such as `randomize` has no `$` and is listed only by its `KnownSystemName` value.

`cargo xtask equiv kinds` (needs `nix develop .#synth`) writes `crates/sc-equiv-rtl/data/slang-kinds.tsv` with the columns `enum`, `value` and `header`. The first line of the file records the slang commit, and a test requires it to equal the commit pinned in `nix/slang.nix`. `cargo xtask equiv kinds --check` fails if the file differs from what the pinned slang gives; the nightly job runs it. The file is checked in, so CI needs no slang.

A test of `xtask` checks that every kind in the emitter list of the slang worker (`workers/slang/kinds.tsv`) is in the inventory. The attribute names of that list are not slang enums and are skipped by name.

## The construct table

Every kind of the inventory has one row. `sc_equiv_rtl::constructs()` returns the rows as `sc_api::coverage::Construct` values: the context is the enum, the name is the value, and the support is `Supported`, `Ignored` or `Error` (refused).

The table is the union of the `SUPPORTED` lists that the reader and the mapping modules export: `json` for the structural kinds the reader needs, and `map::expr`, `hier`, `proc_comb`, `proc_ff`, `proc_loop`, `subprog`, `iface`, `stream`, `array`, `init`, `tristate` and `cells`. A module lists only the kinds it maps, as `Supported` rows, or as `Ignored` rows for a kind that is read and dropped. The rules of the union:

- A kind of the inventory in no list is refused with `EQV0101`. The message names the enum and the value. This includes every system subroutine that no module lists.
- A kind that is not in the inventory is `EQV0102`: the input comes from another slang, or the inventory is out of date.
- An entry of a list that is not in the inventory, that is neither `Supported` nor `Ignored`, or that is in two lists fails a test.

`sc_equiv_rtl::support(enum, value)` gives the support of the kind, `Some(Error)` for a refused kind, or `None` for a kind not in the inventory, and `check(enum, value)` gives the diagnostic.
