---
title: DEF
description: The DEF reader and writer.
---

## Read and written

- `io.read_def` reads a DEF file. `io.read_placed_def` does the same and fails with `DEF0111` when an instance of the top module is unplaced.
- A file may be gzip-compressed (`.def.gz`): it is taken as gzip by its first two bytes, not by its name. A damaged stream is `DEF0150`.
- A file has no length limit. The wiring of a special net is read one path at a time.
- `io.write_def` writes version 5.8 or 6.0 (`def_version` has no default). It needs a flat design.

A read has two modes, chosen by the design: without a netlist the file builds the design, with a netlist (for example from Verilog) the file is checked against it and adds the physical data. See [DEF import](/design/formats-and-io/def-import/).

## Routing

The wiring of `NETS` and `SPECIALNETS`, the `VIAS` section and `GCELLGRID` are read into the route tables (see [Route segments](/design/platform/route-segments/)) and written back:

- Regular wiring: `ROUTED`, `FIXED`, `COVER` and the 5.8 `NOSHIELD`, `NEW`, points with `*` and extensions, `WIDTH`, vias with an orientation, `RECT` and `VIRTUAL`. A wire takes the default width of its layer and direction unless `WIDTH` gives one: that of the layer, or for a wire against the direction of the layer that of `LEF58_MINWIDTH ... WRONGDIRECTION` where it is larger; an extension not given is the default, half the width.
- Special wiring: paths with their width and `SHAPE`, `+ RECT`, `+ VIA` with points, and via arrays (`DO ... BY ... STEP`), which become one via each. The reader writes the special wiring of a large net to a file in the scratch folder as it reads it, so it is never all in memory; when that file cannot be written the net is dropped with `DEF0019`.
- A via names a `VIAS` entry of the file, else a via of the library set. A fixed via of the file with the name of a library via and other shapes gives the warning `DEF0151`: the wiring of the file uses the shapes of the file. The name of a generated via (`+ VIARULE`) is local to its file.
- Metal stacks of one process can have the same layer names, so the sizes are compared with the technology LEF: a layer whose `TRACKS` along its direction are not on its pitch is the warning `DEF0154`, and a cut layer on which vias of `VIAS` have a cut size that the LEF does not have is `DEF0155`, once per layer with both values.
- `MASK` of a wire, a rectangle or a via, in `NETS`, `SPECIALNETS` and `VIAS`, is kept with the shape and written back. `MASK n` is of the next wire or rectangle only, and `MASK` before a via gives three hexadecimal digits, for its top, its cut and its bottom layer. A shape without a mask has none, which is not mask 1. A mask above the mask count of its layer is `DEF0152`, a fixed via with a mask on some of its cuts only is `DEF0153`, and a `MASK` with no shape after it is `DEF0005`. Nothing routes, checks or draws by the masks.
- `TRACKS ... MASK maskNum [SAMEMASK]` is kept with the track pattern and written back [@lefdef58nov24]: the mask of the first track, and with `SAMEMASK` of every track, else the tracks cycle through the masks of the layer. A statement with several layers gives each layer the same data. Tracks without `MASK` have no mask, which is not mask 1. A `maskNum` of 0 or above the mask count of one of the layers is `DEF0156`; a layer without a `MASK` statement in the technology LEF has one mask, so `MASK 1` is read on it. `SAMEMASK` that does not follow `MASK maskNum`, and `MASK` given twice, are `DEF0005`. Both keywords are new in 5.8: in a file of `VERSION 5.7` they are read with the warning `DEF0008`, and the writer writes no 5.7.
- `STYLE`, special `POLYGON` and special `SHIELD` are errors; `TAPER`, regular `SHIELD` and route properties are skipped with a note. A net with `NONDEFAULTRULE` and wiring is `DEF0138`, as its widths come from the rule.
- A path of zero length is `DEF0016`; a point after a via may repeat the via point to give an extension. The vias of a file, arrays expanded, are at most 16 per byte of the file, at least 65536 (`DEF0137`). A special `RECT` or `VIA` without a status is `ROUTED`, and a generated via without `ROWCOL`, `ORIGIN` or `OFFSET` takes one row and column and zero offsets, each with a `DEF0013` note. A `VIAS` name given twice is `DEF0139`.
- In build mode a net that only `SPECIALNETS` declares and that has wiring becomes a net. In annotate mode the wiring of a net the netlist lacks (an entry that annotate skips with `DEF0123` or `DEF0149`, such as a supply net or a tie net) is skipped with `DEF0141`.

`special_via_form` of `io.write_def` picks the form of the vias in special wiring: `via` (the default) writes `+ VIA name [orient] ( x y )`, `path` writes each via as a point of a routed path on its bottom layer, `NEW layer width + SHAPE shape ( x y ) name`. Both are DEF 5.8, both are read, and both make the same rows.

The writer writes each route row as its own statement with its status: regular rows in `NETS`, special rows in a `SPECIALNETS` entry of the net. The power grid writes its shapes with the uses `FOLLOWPIN`, `STRIPE`, `RING` (the core ring) and `IOWIRE` (the straps from the ring to the core supply pads); the ring and the straps are on the nets of the ring cells (`VDD`, `VSS`), so one entry of such a net holds the pins of the grid cells, the pins of the pad cells and all of its wiring. DEF 5.8 cannot give a regular wire a width other than the default of its layer and direction (`DEF0217`); DEF 6.0 has no `NOSHIELD` (`DEF0218`), and no version has a path of zero length (`DEF0219`) or a row on a net that is not live (`DEF0210`). A design with a via definition and routed library vias of one name and different shapes is not written (`DEF0226`), as the name can mean one via only.

## Use of nets and pins

The `USE` of a net in `NETS` and of a pin in `PINS` (`ANALOG`, `CLOCK`, `GROUND`, `POWER`, `RESET`, `SCAN`, `SIGNAL`, `TIEOFF`) is kept with the design, as given, and `io.write_def` writes it again (`+ USE x` after `+ DIRECTION` of a pin, last in a net). A net or pin without `USE` has none in the written file. The value is kept in the design checkpoint. A net made after the read, such as the second half of a net that a buffer splits, has no `USE`.

When the design has a clock tree record, the record decides which nets are clocks: its nets are written with `USE CLOCK`, and a net that the file called `CLOCK` and the record does not list is written with `USE SIGNAL`. Without a record the file's values are written as they were read. Only the writer reads the value; timing, clock tree and routing steps take the clocks from the constraints.

The other net attributes that the construct table lists as ignored (`SOURCE`, `WEIGHT`, `FIXEDBUMP`, `PATTERN` and the rest) are lost with a note.

## Scan chains

The reader reads the whole `SCANCHAINS` section of DEF 5.8 into `Def::scan_chains`, `None` when the file has no such section: for each chain the `PARTITION` with its `MAXBITS`, the `COMMONSCANPINS`, `START` and `STOP` (a component and a pin, or the word `PIN` and an I/O pin), the `FLOATING` list and the `ORDERED` lists, with the `IN`, `OUT` and `BITS` of each element. A value not given is `None`: an element without pins takes the common pins, and no `BITS` is one bit. Components and pins are names as written in the file, not checked against the design. The DEF 6.0 `PROPERTY` and the `NAME` of an ordered list are skipped with a note. An entry without `START` or `STOP`, or with an empty `FLOATING` list, with a statement or a pin given twice, or with a name used by an earlier chain (`DEF0018`), is an error and drops the chain; a keyword that no version defines is `DEF0017`.

The writer takes the chains as an argument (`Option<&ScanChains>` of `sc_io::def::write` and its variants) and writes them after `NETS`, in the same text for 5.8 and 6.0: one entry per chain, with the groups in the order above and one element per line. Reading the text gives the same chains. `io.write_def` gives none, so it writes no `SCANCHAINS`.

## Round trip

Reading a design that was built from DEF, writing it as 5.8, and reading that file gives an equal design, its routing included: the loader makes the route rows net by net in net ID order, special wiring before regular wiring, each in file order, which is the order the writer writes. For 6.0 this holds when every placed pin has orientation `N` and a shape that starts at (0, 0). What DEF cannot carry is reported in folded notes: `DEF0211`, `DEF0212`, `DEF0215`, `DEF0216`.

## Coverage

The reference is LEF/DEF 6.0 [@lefdef60]; the reader accepts `VERSION` 5.7, 5.8 and 6.0, and the constructs that 6.0 removes are cited from the 5.8 reference [@lefdef58]. Every construct is supported, ignored with a note, or an error; ignored and unknown constructs give one folded diagnostic with a count (`DEF0003`, `DEF0004`). A construct that the declared version does not define gives `DEF0008`. A 6.0 pin shape is absolute and a 5.8 one is relative to the pin; the reader reads each by the declared version. See [DEF import](/design/formats-and-io/def-import/) for what each version changes.

See the [DEF coverage](/coverage/def/), which also lists what the writer emits, and the codes with prefix `DEF` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/def/`.
