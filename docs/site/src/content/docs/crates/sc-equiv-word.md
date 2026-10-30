---
title: sc-equiv-word
description: The Word IR side of the equivalence checker, with an own reader of the text form.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`.

`sc-equiv-word` holds an own reader of the Word IR text form, written from the format page only, and the mapping into the equivalence model.

- `parse` reads the canonical text into its own tree (`ast`) and checks the rules that the page puts on a parsed text: definitions and uses of values, operand counts, widths, regions, ports, instances and the absence of recursion. The combinational cycle rule and the grammar of register names belong to the mapping. `print` writes the canonical text of a tree, for round trips.
- The reader takes the canonical form only. Any other spacing, blank line, leading zero, upper-case hex digit or missing final newline is `EQV0202`. Input is capped at 2^26 bytes and 2^22 words of constants (`EQV0207`). No allocation depends on a count in the text, and no input panics.
- `CONSTRUCTS` and `INVENTORY_PATH` give one row per id of the construct table of the page, with its support. Constructs outside the one-clock subset (`tristate`, state outside the single clock rule) are parsed and kept, never dropped.
- Feature `testing` holds `fuzz_one`.
- The codes use EQV 0200 to EQV 0299.

It depends on `sc-equiv-model` and `sc-api`. It never sees the types of the Word IR crate.

Design page: [Equivalence](/design/equivalence-check/).
