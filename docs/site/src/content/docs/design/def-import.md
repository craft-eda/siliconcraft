---
title: DEF import
---

## Decision

Two commands read DEF and one writes it:

- `io.read_def` requires `library`, provides `netlist` and `floorplan`, and invalidates `placed`, `legal` and `parasitics`.
- `io.read_placed_def` reads the same way but provides `placed` too, and fails with `DEF0111` when an instance of the top module is unplaced after the read. It invalidates `legal` and `parasitics`. It is a second command because a contract is static: `placed` cannot depend on the content of the file.
- `io.write_def` is a query that requires `netlist` and `floorplan`. Its `def_version` parameter is `5.8` or `6.0` and has no default. The name `version` is a global option of the CLI, so a parameter cannot use it (`APP0016`). It does not require `legal`.

The mode of a read follows the design, not a parameter:

- **Build mode.** The design has no netlist. The file makes the top module, the instances, nets and ports, and the die, rows, tracks, I/O pins, blockages, regions, groups and the placement.
- **Annotate mode.** The design has a netlist, for example from Verilog. The netlist must be flat. The file is checked against it (components, pins, nets) and adds the same physical data. A net of the file that only ties pins to a netlist constant, a supply net, and an entry of `SPECIALNETS` that the netlist lacks are skipped with a note (`DEF0123`). Components that the netlist lacks and that have no signal pin (taps, fillers) are added.

A read that fails commits nothing. Wiring (`ROUTED`, `FIXED` and `SPECIALNETS` shapes, vias) is not read: it is classified in the construct table and reported as ignored. Reading it needs the route segment table and vias (see Route segments).

Rulings that the loader applies:

- **Rectangles are normalised.** Any two opposite corners give a rectangle with the low corner first.
- **Untyped `REGION` is Inclusive.** A region with no `TYPE` is an inclusive region; `FENCE` and `GUIDE` map to their own kinds.
- **`SOFT` and `PARTIAL`.** `PARTIAL n` stores the density `n`. `SOFT` is a soft placement blockage. DEF 6.0 gives `SOFT` a `maxDensity`; the database has no density for it, so a value below 100 is dropped with a note (`DEF0127`).
- **`POWER` and `GROUND` nets are plain nets.** The loader does not make them constants and notes them (`DEF0124`). Only a net that a Verilog `1'b0` or `1'b1` made is a constant.
- **`%` is a one-character wildcard** in a group member, and `*` matches any run. A backslash makes either one literal.
- **`DIVIDERCHAR`.** In annotate mode the divider of the file becomes `/`, the divider of the database, before names are compared. In build mode names are stored as written.
- **Units.** The DEF units per micron must divide the library units; the loader scales by the exact integer factor, else `DEF0006`.

The writer needs a flat design. It never guesses: it fails on a name it cannot write, on a design that is not flat, and on content DEF cannot express. It drops what DEF has no place for and says so in folded notes that reach the step:

- a constant net without connections (`DEF0211`);
- bus declarations: the bits are written as `name[bit]` (`DEF0212`);
- the location of an unplaced instance or I/O pin, when it is not (0, 0) with orientation `N` (`DEF0213`, `DEF0214`);
- in 6.0, the split of a pin into point, orientation and relative shape (`DEF0215`), and the shape of an unplaced pin (`DEF0216`);
- the step of a one-site row, which is replaced by the site width (`DEF0217`).

Reading the written file with the same libraries gives an equal design for 5.8. For 6.0 this holds when every placed pin has orientation `N` and a shape that starts at (0, 0). Issue #147 tracks storing one fixed position for unplaced objects, which removes the notes `DEF0213`, `DEF0214` and `DEF0217`.

## Evidence

- The platform spec (step contracts) says a contract is static and per command, and the `Fact` vocabulary has `placed` as one fact. A file cannot change what a command provides, so the placed check is a second command.
- Build mode and annotate mode follow the two flows in use: a placed DEF alone (benchmarks), and Verilog plus DEF (synthesis output with a floorplan). Choosing from the design avoids a parameter that could disagree with it.
- Rectangle corners may come in any order (LEF/DEF 5.8 p552). The untyped region, the group wildcards and the divider are in LEF/DEF 5.8 p535, p553 and p545 (bus bit characters). `SOFT` with a density is in LEF/DEF 6.0 p549. The units rule is LEF/DEF 5.8 p644.
- Tests run on a hand-written DEF of sky130 high-density cells (`crates/sc-io/testdata/def/sky130_small.def`: site `unithd`, tracks on `met1` and `met2`, 20 components, 7 pins, 20 nets, a blockage, a region and a group). They read it in build mode, annotate a flat Verilog netlist with a constant net, write 5.8 and read it back to an equal design, and check that a failed read leaves the epoch and the undo stack as they were.

## Revisit when

A flow needs hierarchical DEF or the wiring of nets (routing, M6). A flow needs build mode on a design that already has a netlist. The database gets a density for soft blockages. Issue #147 is done.
