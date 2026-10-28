---
title: SPEF writer
---

## Decision

`sc_io::spef::write_spef(header, nets, out)` writes net parasitics as SPEF. The syntax is that of OpenROAD's SPEF writers, because the text of IEEE Std 1481 cannot be obtained. Only constructs that those writers emit are written; the list is `WRITTEN` and a test compares it with the output of a sample that uses every construct.

- Header: `*SPEF "ieee 1481-1999"`, `*DESIGN`, `*DATE`, `*VENDOR`, `*PROGRAM`, `*VERSION`, `*DESIGN_FLOW "NAME_SCOPE LOCAL" "PIN_CAP NONE"`, `*DIVIDER /`, `*DELIMITER :`, `*BUS_DELIMITER []`, `*T_UNIT 1 PS`, `*C_UNIT 1 FF`, `*R_UNIT 1 KOHM`, `*L_UNIT 1 HENRY`. The `*DATE` is a fixed text of our own, so the output does not depend on the clock.
- `*NAME_MAP` (optional): nets get the numbers `1..n` in input order, instances the numbers after them in name order. Nodes are then `*<instance number>:<pin>` and `*<net number>:<n>`; without the map they are `<instance>:<pin>` and `<net>:<n>`.
- `*PORTS` (if the header lists ports), then per net: `*D_NET <net> <total cap>` (the total is the sum of the capacitors, never given by the caller; OpenSTA ignores it), `*CONN` with `*P <port> <dir>` and `*I <inst>:<pin> <dir> *D <cell>`, both with an optional `*C x y`, `*CAP` with numbered ground capacitors, `*RES` with numbered resistors, `*END`. `*CAP` and `*RES` are left out when empty. Directions are `I`, `O` and `B`.
- Escaping follows `addEscChar`: every character that is not an ASCII letter, digit, `_`, `\` or `/` gets a backslash before it. Brackets are escaped in instance and net names and not in other names. A net that is a bus bit is written as its escaped bus name followed by an unescaped `[bit]`, so bit 1 of a bus named `g[2].q` is `g\[2\]\.q[1]` and OpenSTA finds it as that bit. This rule is ours, checked by the round trip below. A backslash that the caller wrote must be followed by a character that needs an escape (it is kept, and that character is not escaped again); `a\b` would read back as `ab`, so it is rejected. `SPF0001`: a name that is empty, has a control character or a character outside ASCII, or has a backslash of that kind, and a design name with a quote or a backslash.
- Input is checked before anything is written: `SPF0002` a value that is not finite, `SPF0003` two nets with one name, `SPF0004` a capacitor or resistor node that is neither a connection of its net nor an internal node, `SPF0005` (without the name map) a pin whose text `<instance>:<pin>` equals an internal node `<net>:<n>`, `SPF0006` a negative capacitance or resistance, or a nonzero value of any kind with a magnitude outside 1e-12 to 1e12 (the range a single-precision reader reads back).
- Numbers are the shortest decimal text that reads back to the same `f64` (the C writers print six digits), and `-0.0` is written as `0`.
- Coupling capacitors, `*N` node coordinates, several corners and `*I` lines without a cell are not written.

Provenance of the syntax: `src/rcx/src/extSpef.cpp` of OpenROAD (BSD-3-Clause, commit in `nix/openroad-rev.nix`), functions `SpefHeader::string`, `extSpef::writeNetMap`, `writeInstMap`, `writeBlockPorts`, `writeDnet`, `writeITerm`, `writePort`, `writeCapITerm`, `writeCapPort`, `writeNodeCap`, `writeRes`, `writeNode`, `writeITermNode` and `addEscChar`, for the layout, the name map, the node names, the coordinates and the escaping. `src/dbSta/src/SpefWriter.cc`, functions `SpefWriter::writeHeader`, `getIoDirectionText` and `writeNet`, for the direction letter `B` (the rcx writer prints the first letter of the database I/O type, which is `I` for an inout pin) and the upper-case unit words. No code is copied; see `THIRD_PARTY.md`.

## Evidence

`cargo xtask bench spef-roundtrip` (OpenSTA 3.1.0 from `nix develop .#ref`, run as a process) writes a hand-built network of ten nets of sky130 `buf_1` cells, once without and once with the name map, and has OpenSTA `read_spef` it. The network has a port-driven net with two loads, a tree with three loads and a dangling branch, nets with port loads, an instance named `v[1]`, a bus bit `bus[3]` and bit 1 of a bus named `g[2].q` (so the escaping is read by OpenSTA), and a net with values far from 1 (1e-9 fF, 1e6 kOhm). OpenSTA ignores the `*D_NET` total, sums the node capacitors, and has no command that lists resistors or node capacitors. The check compares, with an independent RC tree evaluation of the written network (relative tolerance 2e-5, OpenSTA computes in single precision):

- the wire capacitance of every net, the sum of its capacitors,
- the Elmore delay from the driver to every load of every net,
- the pi model (`C2`, `Rpi`, `C1`) of every net driven by an instance pin (38 values per run),
- that `report_parasitic_annotation` finds 0 unannotated and 0 partially unannotated drivers, and that the run prints no warning: `read_spef` warns for an instance, pin or port of a connection that the netlist lacks.

Controls: scaling each of the 41 resistors and capacitors of all nets by 1.5 in turn changes the read-back (41 of 41 seen), and a connection to a missing instance or pin gives a warning. Not compared with OpenSTA: individual node capacitors (only their sum), the direction letters and the `*C` coordinates, which OpenSTA does not use; the golden-bytes unit tests cover the text of those.

## Revisit when

IEEE Std 1481 is obtained: check the constructs against it and add a reader. Coupling capacitors or several corners are needed.
