---
title: SPEF
description: The SPEF parasitics writer.
---

## Written, not read

`sc_io::spef::write_spef` writes the parasitics of nets: a header with units, an optional `*NAME_MAP`, `*PORTS`, and per net `*D_NET` with `*CONN`, `*CAP`, `*RES` and `*END`. There is no SPEF reader, because the standard (IEEE Std 1481) is not held. The syntax follows the SPEF writers of OpenROAD; see [SPEF writer](/design/formats-and-io/spef-writer/).

Units are fixed: time ps, capacitance fF, resistance kOhm. Names are escaped like the OpenROAD writer does. The `*D_NET` total is the sum of the capacitors. Every input is checked before anything is written; the codes `SPF0001` to `SPF0006` name a name that cannot be written, a value that is not finite, a repeated net name, a node that is not in its net, a pin that looks like an internal node and a value out of range.

## Round trip

No reader here reads the file back. `cargo xtask bench spef-roundtrip` (not part of CI, needs `nix develop .#ref`) has OpenSTA read a written file and compares the capacitance, the Elmore delays and the pi models it reads back with the written network, and requires that no connection is reported missing.

Code: `crates/sc-io/src/spef/`. Codes with prefix `SPF` are in the [code reference](/reference/codes/).
