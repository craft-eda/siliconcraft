---
title: sc-equiv-rtl
description: The RTL side of the equivalence checker, with the slang AST reader and the own mapping.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`.

`sc-equiv-rtl` holds the module stubs for the slang AST JSON reader, the driver of the pinned slang binary, the mapping rules (one module per area under `map/`) and the construct table. Every mapping module exports `SUPPORTED`; `constructs()` and `support()` read their union. The codes use EQV 0100 to EQV 0199.

It depends on `sc-equiv-model` and `sc-api`.

Design page: [Equivalence](/design/equivalence-check/).
