---
title: I/O cell roles
---

## Decision

The library knows every I/O cell by its role, so the I/O steps choose cells from the library and not by name. The roles are: signal pad, supply pad, corner, filler, bond pad, bump and break. `lib.io_cells` lists the cells by role.

A role comes only from a marker that decides it alone. A cell whose markers do not decide gets no role and the list of its candidates. A role is never taken from a cell name or from a shape.

| Marker | Role |
|---|---|
| LEF `CLASS PAD INPUT`, `PAD OUTPUT`, `PAD INOUT` | signal pad |
| LEF `CLASS PAD POWER` | supply pad |
| LEF `CLASS COVER BUMP` | bump |
| LEF `CLASS ENDCAP` with `TOPLEFT`, `TOPRIGHT`, `BOTTOMLEFT` or `BOTTOMRIGHT` | corner |
| LEF `CLASS PAD` or `PAD AREAIO` and Liberty `is_pad` on signal pins only | signal pad |
| LEF `CLASS PAD` or `PAD AREAIO` and Liberty `is_pad` on supply pins only | supply pad |
| LEF `CLASS PAD` or `PAD AREAIO` with no such marker | signal pad or supply pad |
| LEF `CLASS PAD SPACER` | corner, filler or break |
| LEF `CLASS COVER` | bond pad |

The last rows are not decided. The I/O steps take the cell from a rule file that names it; without a name they report the candidates. In the IHP kit the corner and the fillers are all `PAD SPACER`, and Liberty does not tell them apart: `is_filler_cell` is true on all of them. In the sky130 kit the fillers and the break cells are all `PAD SPACER`.

A supply pad lists the supply its `is_pad` pins provide. A Liberty `pg_pin` with `is_pad` is the rail itself. A Liberty `pin` with `is_pad` on a LEF power or ground pin names its rail by `related_power_pin` or `related_ground_pin`. The domain of a rail is the I/O ring when an `is_pad` pin of a signal pad is powered from it; no marker puts a rail in the core, so any other rail has no domain and lists both candidates. A supply pad with no Liberty file lists its power and ground pins as candidates.

LEF and Liberty must agree. A Liberty `pad_cell` on a macro that is not of class `PAD`, a pad subclass without `pad_cell`, a pad pin whose direction differs from the subclass, and a pad marker of the wrong kind (supply or signal) are errors that give both values (`LB0090`, `LB0091`, `LB0092`).

## What the library stores

- The kept LEF subclasses (`ClassSub` in `Master::io`): the pad subclasses, `COVER BUMP` and the corner subclasses of `ENDCAP`. Other subclasses (`BLOCK BLACKBOX`, `ENDCAP PRE`) are still dropped with `LB0037`.
- The Liberty cell flags of a pad cell: `pad_cell`, `is_filler_cell`, `dont_touch` and `bond_pads`. They are kept for cells of class `PAD`, `COVER` and `ENDCAP` only, so a standard cell library is unchanged except for the new empty fields.
- The Liberty pad data of the pins of such a cell (`MasterPin::pad`): `is_pad`, `drive_current` in mA (`current_unit`; the reference gives no default, so a pin with a current and no unit is `LB0095`), `related_power_pin`, `related_ground_pin`, the `input_voltage` and `output_voltage` groups the pin names, with their values in volts (`voltage_unit`, default 1 V), and for a `pg_pin` its `voltage_name` and the voltage from `voltage_map`.
- Voltages are resolved in the Liberty file of the cell, not for the whole build: two files of one build may give one supply name two voltages (the pinned sky130 files do), and each pad takes the value of its own file. One name with two values inside one file is `LB0096`.

The roles themselves are not stored. `Library::io_cells` derives them from the stored data, so a rule change needs no new library.

## Reader gaps this needed

The pinned files are read unmodified. Three gaps of the readers came up and are fixed in the readers:

- A Liberty `pin` with `is_pad` on a LEF power or ground pin (the pad pin of a sky130 supply pad) is accepted. Without `is_pad` it stays `LB0004`.
- A LEF `PIN` given twice with the same direction and use (two sky130 supply pads) keeps the ports of both (`LB0089`). A second statement with another direction or use stays `LB0041`.
- An obstruction `POLYGON` with a diagonal edge (the sky130 pad cells have tiny triangles) is stored as its bounding rectangle, which blocks at least what the polygon blocks (`LB0088`). A pin polygon with a diagonal edge stays `LB0072`: a pin must be exact.

## Evidence

Sources: the LEF/DEF reference for the macro classes [@lefdef60]; the Liberty Reference Manual for `is_pad` [@liberty-rm, p. 111], `pad_cell` [@liberty-rm, p. 116], `drive_current` [@liberty-rm, p. 238], `current_unit` [@liberty-rm, p. 22], `voltage_unit` [@liberty-rm, p. 33], `voltage_map` [@liberty-rm, p. 39], `input_voltage` [@liberty-rm, p. 61] and `output_voltage` [@liberty-rm, p. 75]; and the Liberty User Guide for `is_filler_cell` [@liberty-ug1, p. 112] and `bond_pads` [@liberty-ug1, p. 743].

Pinned data (`nix/sky130-io.nix`, `nix/ihp-io.nix`; both Apache-2.0):

| Kit | Source and commit | Files |
|---|---|---|
| sky130 `sky130_ef_io` | open_pdks `e7a6777d`, `sky130/custom/sky130_fd_io` | every `sky130_ef_io__*` LEF file and the TT Liberty files (gpio pad, wrapped gpio pad, 8 clamped supply pads). The analog stub file has cells without LEF and the slice stub file is the fast corner, so neither is pinned. |
| IHP sg13g2 | OpenROAD-flow-scripts `d4559fcd`, `flow/platforms/ihp-sg13g2` | the technology LEF, `sg13g2_io.lef`, `bondpad_70x70.lef` and the six corner Liberty files. The dummy file is not pinned. |

Measured on these files (`crates/sc-libbuild/tests/it/io_cells.rs`): sky130 has 37 I/O cells: 2 signal pads, 23 supply pads, 1 corner, 8 spacers and 3 `PAD` cells that no marker decides. IHP has 23: 11 signal pads, 4 supply pads, 7 spacers and the bond pad. Both build with no error; the tests list every note and warning. The pad cells do not need a role from the rule file except the spacers, the plain `PAD` cells and the bond pad.

## What would change it

A kit whose fillers and corners carry a marker that tells them apart (a distinct LEF subclass, or a Liberty attribute that is true on one and not on the other) would decide those roles and shorten the candidate lists. A reference that names the domain of a supply rail would replace the I/O ring rule.
