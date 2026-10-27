---
title: LEF
description: The LEF reader.
---

## Read and written

`lib.build` reads one technology LEF and the cell LEFs of the library. Their physical data goes into the compiled library (`.sclib`). Nothing writes LEF. See [sc-libbuild](/crates/sc-libbuild/).

## Round trip

None: there is no writer. The cell LEF files are taken in the order of the blake3 of their bytes, so the order on the command line changes nothing.

## Coverage

The versions are 5.7, 5.8 and 6.0. Every construct is supported, ignored with a note, or an error. Ignored and unknown constructs give one folded diagnostic per construct with a count (`LEF0003`, `LEF0004`). A `UNITS` factor other than 1 is `LEF0006`.

See the [LEF coverage](/coverage/lef/) and the codes with prefix `LEF` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/lef/`.
