---
title: sc-bit
description: The Bit IR, the bit-level circuit of synthesis.
---

Layer 1. It may use `sc-db` and `sc-irtext`, its same-layer exceptions.

`sc-bit` owns the Bit IR, the bit-level circuit of synthesis (an XAG with complemented edges):

- the model,
- the checkpoint extension (value `BIT`),
- the verifier,
- the text form (printer and reader, on the `sc-irtext` toolkit),
- AIGER 1.9 [@aiger11] reading, writing and conversion.

It depends on `sc-api`, `sc-core`, `sc-db`, `sc-irtext` and `serde_json`. Codes use the prefix `BIT`.

Design pages: [Bit IR](/design/frontend-and-synthesis/bit-ir/) and [extension sections](/design/platform/extension-sections/).
