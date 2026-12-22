---
title: Floorplan constraint file
description: The sc.blocks TOML file of blocks over a hierarchy, masters, blockages, macro rules and macro arrays, every key with its type, unit, default and error.
---

The floorplan constraint file is our own format (`sc.blocks`, version 1), read by `sc-blocks`. It states blocks over the hierarchy of a [placement bundle](/formats/placement-bundle/) netlist part: a hierarchy path with a shape, a position, an orientation and a routing policy. [`blocks.check`](/reference/commands/blocks-check/) checks it against a netlist part and a base floorplan part; [`blocks.resolve`](/reference/commands/blocks-resolve/) also writes the new floorplan part. The [design page](/design/placement/blocks/) explains the model. The tables below are the inventory of the format.

## Reading

The file is UTF-8 TOML of at most 16 MiB (`BLK0001` when it cannot be read, `BLK0002` when larger). The reader checks, in this order, and stops at the first fault:

1. The text is TOML (`BLK0003`, with the line and column).
2. `format` is `sc.blocks` and `version` is 1 (`BLK0006`), when both are given with their types, so a file of another format is named as such before its keys are judged.
3. Every key of every table is a key of the tables below (`BLK0004`, with the key and its place, such as `block[2].leaf`). There are no other keys.
4. Every key has a value of its type and every required key is given (`BLK0005`, with the key and the line).

The checks of the content follow, against the netlist part and the base floorplan part; each has its code below, and every fault of the file is reported, in file order.

Lengths and positions are in microns, in the keys that end in `_um`, as in the [pin rule file](/formats/pin-rules/). Each value must be a whole number of database units of the netlist part (`dbu_per_um` of its manifest) within the 32-bit range; any other value is `BLK0034` with the key, its place and the value, so a file is never scaled silently. A number may be written as an integer or a float. A box is `[x0, y0, x1, y1]`. Messages of the checks below give lengths in database units. Orientations are the mirror set `N`, `FN` (mirrored about the y axis), `FS` (mirrored about the x axis) and `S` [@lefdef58]; `E`, `W`, `FE` and `FW` read but are refused (`BLK0020`). A path is `/` separated; leading and trailing `/` are ignored.

## Top level

| Key | Type | Required | Meaning |
|---|---|---|---|
| `format` | string | yes | `sc.blocks`. |
| `version` | integer | yes | 1. |
| `max_utilisation` | float above 0 | no | The utilisation limit of every block without its own (`BLK0027` when not above 0). Absent: no limit. |
| `master` | array of tables | no | Masters, below. |
| `block` | array of tables | no | Blocks, below. |
| `blockage` | array of tables | no | Placement blockages, below. |
| `macro_rule` | array of tables | no | Macro anchors, below. |
| `macro_array` | array of tables | no | Macro arrays, below. |

## `[[master]]`

A shape and a routing policy that blocks share.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `name` | string | yes | The name blocks give in `master`; two masters of one name are `BLK0010`. |
| `size_um` | `[w, h]` | one of `size_um`, `boxes_um` | A rectangle of `w` by `h`. |
| `boxes_um` | array of boxes | one of `size_um`, `boxes_um` | A rectilinear shape: rectangles relative to the lower-left corner of their bounding box. |
| `routing` | routing table | no | The routing policy, below. Absent: none stated. |

## `[[block]]`

| Key | Type | Required | Meaning |
|---|---|---|---|
| `path` | string | yes | The hierarchy path: a cluster path of the netlist part or a scope that holds one (`BLK0012` otherwise). Two blocks of one path are `BLK0011`. |
| `kind` | `hard` or `soft` | yes | Hard: the members are inside and no other node is (a fence region); soft: the members are inside and other nodes may be (a guide region) [@lefdef58]. |
| `at_um` | `[x, y]` | yes | The lower-left corner of the bounding box of the shape. |
| `master` | string | one of `master`, `size_um`, `boxes_um` | The master whose shape and routing the block takes (`BLK0013` for a name the file does not define). |
| `size_um` | `[w, h]` | one of `master`, `size_um`, `boxes_um` | A rectangle of `w` by `h`. |
| `boxes_um` | array of boxes | one of `master`, `size_um`, `boxes_um` | A rectilinear shape relative to `at_um`. |
| `orient` | orientation | no | The orientation of the shape. Absent: `N` (note `BLK0060`). |
| `density_cap` | float from 0 to 1 | no | A blockage over the shape with this cap (`BLK0025` outside 0 to 1). Absent: none. |
| `routing` | routing table | no | The routing policy; not with `master` (`BLK0019`). Absent: none stated. |
| `max_utilisation` | float above 0 | no | The utilisation limit of this block; wins over the top-level key (`BLK0027` when not above 0). |

A block gives exactly one of `master`, `size_um` and `boxes_um`, and a master one of `size_um` and `boxes_um` (`BLK0014`). A size has both values above 0 and a box has `x0 < x1` and `y0 < y1` (`BLK0015`); `boxes_um` has 1 to 256 rectangles (`BLK0015`, `BLK0033`) whose bounding box starts at (0, 0) (`BLK0016`), that may touch but do not overlap (`BLK0017`) and that form one region: two rectangles are one region when they share a piece of an edge of non-zero length (`BLK0018`). The shape is mirrored inside its bounding box by `orient` and moved to `at_um`; a corner outside the 32-bit range is `BLK0021`.

The parent of a block is the block with the longest path that holds its path. Every placed rectangle is inside the die of the base floorplan part (`BLK0022`) and covered by the shape of its parent (`BLK0023`); the shapes of two blocks with the same parent, or both at the top, do not overlap (`BLK0024`).

## Routing table

The routing policy for nets that do not belong to the block, written as in the block table of the floorplan part.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `policy` | `closed`, `feedthrough` or `over` | yes | Closed: foreign nets go around. Feedthrough: they may cross the block. Over: they may route above it. |
| `h` | float of 0 or more | with `feedthrough`, `over` | Tracks per micron of block height for nets crossing west to east. |
| `v` | float of 0 or more | with `feedthrough`, `over` | Tracks per micron of block width for nets crossing south to north. |

`closed` takes no `h` and `v`. A capacity that is not a number of 0 or more is `BLK0026`.

## `[[blockage]]`

| Key | Type | Required | Meaning |
|---|---|---|---|
| `box_um` | box | yes | The area, not empty and inside the die. |
| `density_cap` | float from 0 to 1 | yes | The density cap; 0 is a hard blockage. |

A box that is empty or outside the die, or a cap outside 0 to 1, is `BLK0032`.

## `[[macro_rule]]`

What the position of a macro is relative to. The first rule whose path holds the cluster of a macro decides; a macro that no rule matches moves with its block.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `path` | string | yes | The macros of the clusters at or below this path; `""` matches every macro. A path that holds no cluster is `BLK0028`. |
| `anchor` | `block` or `die` | yes | `block`: the macro moves and mirrors with its block. `die`: it keeps its position and orientation; its block's shape must still hold it (`BLK0042`). |

## `[[macro_array]]`

Macros laid out as regular arrays, replacing their positions in the base part and fixing them there (`node_fixed` is 1; the note `BLK0070` counts the macros that were movable in the base part). The macros an array takes fill its islands in order, each island row by row from its corner: in the order of their names when the netlist part has node names (byte order, ties by node), else in node order. The note `BLK0065` names the first and the last macro of each island. A macro that two arrays take goes to the first.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `block` | string | yes | The block the macros belong to (`BLK0029` for a path that is no block of the file); its shape must hold them. |
| `path` | string | yes | The macros of the clusters at or below this path, which is the block path or below it (`BLK0030`). |
| `size_um` | `[w, h]` | no | Only the macros of this width and height (`BLK0030` when not above 0). Absent: every macro under `path`. |
| `anchor` | `block` or `die` | yes | `block`: islands relative to the lower-left corner of the block in `N`, moving and mirroring with it. `die`: islands in die coordinates. |
| `island` | array of tables | yes | One or more islands, below (`BLK0031` for none). |

### `[[macro_array.island]]`

| Key | Type | Required | Meaning |
|---|---|---|---|
| `at_um` | `[x, y]` | yes | The corner point the island grows from. |
| `corner` | `sw`, `se`, `nw` or `ne` | yes | Which corner of the island `at_um` is; columns grow away from it along x and rows along y. |
| `rows` | integer, 1 or more | yes | Rows. |
| `cols` | integer, 1 or more | yes | Columns. |
| `pitch_um` | `[x, y]`, above 0 | one of `pitch_um`, `channel_um`, `xs_um` with `ys_um` | The step from one place to the next. |
| `channel_um` | `[x, y]`, 0 or more | one of `pitch_um`, `channel_um`, `xs_um` with `ys_um` | The gap between neighbouring macros; the step is the macro size plus the gap. |
| `xs_um` | array of numbers | one of `pitch_um`, `channel_um`, `xs_um` with `ys_um` | The offset of each column from `at_um`, one per column, from 0, strictly ascending. |
| `ys_um` | array of numbers | with `xs_um` | The offset of each row, one per row, from 0, strictly ascending. |
| `count` | integer from 1 to `rows * cols` | no | The places filled. Absent: `rows * cols` (note `BLK0061`). |
| `mirror` | `none`, `cols` or `rows` | yes | `cols`: every second column mirrored about the y axis; `rows`: every second row mirrored about the x axis. `cols` and `rows` need `orient`, the orientation the alternation starts from (`BLK0035`). |
| `orient` | orientation | no | The orientation of the first row and column, relative to the block in `N` with `anchor = "block"`, in die coordinates with `anchor = "die"`; `mirror` alternates from it. Absent: each macro's orientation relative to its block in the base part (its base orientation with the base block's mirror undone, or with the new block's mirror undone when the base part does not carry the block, so it keeps its orientation in die coordinates; for `anchor = "die"` its base orientation), note `BLK0062`; a turned one is then `BLK0050`. Resolving the result again with the same file changes nothing. |

A fault of the keys of an island (0 rows or columns, not exactly one way to step, `xs_um` without `ys_um`, offsets not one per column or row from 0 ascending, a negative `channel_um`, a `pitch_um` of 0 or less, a `count` of 0 or above `rows * cols`) is `BLK0031`. Against the macros: places that differ in number from the macros are `BLK0045`, macros of different sizes `BLK0046`, a step below the macro size `BLK0047`, and a place outside the shape of the array's block, outside the shape of the macro's own block (a block below the array's, when the macro is in one) or outside the die `BLK0048`.

## Resolve

[`blocks.resolve`](/reference/commands/blocks-resolve/) writes a floorplan part for the netlist part, from the file and the base floorplan part:

| Of the new part | From |
|---|---|
| `die`, `rows` and the `rows` column | The base part. |
| The block table | The blocks of the file in file order: id, path, parent, master, orientation, placed boxes, kind, density cap and routing. The blocks of the base part that the file does not have are left out (note `BLK0069`). |
| `box`, `box_set_start` | Set 0 is the die and set `b + 1` the rectangles of block `b`; `box_set_start` when a block has more than one rectangle. |
| `node_block`, `node_box` | The innermost block of each node's cluster (the block of the cluster path, else of its nearest scope), else -1 and set 0. A port belongs to no block. |
| `node_x`, `node_y`, `node_orient` | The base part, moved: a node of a block that the base part has with a bounding box of the same size and a mirror orientation moves from the base box and orientation to the new ones (the innermost such block, its own or an ancestor, carries it). A fixed node takes the mirror in its orientation, turned ones included; a movable node keeps its orientation. A macro anchored to the die keeps its position; a macro of an array takes its place. The base blocks that cannot carry (another size, a turned orientation, no box with area) are listed with the reason (note `BLK0067`). The footprint of a node is its width and height, swapped in a turned orientation. |
| `node_fixed` | The base part; the macros of arrays are fixed (note `BLK0070`). |
| `node_anchor` | 1 for a macro anchored to the die, by a rule or an array, in a block or not; written when any node is. The flags of the base part are replaced (note `BLK0072`). |
| `pin_fix_index`, `pin_fix_dx`, `pin_fix_dy` | The pins of every node in an orientation other than `N`, with their offsets in that orientation; an offset that does not fit 32 bits is `BLK0051`. The offsets of the base part are replaced (note `BLK0071`). |
| `blockage_box`, `blockage_cap` | One per rectangle of each block with a density cap, then the blockages of the file. The blockages of the base part are replaced (note `BLK0068`). |

Nothing is written when a check fails: a fixed node outside its block after it moved (`BLK0041`), a macro anchored to the die outside its block (`BLK0042`), a movable node that fits nowhere inside its block (`BLK0043`: no rectangle of its footprint lies inside the union of the rectangles of the shape, however the shape is cut), a node that leaves the 32-bit range when it moves (`BLK0044`), a pin offset out of range (`BLK0051`), or a block above its utilisation limit (`BLK0049`). `blocks.resolve` refuses an output folder that is the folder of the base part (`BLK0052`).

The utilisation of a block is the area of the movable nodes (cells and movable macros, not ports) of the block and its descendants, over the free area of its shape: the shape area less the area taken, where each point of the shape counts once with its strongest claim, fully under a fixed node of any block and otherwise with one minus the smallest density cap of the blockages of the file over it. A block's own `density_cap` (and that of any block) is not part of the limit check: it is a target for the placer, not area taken. A block with no free area and movable nodes is above any limit. Every block's figure is the note `BLK0063`; a hard block whose parent (or the top) has movable nodes of no block is the warning `BLK0066`; each macro rule's matches outside the arrays are the note `BLK0064` and each array's layout the note `BLK0065`.

## Example

```toml
format = "sc.blocks"
version = 1
max_utilisation = 0.8

[[master]]
name = "tile"
size_um = [400, 300]
routing = { policy = "over", h = 1.0, v = 0.5 }

[[block]]
path = "top/u0"
kind = "hard"
at_um = [0, 0]
master = "tile"
orient = "N"

[[block]]
path = "top/u1"
kind = "hard"
at_um = [400, 0]
master = "tile"
orient = "FN"

[[block]]
path = "top/ctl"
kind = "soft"
at_um = [0, 300]
boxes_um = [[0, 0, 800, 100], [0, 100, 200, 300]]
orient = "N"
density_cap = 0.7

[[blockage]]
box_um = [700, 500, 800, 600]
density_cap = 0.0

[[macro_rule]]
path = "top/ctl/io"
anchor = "die"

[[macro_array]]
block = "top/u0"
path = "top/u0/mem"
anchor = "block"

[[macro_array.island]]
at_um = [10, 10]
corner = "sw"
rows = 2
cols = 2
channel_um = [5, 5.5]
mirror = "cols"
orient = "N"
```
