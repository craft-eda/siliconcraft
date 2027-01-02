---
title: craft-bit
description: The Bit IR, the bit-level circuit of synthesis.
---

Layer 1. It may use `craft-aiger`, `craft-db` and `craft-irtext`, its same-layer exceptions.

`craft-bit` owns the Bit IR, the bit-level circuit of synthesis (an XAG with complemented edges):

- the model,
- the checkpoint extension (value `BIT`),
- the verifier,
- the text form (printer and reader, on the `craft-irtext` toolkit),
- the conversion between AIGER graphs and modules, and the export of optimisation jobs. Reading and writing AIGER 1.9 [@aiger11] is [craft-aiger](/crates/craft-aiger/).

It depends on `craft-aiger`, `craft-api`, `craft-core`, `craft-db`, `craft-irtext` and `serde_json`. Codes use the prefix `BIT`.

Design pages: [Bit IR](/design/frontend-and-synthesis/bit-ir/) and [extension sections](/design/platform/extension-sections/).
