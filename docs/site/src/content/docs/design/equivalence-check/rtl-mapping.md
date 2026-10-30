---
title: RTL mapping
description: How the equivalence check reads gold, and the construct table that says which slang AST kinds the mapping supports and which it refuses.
---

## How gold is read

Gold is the golden RTL, read by the pinned slang (version 12.1, built by `nix/slang.nix`) [@slang-docs]. The equivalence check runs the same pinned slang worker as the frontend, in its `--ast-json` mode. That mode writes slang's own serializer output of the elaborated design. The check never reads the exchange of the frontend, never uses Yosys RTLIL and never uses the Word IR: the exchange holds decisions of the frontend (folded constants, collapsed packed types, cut subtrees), and a mistake there would reach both sides of the comparison.

The rules of `sc-equiv-rtl` map the serializer output into the equivalence model. They are written from IEEE 1800-2023 and the gold rules of the semantics, not from the output of another tool.

## The inventory

The inventory is every AST kind of the pinned slang: the values of all `SLANG_ENUM` enums in the headers under `include/slang/ast/` (38 enums, 398 kinds in 12.1). It is not the list of the kinds that the frontend's emitter handles, because that list only holds what the frontend supports and so cannot say what the check is missing.

`cargo xtask equiv kinds` (needs `nix develop .#synth`) reads the headers of the slang store path named by the `slang` entry of `SC_EQUIV_TOOLS` and writes `crates/sc-equiv-rtl/data/slang-kinds.tsv` with the columns `enum`, `value` and `header`. `cargo xtask equiv kinds --check` fails if the file differs from the headers. The file is checked in, so CI needs no slang.

A test of `xtask` checks that every AST kind in the emitter list of the slang worker (`workers/slang/kinds.tsv`) is in the inventory. The system subroutine names and attribute names of that list are not AST enums and are skipped by name.

## The construct table

Every kind of the inventory has one row. `sc_equiv_rtl::constructs()` returns the rows as `sc_api::coverage::Construct` values: the context is the enum, the name is the value, and the support is `Supported` or `Error` (refused).

The table is the union of the `SUPPORTED` lists that the reader and the mapping modules export: `json` for the structural kinds the reader needs, and `map::expr`, `hier`, `proc_comb`, `proc_ff`, `proc_loop`, `subprog`, `iface`, `stream`, `array`, `init`, `tristate` and `cells`. A module lists only the kinds it maps, as `Supported` rows. The rules of the union:

- A kind of the inventory in no list is refused with `EQV0101`. The message names the enum and the value.
- A kind that is not in the inventory is `EQV0102`: the output comes from another slang, or the inventory is out of date.
- An entry of a list that is not in the inventory, that is not `Supported` or that is in two lists fails a test.

`sc_equiv_rtl::support(enum, value)` gives `Some(Supported)`, `Some(Error)` or `None` for a kind not in the inventory, and `check(enum, value)` gives the diagnostic.
