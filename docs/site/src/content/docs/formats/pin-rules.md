---
title: Pin rule file
description: The TOML file of I/O pin rules that floorplan.pin_rules reads.
---

## Read and written

`floorplan.pin_rules` reads a pin rule file and stores its rules in the design (the `pin_rules` checkpoint section), replacing the rules stored before. Nothing writes the file; the rules travel in the checkpoint. The format is our own. The reader is `sc_pins::file` and the rule model is on the [pin rules](/design/floorplan/pin-rules/) design page.

## Round trip

None: there is no writer. A checkpoint keeps the rules as they were set, with ports by name and intervals in DBU.

## Form

The file is TOML. Every table and key below is the whole format: any other key or table, a missing required key or a value of the wrong type is `PIN0008`, which names the file, the position and the cause. A table kind that is not given has no rule of that kind; an empty file has no rule.

Ports are named as the top module has them: `name` for a scalar port, `name[bit]` for a bit of a vector port. A name with `*` (any run of characters, `[` and `]` included) or `?` (one character) is a pattern and takes every matching port in port order; any other name is the port itself. Each name or pattern must match a port (`PIN0009`). Positions along an edge are microns from the lower-left corner of the pin boundary: along x on the bottom and top edges, along y on the left and right edges. Each must be a whole number of DBU.

| Table | Key | Type | Required | Meaning |
|---|---|---|---|---|
| `geometry` (one) | `io_layers_horizontal` | list of layer names | yes | The layers of the left and right edges, as in `floorplan.init`. |
| | `io_layers_vertical` | list of layer names | yes | The layers of the bottom and top edges. |
| | `io_edge` | `"die"` or `"core"` | no | The boundary; not given: the die (note `PIN0001`). |
| | `io_min_spacing_tracks` | integer above 0 | no | The minimum spacing of two pins of one layer in tracks; not given: 2 (note `PIN0001`). |
| | `io_corner_keepout_um` | number, 0 or more | no | The corner keep-out; not given: 15 tracks of each layer, at most 1 micron (note `PIN0001`). |
| `group` (any) | `name` | string | yes | A name of its own among the groups. |
| | `ports` | list of names or patterns | yes | The ports, in order. |
| | `ordered` | boolean | yes | Whether the pins follow the list order counter-clockwise. |
| `region` (any) | `ports` | list of names or patterns | no | Ports kept inside the interval. |
| | `groups` | list of group names | no | Groups whose ports are kept inside the interval. At least one of `ports` and `groups`. |
| | `edge` | `"bottom"`, `"right"`, `"top"` or `"left"` | yes | The edge. |
| | `from_um`, `to_um` | numbers | yes | The interval, ends included; `0 <= from_um < to_um`. |
| `mirror` (any) | `ports` | list of names or patterns | yes | Exactly two ports, on opposite edges at the same position along the edge. |
| `exclude` (any) | `edge`, `from_um`, `to_um` | as `region` | yes | An interval that holds no pin. |
| `layer` (any) | `ports`, `groups` | as `region` | no | The ports or groups the rule applies to; at least one. |
| | `layers` | list of layer names | yes | The layers the pins may use, each in a pin layer list, none twice. |

The `geometry` table replaces the pin geometry that `floorplan.init` stored; without it the stored geometry stays. `floorplan.init` stores its own geometry again when it runs after the rules.

## Checks

| Code | Check |
|---|---|
| `PIN0005` | A `geometry` value out of range (an empty layer list, a layer named twice, a spacing of 0, a keep-out below 0). |
| `PIN0008` | The text is not TOML or not of the form above. |
| `PIN0009` | A name or pattern that matches no port of the top module. |
| `PIN0010` | A port in two groups, two `region` tables, two `mirror` tables or two `layer` tables, or twice in one. |
| `PIN0011` | A value out of range: an empty or reversed interval, a value that is not a whole number of DBU, a group without a name, a name used twice, a group without ports, a `region` or `layer` table without ports and groups, a `mirror` table that does not name exactly two ports, a `layer` table without layers or with one twice. |
| `PIN0012` | A group name that no `group` table defines. |
| `PIN0013` | A layer of a `layer` table that is in neither pin layer list. |
| `PIN0014` | Rules that contradict each other: an interval that excluded intervals cover, an interval on an edge with none of the layers of the port's layer rule, members of one group in intervals on different edges, a mirrored pair in one group, a mirrored pair in intervals that are not on opposite edges. |
| `PIN0015` | A `layer` table and no pin layer lists (neither `floorplan.init` nor a `geometry` table set them). |
| `PIN0016` | With a die: an interval with fewer slots (on the layers its ports may use, without the excluded intervals) than ports. |

## Example

```toml
[[group]]
name = "data_in"
ports = ["d[0]", "d[1]", "d[2]", "d[3]"]
ordered = true

[[region]]
groups = ["data_in"]
edge = "left"
from_um = 2.0
to_um = 20.0

[[mirror]]
ports = ["tx_p", "tx_n"]

[[layer]]
ports = ["clk"]
layers = ["met2"]

[[exclude]]
edge = "top"
from_um = 0.0
to_um = 5.0
```

Code: `crates/sc-pins/src/file.rs`. The codes with prefix `PIN` are in the [code reference](/reference/codes/).
