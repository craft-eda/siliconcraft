---
title: sc-bit
description: The Bit IR, the bit-level circuit of synthesis.
---

Layer 1. It may use `sc-aiger`, `sc-db` and `sc-irtext`, its same-layer exceptions.

`sc-bit` owns the Bit IR, the bit-level circuit of synthesis (an XAG with complemented edges):

- the model,
- the checkpoint extension (value `BIT`),
- the verifier,
- the text form (printer and reader, on the `sc-irtext` toolkit),
- the conversion between AIGER graphs and modules, and the export and splice of optimisation jobs. Reading and writing AIGER 1.9 [@aiger11] is [sc-aiger](/crates/sc-aiger/).

It depends on `sc-aiger`, `sc-api`, `sc-core`, `sc-db`, `sc-irtext` and `serde_json`. Codes use the prefix `BIT`.

Design pages: [Bit IR](/design/frontend-and-synthesis/bit-ir/) and [extension sections](/design/platform/extension-sections/).
