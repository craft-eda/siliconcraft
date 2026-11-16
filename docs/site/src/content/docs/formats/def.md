---
title: DEF
description: The DEF reader and writer.
---

## Read and written

- `io.read_def` reads a DEF file. `io.read_placed_def` does the same and fails with `DEF0111` when an instance of the top module is unplaced.
- `io.write_def` writes version 5.8 or 6.0 (`def_version` has no default). It needs a flat design.

A read has two modes, chosen by the design: without a netlist the file builds the design, with a netlist (for example from Verilog) the file is checked against it and adds the physical data. See [DEF import](/design/formats-and-io/def-import/).

## Routing

The wiring of `NETS` and `SPECIALNETS`, the `VIAS` section and `GCELLGRID` are read into the route tables (see [Route segments](/design/platform/route-segments/)) and written back:

- Regular wiring: `ROUTED`, `FIXED`, `COVER` and the 5.8 `NOSHIELD`, `NEW`, points with `*` and extensions, `WIDTH`, vias with an orientation, `RECT` and `VIRTUAL`. A wire takes the default width of its layer unless `WIDTH` gives one; an extension not given is the default, half the width.
- Special wiring: paths with their width and `SHAPE`, `+ RECT`, `+ VIA` with points, and via arrays (`DO ... BY ... STEP`), which become one via each.
- A via names a `VIAS` entry of the file, else a via of the library set.
- `MASK`, `STYLE`, special `POLYGON` and special `SHIELD` are errors; `TAPER`, regular `SHIELD` and route properties are skipped with a note. A net with `NONDEFAULTRULE` and wiring is `DEF0138`, as its widths come from the rule.
- A path of zero length is `DEF0016`; a point after a via may repeat the via point to give an extension. The vias of a file, arrays expanded, are at most 16 per byte of the file, at least 65536 (`DEF0137`). A special `RECT` or `VIA` without a status is `ROUTED`, and a generated via without `ROWCOL`, `ORIGIN` or `OFFSET` takes one row and column and zero offsets, each with a `DEF0013` note. A `VIAS` name given twice or equal to a library via is `DEF0139`.
- In build mode a net that only `SPECIALNETS` declares and that has wiring becomes a net. In annotate mode the wiring of a net the netlist lacks (an entry that annotate skips with `DEF0123`, such as a supply net) is skipped with `DEF0141`.

`special_via_form` of `io.write_def` picks the form of the vias in special wiring: `via` (the default) writes `+ VIA name [orient] ( x y )`, `path` writes each via as a point of a routed path on its bottom layer, `NEW layer width + SHAPE shape ( x y ) name`. Both are DEF 5.8, both are read, and both make the same rows.

The writer writes each route row as its own statement with its status: regular rows in `NETS`, special rows in a `SPECIALNETS` entry of the net. The power grid writes its shapes with the uses `FOLLOWPIN`, `STRIPE`, `RING` (the core ring) and `IOWIRE` (the straps from the ring to the core supply pads); the ring and the straps are on the nets of the ring cells (`VDD`, `VSS`), so one entry of such a net holds the pins of the grid cells, the pins of the pad cells and all of its wiring. DEF 5.8 cannot give a regular wire a width other than the default of its layer (`DEF0217`); DEF 6.0 has no `NOSHIELD` (`DEF0218`), and no version has a path of zero length (`DEF0219`) or a row on a net that is not live (`DEF0210`).

## Round trip

Reading a design that was built from DEF, writing it as 5.8, and reading that file gives an equal design, its routing included: the loader makes the route rows net by net in net ID order, special wiring before regular wiring, each in file order, which is the order the writer writes. For 6.0 this holds when every placed pin has orientation `N` and a shape that starts at (0, 0). What DEF cannot carry is reported in folded notes: `DEF0211`, `DEF0212`, `DEF0215`, `DEF0216`.

## Coverage

The reference is LEF/DEF 6.0 [@lefdef60]; the reader accepts `VERSION` 5.7, 5.8 and 6.0, and the constructs that 6.0 removes are cited from the 5.8 reference [@lefdef58]. Every construct is supported, ignored with a note, or an error; ignored and unknown constructs give one folded diagnostic with a count (`DEF0003`, `DEF0004`). A construct that the declared version does not define gives `DEF0008`. A 6.0 pin shape is absolute and a 5.8 one is relative to the pin; the reader reads each by the declared version. See [DEF import](/design/formats-and-io/def-import/) for what each version changes.

See the [DEF coverage](/coverage/def/), which also lists what the writer emits, and the codes with prefix `DEF` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/def/`.
