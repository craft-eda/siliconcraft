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

A read that fails commits nothing. Wiring (`ROUTED`, `FIXED` and `SPECIALNETS` shapes, vias) is not read: it is classified in the construct table and reported as ignored. Reading it needs the route segment table and vias (see Route segments). Issue #149 reads and writes the wiring.

Rulings that the loader applies:

- **Rectangles are normalised.** Any two opposite corners give a rectangle with the low corner first.
- **Untyped `REGION` is Inclusive.** A region with no `TYPE` is an inclusive region; `FENCE` and `GUIDE` map to their own kinds.
- **`SOFT` and `PARTIAL`.** `PARTIAL n` stores the density `n`. `SOFT` is a soft placement blockage. DEF 6.0 gives `SOFT` a `maxDensity`; the database has no density for it, so a value below 100 is dropped with a note (`DEF0127`).
- **`POWER` and `GROUND` nets are plain nets.** The loader does not make them constants and notes them (`DEF0124`). Only a net that a Verilog `1'b0` or `1'b1` made is a constant.
- **`%` is a one-character wildcard** in a group member, and `*` matches any run ([@lefdef58, p. 536]). A backslash makes either one literal. `?` is a plain character.
- **`DIVIDERCHAR`.** In annotate mode the divider of the file becomes `/`, the divider of the database, before names are compared. In build mode names are stored as written, and a note (`DEF0132`) counts the names that contain a divider other than `/`: the writer always declares `/`, so such a name does not round-trip.
- **Rows.** `ROW DO a BY b` with both values above 1 is `DEF0005`. The database stores a row as a count and a step along the row, so a row of more than one site needs a STEP along it and none across it, else `DEF0002`. A row of one site is horizontal, whatever its STEP says.
- **`UNPLACED` wins.** In annotate mode a component that the file marks `UNPLACED` unplaces an instance the netlist had placed, with a note (`DEF0130`).
- **Constant and empty nets.** A netlist constant net and a netlist net without connections are not required in `NETS`; an empty one is noted (`DEF0129`).
- **`special`.** `Net.special` in the model means the net is also declared in `SPECIALNETS`. In annotate mode such a net, with no match in the netlist, is skipped.
- **Pins on top ports.** A `SPECIAL` pin or one with `USE POWER` or `USE GROUND` that names a top port is handled as that port. When `PINS` disagrees with the port (direction, or net when the file has no `NETS`), the error is `DEF0128`.
- **Group matching has a limit.** A wildcard group member is matched against every component name. The matcher counts the steps it takes: one for the call, one for every pass of its loop (a backtrack is a pass) and one for each pattern item left at the end. All members of the file share one budget of `MAX_GROUP_WORK = 2^32` steps, and the load fails with `DEF0133` when it runs out. A step takes a few nanoseconds, so a full budget is seconds. A pattern such as `u_core/*` costs about the length of the name for each name it matches and a few steps for the others, so a design with 10^6 components of 20 characters and 100 patterns that all match uses about 2 * 10^9 steps. A crafted pattern such as `*aaaa...b` against long names costs about the pattern length per start in the name and runs out of the budget quickly. Without a limit such a file could take hours.
- **`COVER`.** A `COVER` status is stored as fixed, with a note (`DEF0120`).
- **6.0 pin shapes.** A DEF 6.0 pin shape is absolute, so the reader places the pin at the low corner of its shape with orientation `N`; an unplaced 6.0 pin keeps its absolute shape too.
- **Units.** The DEF units per micron must divide the library units; the loader scales by the exact integer factor, else `DEF0006`.

The writer needs a flat design. A pin or port on a constant net is `DEF0205`; `synth.insert_ties` gives such a net tie cells first (see [tie cells](/design/formats-and-io/tie-cells/)). It never guesses: it fails on a name it cannot write, on a design that is not flat, and on content DEF cannot express. It drops what DEF has no place for and says so in folded notes that reach the step:

- a constant net without connections (`DEF0211`);
- bus declarations: the bits are written as `name[bit]` (`DEF0212`);
- in 6.0, the split of a pin into point, orientation and relative shape (`DEF0215`), and the shape of an unplaced pin (`DEF0216`).

The database keeps one value where DEF has no place for one, so the writer has nothing to drop there. An unplaced instance or I/O pin stores (0, 0) with orientation `N`: `Txn::place`, `Txn::place_io_pin` and `Txn::replace_place_columns` set it whatever the caller passes, and the checkpoint loader sets it for a file that holds another value. A row of one site stores the step (0, 0), because a single site has no direction and no spacing; the site gives the width, and the reader and the writer take it from there. So `content_eq` and the checkpoint bytes never depend on values that have no meaning, and no note is needed.

Reading the written file with the same libraries gives an equal design for 5.8. For 6.0 this holds when every placed pin has orientation `N` and a shape that starts at (0, 0).

## Evidence

- [Step contracts](/design/tools-and-ui/step-contracts/) say a contract is static and per command, and the `Fact` vocabulary has `placed` as one fact. A file cannot change what a command provides, so the placed check is a second command.
- Build mode and annotate mode follow the two flows in use: a placed DEF alone (benchmarks), and Verilog plus DEF (synthesis output with a floorplan). Choosing from the design avoids a parameter that could disagree with it.
- The reference pages, checked against the local copy of LEF/DEF 5.8 [@lefdef58] and 6.0:
  - the defaults of `DIVIDERCHAR` (`/`) and `BUSBITCHARS` (`[]`): [@lefdef58, p. 535];
  - `*` matches any run and `%` any single character in `GROUPS` and `SPECIALNETS` member names, and a backslash makes either one literal: [@lefdef58, pp. 536 and 537]; `?` is a plain character: [@lefdef58, p. 535] allows it in names and [@lefdef58, p. 536] does not list it among the special characters;
  - a region with no `TYPE` is placed inside, and other cells may be inside too: [@lefdef58, p. 604];
  - `ROW DO` needs one of its two values to be 1, and a row of one site is horizontal: [@lefdef58, p. 605];
  - two corners of a rectangle in any order (the reference says it for `DIEAREA`): [@lefdef58, p. 552];
  - the units rule: [@lefdef58, p. 644];
  - `SOFT` with a density: LEF/DEF 6.0, p. 549.
- Tests run on a hand-written DEF of sky130 high-density cells (`crates/sc-io/testdata/def/sky130_small.def`: site `unithd`, tracks on `met1` and `met2`, 20 components, 7 pins, 20 nets, a blockage, a region and a group). They read it in build mode, annotate a flat Verilog netlist with a constant net, write 5.8 and read it back to an equal design, and check that a failed read leaves the epoch and the undo stack as they were.

## Revisit when

A flow needs hierarchical DEF or the wiring of nets (routing, M6). A flow needs build mode on a design that already has a netlist. The database gets a density for soft blockages. Issue #149 is done.
