---
title: SPEF
description: The SPEF parasitics reader and writer.
---

## Read and written

`sc_spef::read` reads SPEF and `sc_spef::write_spef` writes it. The syntax follows the SPEF reader of OpenSTA and the SPEF writers of OpenROAD, because the standard (IEEE Std 1481) is not held; see [SPEF reader and writer](/design/formats-and-io/spef/). The commands are `io.read_spef` and `timing.write_spef`.

## Reader

The reader classifies every token and section of the OpenSTA grammar as supported, ignored with a note (`SPF0120`) or an error. The table is on the [coverage](/coverage/) pages. Units are converted to fF and kOhm on read. Names are resolved through `*NAME_MAP`, the divider and the bus delimiter. Coupling capacitors are kept in the model with both nodes; `io.read_spef` adds them to the ground capacitance of their node. Reduced and physical nets are errors (`SPF0118`). The codes `SPF0101` to `SPF0121` are in the [code reference](/reference/codes/).

## Writer

A file has a header with units, an optional `*NAME_MAP`, `*PORTS`, and per net `*D_NET` with `*CONN`, `*CAP`, `*RES` and `*END`. Units are fixed: time ps, capacitance fF, resistance kOhm. Names are escaped like the OpenROAD writer does. The `*D_NET` total is the sum of the capacitors. Every input is checked before anything is written; the codes `SPF0001` to `SPF0006` name a name that cannot be written, a value that is not finite, a repeated net name, a node that is not in its net, a pin that looks like an internal node and a value out of range.

## Round trip

`cargo xtask bench spef-roundtrip` (not part of CI, needs `nix develop .#ref`) has OpenSTA read a written file and compares the capacitance, the Elmore delays and the pi models it reads back with the written network, and requires that no connection is reported missing. The reader is tested on the reference SPEF of OpenRCX and by a read, write and read fuzz target.

Code: `crates/sc-spef/`. Codes with prefix `SPF` are in the [code reference](/reference/codes/).
