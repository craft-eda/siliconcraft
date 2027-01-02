---
title: Verilog netlist
description: The structural Verilog reader and writer.
---

## Read and written

- `io.read_verilog` reads structural gate-level netlists (IEEE Std 1800-2023 [@ieee1800-2023]) and loads them against the loaded libraries.
- `io.write_verilog` writes a design as structural Verilog with named connections.

A connection or `assign` whose two sides differ in width is an error (`VLG0104`); the padding and truncation of the standard are not applied. See [Verilog netlists](/design/formats-and-io/verilog-netlists/) and [names and buses](/design/platform/names-and-buses/).

## Round trip

Reading the written text with the library set of the design and the same top gives an equal design. A net with a partial bus reaches a fixed point after one round.

## Coverage

The reference is IEEE Std 1800-2023 [@ieee1800-2023]. Every reserved keyword of Annex B and every compiler directive of clause 22 has a row, and each construct is supported, ignored with a note, or an error.

See the [Verilog netlist coverage](/coverage/verilog/), which also lists what the writer emits, and the codes with prefix `VLG` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/verilog/`. Code: the reader is in `crates/craft-verilog/src/`, the loader and the writer are in `crates/sc-io/src/verilog/`.
