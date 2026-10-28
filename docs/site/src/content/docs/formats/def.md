---
title: DEF
description: The DEF reader and writer.
---

## Read and written

- `io.read_def` reads a DEF file. `io.read_placed_def` does the same and fails with `DEF0111` when an instance of the top module is unplaced.
- `io.write_def` writes version 5.8 or 6.0 (`def_version` has no default). It needs a flat design.

A read has two modes, chosen by the design: without a netlist the file builds the design, with a netlist (for example from Verilog) the file is checked against it and adds the physical data. The wiring of nets (`ROUTED`, `FIXED`, `SPECIALNETS` shapes, vias) is not read; it is reported as ignored. See [DEF import](/design/formats-and-io/def-import/).

## Round trip

Reading a design that was built from DEF, writing it as 5.8, and reading that file gives an equal design. For 6.0 this holds when every placed pin has orientation `N` and a shape that starts at (0, 0). What DEF cannot carry is reported in folded notes: `DEF0211`, `DEF0212`, `DEF0215`, `DEF0216`.

## Coverage

The versions are 5.7, 5.8 [@lefdef58] and 6.0. Every construct is supported, ignored with a note, or an error; ignored and unknown constructs give one folded diagnostic with a count (`DEF0003`, `DEF0004`).

See the [DEF coverage](/coverage/def/), which also lists what the writer emits, and the codes with prefix `DEF` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/def/`.
