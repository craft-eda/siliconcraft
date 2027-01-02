---
title: Placement bundle
description: The netlist, floorplan and result parts of a placement problem, each a JSON manifest plus raw column files.
---

## Read and written

The placement bundle carries a placement problem and its result to a program that has none of our libraries. It has three parts: the netlist part (`sc.place.netlist` version 1), the floorplan part (`sc.place.floorplan` version 1) and the result part (`sc.place.result` version 1). Each part is one directory with a JSON manifest and one file per column. The format is our own. The reader and the writer of every part are `sc_bundle` (`Netlist`, `NetlistWriter`, `Floorplan`, `FloorplanWriter`, `PlaceResult`, `ResultWriter`); no command reads or writes a bundle yet. The [placement bundle](/design/placement/placement-bundle/) design page says why the format looks like this.

## Round trip

A part that the writer wrote reads back to the same columns, header and hashes. Writing the same columns twice gives the same bytes, so the same manifest hash.

## Parts and hashes

```mermaid
flowchart TD
  n["netlist part<br/>netlist.json"]
  f["floorplan part<br/>floorplan.json"]
  r["result part<br/>result.json"]
  f -- "netlist: hash of netlist.json" --> n
  r -- "netlist: hash of netlist.json" --> n
  r -- "floorplan: hash of floorplan.json" --> f
```

- The hash of a part is the blake3 hash of the bytes of its manifest. The manifest names the hash of each column file, so the manifest hash covers the whole part.
- A floorplan part names its netlist part by that hash, and a result part names its netlist and floorplan parts. `Floorplan::check_netlist` and `PlaceResult::check_parts` refuse parts that do not belong together (`BND0011`). A new floorplan for the same netlist does not change the netlist part.
- Node `i` is the same node in every part: the order of the nodes is the order of the source, and it is the identity.
- Lengths and positions are integer database units; `dbu_per_um` of the netlist part gives the unit. A position is the lower-left corner of a node, and a pin offset is from the lower-left corner of its node in orientation `N`.

## Manifest

A manifest is a JSON object of at most 256 MiB (`MANIFEST_CAP`). Every field below is required unless it says "optional"; a field whose type allows `null` is required too and says "none" with `null`. A missing field, an unknown field or a value of the wrong type is `BND0001`, a `format` or `version` the reader does not know is `BND0002`.

| Field | Part | Type | Meaning |
|---|---|---|---|
| `format` | all | string | `sc.place.netlist`, `sc.place.floorplan` or `sc.place.result`. |
| `version` | all | integer | `1`. |
| `columns` | all | object | One entry per column file, by column name (see [Columns](#columns)). |
| `dbu_per_um` | netlist | integer above 0 | Database units per micron (`BND0015` for 0). |
| `counts` | netlist | object | `nodes`, `nets`, `pins`, `clusters`: the counts that give the length of every column. |
| `clusters` | netlist | list | `{ name, path }` per cluster, in id order: the name in the source and the hierarchy path, `/` separated. Its length is `counts.clusters` (`BND0015`). |
| `netlist` | floorplan, result | string | The hash of the netlist part, 64 lower-case hex digits (`BND0015` for any other text). |
| `die` | floorplan | `[x0, y0, x1, y1]` | The die, with `x0 < x1` and `y0 < y1` (`BND0015`). |
| `rows` | floorplan | object or `null` | Uniform rows: `height`, `site` (site width and step), `count`, `x0`, `y0` (the first row), `sites` (per row); `height` and `site` above 0 (`BND0015`). `null` when the `rows` column gives rows one by one, or the part has no rows. |
| `blocks` | floorplan | list | The block table, see below. |
| `floorplan` | result | string | The hash of the floorplan part. |
| `metrics` | result | object | Any values the placer reports, by name. |
| `files` | result | object, optional | Extra files by name: `{ file, blake3, bytes }` each. |
| `trace` | result | string or file entry, optional | The trace file: a name of `files`, or a file entry that is then a file of that name. A name that `files` does not have, or an entry that differs from the one of that name, is `BND0015`. |

A block of the floorplan part:

| Field | Type | Meaning |
|---|---|---|
| `id` | integer | Its index in the table (`BND0015` otherwise); `node_block` holds it. |
| `path` | string | The hierarchy path. |
| `parent` | integer or `null` | The id of the enclosing block, `null` for none. An id past the table and parents that form a cycle are `BND0015`. |
| `master` | string or `null` | The master the block is an instance of, `null` for none. |
| `orient` | `"N"`, `"S"`, `"E"`, `"W"`, `"FN"`, `"FS"`, `"FE"` or `"FW"` | The orientation, as in DEF. |
| `boxes` | list of `[x0, y0, x1, y1]` | One box for a rectangle, more for a rectilinear block; a box with `x0 > x1` or `y0 > y1` is `BND0015`. |
| `kind` | `"hard"` or `"soft"` | Hard: its members inside and no other node. Soft: its members inside, other nodes allowed. |
| `density_cap` | number or `null` | The highest density of cells in the block, from 0 to 1 (`BND0015`); `null` for none. |
| `routing` | object or `null` | `{ "policy": "closed" }`: nets of other blocks go around it. `{ "policy": "feedthrough", "h", "v" }`: they may cross, `h` nets per micron of the block height from west to east and `v` per micron of its width from south to north. `{ "policy": "over", "h", "v" }`: they may pass above, with the same capacities. `h` and `v` are numbers of 0 or more (`BND0015`). `null`: no policy stated. |

## Columns

A column entry is `{ file, dtype, len, blake3 }`: the file name in the part directory, the element type (`i32`, `u32`, `u64`, `u8` or `f32`), the number of elements and the blake3 hash of the file. A column file is the elements in little-endian order with nothing before or after them, so its size is `len` times the element size. The writer names the file `<column>.bin`.

Every column of a part is in the table of its part. A column that the table does not have is `BND0012`; a required column that is missing is `BND0003`, and so is a column given without the columns marked as its companions.

### Netlist part

| Column | Dtype | Length | Required | Meaning |
|---|---|---|---|---|
| `node_w`, `node_h` | i32 | nodes | yes | Width and height in orientation `N`. |
| `node_kind` | u8 | nodes | yes | 0 cell, 1 macro, 2 port. |
| `node_cluster` | i32 | nodes | yes | The cluster, -1 for none. |
| `net_start` | u64 | nets + 1 | yes | The pins of net `k` are `net_start[k]` up to `net_start[k + 1]`. |
| `pin_node` | u32 | pins | yes | The node of each pin. |
| `pin_dx`, `pin_dy` | i32 | pins | yes | The pin offset from the lower-left corner of its node, in orientation `N`. |
| `net_weight` | f32 | nets | no | The weight of each net; absent means every weight is 1. |
| `node_name_start` | u64 | nodes + 1 | with `node_name_bytes` | The name of node `i` is the bytes `node_name_start[i]` up to `node_name_start[i + 1]` of `node_name_bytes`. |
| `node_name_bytes` | u8 | any | with `node_name_start` | The bytes of the node names. |

### Floorplan part

| Column | Dtype | Length | Required | Meaning |
|---|---|---|---|---|
| `node_x`, `node_y` | i32 | nodes | yes | The lower-left corner: the start position of a movable node, the position of a fixed one. |
| `node_fixed` | u8 | nodes | yes | 1 for a fixed node, else 0. |
| `node_orient` | u8 | nodes | yes | The orientation code, see below. |
| `node_box` | u32 | nodes | yes | The box set the node must lie in; set 0 is the die. |
| `box` | i32 | 4 per box, at least one | yes | The boxes, `x0, y0, x1, y1` each; box 0 is the die. |
| `node_block` | i32 | nodes | yes | The innermost block of the node, -1 for none. |
| `box_set_start` | u32 | sets + 1, 2 to boxes + 1 | no | Box set `s` is the boxes `box_set_start[s]` up to `box_set_start[s + 1]`. Absent: set `s` is box `s`. |
| `pin_fix_index` | u64 | any | with `pin_fix_dx`, `pin_fix_dy` | Pins whose offsets the next two columns replace (the pins of mirrored macros), strictly increasing. |
| `pin_fix_dx`, `pin_fix_dy` | i32 | as `pin_fix_index` | with `pin_fix_index` | The offsets that replace those of the netlist part. |
| `blockage_box` | i32 | 4 per blockage | with `blockage_cap` | The blockages, `x0, y0, x1, y1` each. |
| `blockage_cap` | f32 | blockages | with `blockage_box` | The highest density in each blockage; 0 keeps every cell out. |
| `rows` | i32 | 4 per row | no | Rows one by one, `x0, y0, x1, y1` each, when they are not uniform. |
| `node_anchor` | u8 | nodes | no | 1 for a node anchored to the die: it keeps its position when its block moves. Absent: no node is. |

The orientation codes of `node_orient` are the on-disk encoding:

| Code | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 |
|---|---|---|---|---|---|---|---|---|
| Orientation | N | FN | FS | S | W | FW | E | FE |

Codes 0 to 3 are the mirror set: bit 0 mirrors about the y axis and bit 1 about the x axis. `sc_bundle::orient_code` and `orient_of_code` map them to `craft_core::geom::Orient`.

### Result part

| Column | Dtype | Length | Required | Meaning |
|---|---|---|---|---|
| `pos_x`, `pos_y` | i32 | nodes | yes | The placed lower-left corner of every node. |

An extra file of `files` is any bytes; `PlaceResult::read_file` reads it and checks its size and hash.

## Checks

A reader checks a column before it uses a value of it, in this order, and stops at the first failure:

1. The dtype is the one of the table (`BND0006`).
2. The manifest length is the length the part counts give (`BND0004`; also for a box column that is not a multiple of 4).
3. The file name is a plain name: not empty, not `.` or `..`, only `A-Z a-z 0-9 . _ -` (`BND0008`).
4. The hash is 64 lower-case hex digits (`BND0015`).
5. The file is a regular file (`BND0017`; a pipe, a device or a folder is refused before it is opened), and its size is the length times the element size (`BND0013`). Only then is memory taken, the size of the file. A count that does not fit the index type or the host is `BND0009`.
6. The bytes have the hash of the manifest (`BND0005`), and the file did not grow while it was read (`BND0013`). Nothing past the size is read.
7. The values refer inside their targets and are in range (`BND0010`): every CSR starts at 0, never decreases and ends at its count; pin nodes, clusters, box sets and blocks are in range; kinds are at most 2, orientation codes at most 7, fixed and anchor flags at most 1, `pin_fix_index` increases and `box_set_start` has no empty set and a die set of one box; node sizes are 0 or more; the boxes of `box`, `blockage_box` and `rows` have `x0 <= x1` and `y0 <= y1`; net weights are numbers of 0 or more and blockage caps numbers from 0 to 1. The message names the first bad entry. An empty `box` column is `BND0004`.

A file that cannot be opened or read is `BND0007`. A writer refuses more or fewer values than the length it was given (`BND0014`), and writes each file under a temporary name (`<name>.part`) that it syncs and renames into place once the count is met; a writer dropped before that removes its temporary file. The manifest is written last, the same way. An extra file of a result may not take the name of a file of the part (`result.json`, `pos_x.bin`, `pos_y.bin`, a name ending in `.part`; `BND0018`). Every code means one thing; the [code reference](/reference/codes/) explains each one.

The columns are read in parallel where they are large: every column of the netlist part at once, the six node columns of the floorplan part at once and then its other columns one after the other, and both columns of the result part at once. Each hash runs on all threads. When several things are bad, the error is the first in the order the reader works, which is fixed, so it is the same at any thread count:

- The manifest first: its size and JSON, the format and version, the column table, the hashes of the parts it belongs to, then, for a floorplan, the die, the rows and the block table.
- Then the columns, in groups. A group read at once (the netlist columns; the six node columns of the floorplan; the two result columns) reports the first column of the group in the order of its table that fails steps 1 to 6. The value checks (step 7) of a column run after its group is read, so a column that fails steps 1 to 6 can be reported before an earlier column whose values are out of range.
- The floorplan part works in this order: the six node columns; `box`; `pin_fix_index`, `pin_fix_dx` and `pin_fix_dy`; `blockage_cap` and `blockage_box`; `rows`; the values of `box`, `blockage_box`, `blockage_cap` and `rows`; `node_anchor` and its values; `box_set_start` and its values; the values of `node_box`, `node_fixed`, `node_orient` and `node_block`; last, that `pin_fix_index` increases.

An open part holds its columns in memory, as large as the files on disk, and nothing else of their size. The memory a reader takes is the size of the files the manifest names, after their sizes are checked against the manifest and the part counts: no count read from a file sizes an allocation, but a part of 3 GiB on disk takes 3 GiB to open. A reader therefore trusts the folder of a part to be no larger than its user means to open; a caller that opens a part of unknown origin reads its header first (`NetlistHeader::read`, `Floorplan::read_info`, `PlaceResult::read_info`, each with the column table: file, dtype and length of each column) and checks the counts and the lengths against its own limit. The length of a column marked `any` is bounded by no count of the part, only by that limit of the caller. A length whose memory this host cannot reserve is `BND0009`, not an abort.
