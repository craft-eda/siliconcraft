---
title: Bookshelf masters
---

## Decision

A Bookshelf design has no cell library: each node has its own size and each net pin its own offset. `sc_io::bookshelf::masters` groups the nodes into masters, and `sc_libbuild::source` turns the masters into a synthetic library source for `build_synthetic`.

- Two nodes share a master when their size, kind and ordered pin list are equal. A pin list is the net pins of the node in `.nets` order, each with its direction and offset; a missing offset is `(0, 0)`. A node listed twice on a net has two pins.
- Masters are numbered by their first node in `.nodes` order and named `m<k>`. Master pins are named `p<i>`, `i` counted in Bookshelf order. `Masters::pin_of[n][k]` gives `i` for pin `k` of net `n`. A library sorts pins by name, so `p10` comes before `p2` there; the loader maps through the pin name, not through the position. A pin on a node that `.nodes` does not list gets `Masters::UNKNOWN_NODE`, which the loader reports.
- A node with more than 65535 pins is `BKS0110`, because a library master numbers its pins with 16 bits.
- Kinds map to classes: a movable node is `Core` with the core site; `terminal` is `Block` and `terminal_NI` is `Cover`, both without a site.
- One Bookshelf unit is one micron. Knobs `lib.synthetic.scale` (database units per Bookshelf unit, from 1, default 1) and `lib.synthetic.unit_delay_ps` (default 1.0 ps) are hashed into the `.sclib` input hash. `scale` has provenance `measured:ispd2005` and `unit_delay_ps` is `proposed`. A pin position or size that is not a whole number of database units at the chosen scale is `LB0002`; the message names `lib.synthetic.scale`, its value and the scale to use. A node name listed twice in `.nodes` is `BKS0111`, and more than `u32::MAX` masters is `BKS0112`.

A library set built from this source lives in memory only: it has no `.sclib` file, so a checkpoint of a design that uses it cannot be reloaded (`DB0107`; see "Library sets"). Issue #143 tracks that. This page does not solve it.

## Evidence

- The synthetic library rule is spec section 4.1: one routing layer without R or C, one core site, unit delay on every input to output pair.
- Scale, measured with `cargo xtask ispd2005-stats` on the eight ISPD 2005 benchmarks (`SC_ISPD2005`, `nix develop .#bench`). The helper reads each design with `sc_io::bookshelf::read`, groups the nodes, and checks every library length: node sizes, pin positions (`size/2 + offset`) and row site width and height. Every value in all eight designs is a whole number, although about half of the nodes have an odd width or height (their pin offsets are half units that cancel the half size). The minimal exact scale is therefore 1, and the default is 1. A design that needs more gets `LB0002` with the scale to use, never a rounded value.
- The unit delay is a relative scale only; no timing-driven result in this repository depends on its value, so it stays `proposed`.
- Masters per benchmark (nodes, masters, nodes per master, nodes with an odd width or height):

| Benchmark | Nodes | Masters | Nodes per master | Odd-size nodes |
| --- | --- | --- | --- | --- |
| adaptec1 | 211447 | 14061 | 15.04 | 103840 |
| adaptec2 | 255023 | 20594 | 12.38 | 105627 |
| adaptec3 | 451650 | 31830 | 14.19 | 240347 |
| adaptec4 | 496045 | 24176 | 20.52 | 266754 |
| bigblue1 | 278164 | 13681 | 20.33 | 135096 |
| bigblue2 | 557866 | 16219 | 34.40 | 328255 |
| bigblue3 | 1096812 | 19526 | 56.17 | 613806 |
| bigblue4 | 2177353 | 50244 | 43.34 | 1224892 |

## Loading

The loader (`sc_io::bookshelf::load`) stores one instance per node, in `.nodes` order, under one module with no ports. A net pin finds its library pin by the name `p<i>`, because the library sorts pins by name. The die is the bounding box of the rows; fixed nodes that do not lie inside it are counted in one note (`BKS0113`) and the die does not grow. The library set lives in memory only, so a checkpoint of the loaded design cannot be resumed yet (#143).

## Writing

The writer (`sc_io::bookshelf::write`) takes a flat design and gives the `.aux`, `.nodes`, `.nets`, `.pl` and `.scl` text; there is no `.wts`. Lengths are exact decimals in microns, which needs a DBU per micron of the form 2^a 5^b (`BKS0201`). A node is a `terminal` for a `Block` master, a `terminal_NI` for a `Cover` master and movable otherwise. A pin offset is the centre of the bounding box of the master pin's shapes, relative to the cell centre. The pins of one node are written in the numeric order of their `p<i>` names, so reading the output back gives the same masters and the same library digest. A pin on a constant net is an error (`BKS0205`): the net needs a tie cell. A constant net without pins is skipped. An unplaced movable instance is written at its stored position and counted in one note (`BKS0206`); the file has no unplaced status, so it reads back as placed. A `Block` or `Cover` instance that is not fixed is an error (`BKS0207`). Writing a loaded design, reading it, grouping masters, building the library and loading gives a design that is `content_eq` to the first, for designs without unplaced instances.

## Revisit when

- A placer needs per-node pin names or per-instance offsets: masters then lose the grouping or the loader keeps a side table.
- The unit delay is measured or taken from a publication.
- Checkpoints of designs with in-memory library sets can reload (#143).
