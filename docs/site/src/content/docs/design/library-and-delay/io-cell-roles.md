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
| LEF `CLASS PAD` or `PAD AREAIO` with signal and supply pins both marked `is_pad` | signal pad or supply pad |
| LEF `CLASS PAD` or `PAD AREAIO` with no pin marked `is_pad` | signal pad, supply pad, corner, filler or break |
| LEF `CLASS PAD SPACER` | corner, filler or break |
| LEF `CLASS COVER` | bond pad |

The last rows are not decided. The I/O steps take the cell from a rule file that names it; without a name they report the candidates. In the IHP kit the corner and the fillers are all `PAD SPACER`, and Liberty does not tell them apart: `is_filler_cell` is true on all of them. In the sky130 kit the fillers and the break cells are all `PAD SPACER`. A pad with no pin marked `is_pad` is whatever the rule file says: the supply pads and the corner of the sky130 `fd_io` kit are class `PAD` and its Liberty file marks only the pad of the GPIO cell, so nothing tells them from a signal pad. A cell with no I/O marker at all (a filler slice drawn as `CLASS BLOCK`) can be named in `io_cells` for the corner, the fillers or the bond pad: the file decides its role, nothing in the library contradicts it.

A supply pad lists the supply its `is_pad` pins provide. A Liberty `pg_pin` with `is_pad` is the rail itself. A Liberty `pin` with `is_pad` on a LEF power or ground pin decides no rail: its `related_power_pin` or `related_ground_pin` is kept as written, because the pinned sky130 files relate such a pin to another rail than its own. The domain of a rail is the I/O ring when the `pg_pin` is a supply of the same identity as one that an `is_pad` pin of a signal pad is powered from. The identity is the Liberty file, the `voltage_name` and the voltage that the `voltage_map` of that file gives it, never the pin name, which means a supply only inside its own cell. Two files of one build that both name a supply `VSS` give two supplies, so a pad of one file never gets its domain from a pad of the other. A `pg_pin` without a `voltage_name` and a voltage names no supply. No marker puts a rail in the core, so any other rail has no domain and lists both candidates. A supply pad with no Liberty file lists its power and ground pins as candidates.

LEF and Liberty must agree. A Liberty `pad_cell` on a macro that is not of class `PAD`, a pad subclass without `pad_cell`, a pad pin whose direction differs from the subclass, and a pad marker of the wrong kind (supply or signal), `is_filler_cell` on a pad, and `is_pad` on a spacer or a corner are errors that give both values (`LB0090`, `LB0091`, `LB0092`, `LB0102`, `LB0103`, `LB0104`).

## What the library stores

- The kept LEF subclasses (`ClassSub` in `Master::io`): the pad subclasses, `COVER BUMP` and the corner subclasses of `ENDCAP`. Other subclasses (`BLOCK BLACKBOX`, `ENDCAP PRE`) are still dropped with `LB0037`.
- The Liberty cell flags of a pad cell: `pad_cell`, `is_filler_cell`, `dont_touch` and the bond pad count. The count is the sum of the cell attributes that a library `define_cell_area (name, pad_slots)` names [@liberty-rm, p. 35]; resources of other types are ignored with a note, and a literal `bond_pads` without its define means nothing. The data is kept for the cells `Library::io_cells` counts: cells with `pad_cell`, of class `PAD` or `COVER`, and of class `ENDCAP` with a corner subclass. What a cell that is not an I/O cell has of this data is not stored, and the note `LB0099` counts it once per build with the construct names; a library without any I/O cell also notes its `voltage_unit`, `current_unit`, `voltage_map` and level groups.
- The Liberty pad data of the pins of such a cell (`MasterPin::pad`): `is_pad`, `drive_current` in mA (`current_unit`; the reference gives no default, so a pin with a current and no unit is `LB0095`), the `input_voltage` and `output_voltage` groups the pin names, with their values in volts (`voltage_unit`; the published default is 1 V [@liberty-rm, p. 33] and the note `LB0101` says when it applies). The supply pins of the cell, their voltages and the related pins are in the low-power data of every cell (design page "Low-power cell data").
- Voltages are resolved in the Liberty file of the cell, not for the whole build: two files of one build may give one supply name two voltages (the pinned sky130 files do), and each pad takes the value of its own file. One name with two values inside one file is `LB0096`; a pin that names a level group its own file lacks is `LB0098`.

The roles themselves are not stored. `Library::io_cells` derives them from the stored data, so a rule change needs no new library.

## Reader gaps this needed

The pinned files are read unmodified. Three gaps of the readers came up and are fixed in the readers:

- A Liberty `pin` with `is_pad` on a LEF power or ground pin (the pad pin of a sky130 supply pad) is accepted. Without `is_pad` the cell is left out (`LB0174`).
- A LEF `PIN` given twice with the same direction and use, after the LEF defaults (two sky130 supply pads), keeps the ports of both (`LB0089`). The LEF reference does not say what a repeated pin means; this is our reading. A second statement with another direction or use stays `LB0041`. The library model keeps no other pin attribute.
- An obstruction `POLYGON` with edges at 45 degrees (the sky130 pad cells have tiny triangles) is stored as its bounding rectangle, which blocks at least what the polygon blocks (`LB0088`). An edge at another angle, or fewer than three points, is malformed (`LB0100`); a rectilinear polygon over the point limit is `LB0072`. A pin polygon with a diagonal edge stays `LB0072`: a pin must be exact.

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
