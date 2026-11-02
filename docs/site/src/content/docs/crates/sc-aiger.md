---
title: sc-aiger
description: AIGER 1.9 reading and writing.
---

Layer 1. It may use `sc-api` only.

`sc-aiger` reads and writes AIGER 1.9 [@aiger11] in both forms:

- the model of an And-Inverter Graph (inputs, latches, outputs, bad states, constraints, justice and fairness items, symbols, comment),
- a strict reader that gives the first broken rule as a diagnostic with a span,
- a deterministic writer,
- the construct table and inventory of the generated AIGER coverage page.

It knows no Bit IR. `sc-bit` converts between an AIG and its modules and exports and splices optimisation jobs; the equivalence checker uses the model directly. Codes use the prefix `BIT`.

Design page: [Bit IR](/design/frontend-and-synthesis/bit-ir/).
