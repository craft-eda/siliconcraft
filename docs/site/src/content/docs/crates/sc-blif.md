---
title: sc-blif
description: BLIF reading.
---

Layer 1. It may use `craft-api` and `craft-aiger`.

`sc-blif` reads the Berkeley Logic Interchange Format [@blif92]:

- the model of a file (the first model: its inputs, outputs, clocks, `.names` covers and latches),
- a reader that gives the first broken rule as a diagnostic with a span and counts every construct it skips,
- the conversion of a combinational model to an AIG,
- the construct table and inventory of the generated BLIF coverage page.

A `.names` cover gives the on-set or the off-set of a node. The reader does not read library gates, model references or subfiles. Codes use the prefix `BLF`.
