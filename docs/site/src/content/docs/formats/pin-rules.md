---
title: Pin rule file
description: The TOML file of I/O pin rules and I/O ring rules that floorplan.pin_rules reads.
---

## Read and written

`floorplan.pin_rules` reads a pin rule file and stores its rules, the pin rules and the I/O ring rules, in the design (the `pin_rules` checkpoint section), replacing the rules stored before. Nothing writes the file; the rules travel in the checkpoint. The format is our own. The reader is `sc_pins::file` and the rule model is on the [pin rules](/design/floorplan/pin-rules/) design page.

## Round trip

None: there is no writer. A checkpoint keeps the rules as they were set, with ports by name and intervals and positions in DBU.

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

### I/O tables

The I/O tables describe a ring of pad cells. Guides are named by a string; the guides are `bottom`, `right`, `top` and `left`, each a full side of the die at `offset_um` inside the die edge, and a later kind of guide needs no new key. Positions along a guide are microns from its start, counter-clockwise as for pins. A port with a pad (a pad port) is a top port whose net reaches a signal pad; the pin steps leave it alone, so it is in none of the pin rule tables above. Any I/O table needs the `io` table.

The library's supply domain of a pad is a hint. `io_supply_nets` and `io_supply` decide which pad feeds which net and whether the core and I/O grounds are separate nets or one net (give both roles the same net name).

| Table | Key | Type | Required | Meaning |
|---|---|---|---|---|
| `io` (one) | `offset_um` | number, 0 or more | yes | The die edge to the outer edge of the I/O cells, for every guide. |
| | `slot_um` | number above 0 | no | The position grid. Not given: the width of the site that the pads name, else the width of the narrowest filler (note `PIN0058`), else an error (`PIN0057`). A multiple of the derived grid, else `PIN0059`. |
| `io_cells` (one) | `corner`, `bond_pad`, `core_power`, `core_ground`, `io_power`, `io_ground` | cell name | where the library leaves the role ambiguous | Names the cell for a role. The cell must be an I/O cell whose role (decided, or one of its candidates) is that role. |
| | `fillers` | list of cell names | no | The fillers, none twice. |
| `io_supply_nets` (one) | `core_power`, `core_ground`, `io_power`, `io_ground` | net name | for each role an `io_supply` uses | The net that pads of the role feed. A power and a ground role cannot share a net; two roles of one kind can. |
| `io_group` (any) | `name` | string | yes | A name of its own among the I/O groups. |
| | `guide` | guide name | yes | The guide the pads sit on. |
| | `ports` | list of names or patterns | yes | The pad ports, in order; a port is in one `io_group` or `io_pad`. |
| | `ordered` | boolean | yes | Whether the pads follow the list order counter-clockwise. |
| | `spacing` | `"even"`, `"packed"` or `"pitch"` | yes | The free length spread equally, from the start (or `from_um`) with no gap, or every `pitch_um`. |
| | `pitch_um` | number above 0 | with `pitch` only | The pitch. |
| | `from_um`, `to_um` | numbers | no | The interval of the guide the group stays in; `0 <= from_um < to_um`. |
| `io_pad` (any) | `port`, `guide`, `at_um` | name, guide name, number | yes | One pad port at an absolute position. `port` is one port. |
| `io_supply` (any) | `name` | string | yes | The name of the new supply pad instance; no instance of the top module has it. |
| | `role` | `"core_power"`, `"core_ground"`, `"io_power"` or `"io_ground"` | yes | The role. |
| | `guide` | guide name | yes | The guide. |
| | `after`, `at_um` | pad port or supply pad name, or number | exactly one | The place: directly after that pad (a port of an ordered group, an `io_pad`, or another `io_supply`, on the same guide, followed by one supply pad only), or an absolute position. |

Positions (`at_um`, `from_um`, `to_um`, `pitch_um`) are multiples of the position grid, and so are the widths of the named corner, filler and supply pad cells. A supply role that an `io_supply` uses and `io_cells` does not name takes the one supply pad whose Liberty supplies decide it, when no other pad could fill the role; with several decided pads, or with any LEF-only candidate besides, the file must name the cell (`PIN0063`).

### Placing the pads (`floorplan.place_pads`)

`floorplan.place_pads` places the signal pads of the pad ports and creates the supply pads of the `io_supply` rows. All placed pads are fixed. A pad port is found from the netlist: the net of the port reaches the outer pin of a signal pad instance of the top module. The outer pin is the only pin that Liberty marks `is_pad` (supply pins aside), else the only signal pin of the cell; anything else is `FLP0082`.

- **Guides.** `bottom`, `right`, `top` and `left` are full sides of the die, the pad edge at `offset_um` inside the die edge. A position is the distance in microns along the guide from its start, counter-clockwise: the bottom guide from the lower-left corner to the right, the right guide from the lower-right corner up, the top guide from the upper-right corner to the left, the left guide from the upper-left corner down. It names the end of the pad that is nearest to the start. (The intervals of the pin tables above are measured from the lower-left corner on every edge; the I/O positions follow the guide.) Corner cells are not reserved: leave room with `from_um` or `at_um`.
- **Order of placement.** Pads at absolute positions (`io_pad`, `io_supply` with `at_um`) first, then each group in the order of its list. `even` spreads the free length of the interval into equal gaps before, between and after the pads (each position rounded down to the grid, never before the end of the pad before it), `packed` places pads from the start of the interval with no gap (the next grid position after the previous pad), `pitch` places pad `k` at `from_um + k * pitch_um`. A group needs `ordered = true` (`FLP0084`).
- **`after`.** A supply pad after a pad (a port of a group, an `io_pad`, or another supply pad) goes at the next grid position after the end of that pad, so it abuts the pad when the pad ends on the grid. The pad and the supply pads that follow it are one unit: a group spreads units, so a supply pad is never between the unit and its next pad by the spacing.
- **Orientation.** A pad is turned, without mirroring, so that its bond pad faces the die edge. The side of the drawn cell that holds the bond pad is where the shapes of its pad pin lie (the pins Liberty marks `is_pad`, else the outer pin of a signal pad, else every pin of a supply pad); a box in the middle is `FLP0093`. For a cell drawn with the bond pad on the north side (the `sky130_ef_io` pads) that is `S` on the bottom guide, `E` on the right, `N` on the top and `W` on the left; a cell drawn the other way is turned the other way.
- **Supply pads.** One instance per row, named by the row, of the cell of its role (named in `io_cells`, else the single pad the library decides; checked again, `PIN0051`, `PIN0052`, `PIN0054`, `PIN0063`). The pin rule record lists the instances the I/O steps made with their cell, and an instance on the list with that cell is the pad of the row of its name: a second run moves it instead of making it again, a row that is gone from the file loses its pad on the next run, and reading the same file again does not count it as taken. A same-named instance that the steps did not make, or whose cell is not the recorded one, is `PIN0050`, checked again at placement. The supply pins of the new instances are connected to nothing.
- **Checks against the netlist.** A stored rule whose port is gone is `PIN0009`. A rule for a port without a pad is `FLP0080`, a pad port without a rule `FLP0081` (no automatic order is built).
- **Fit.** The pads of a group beyond its interval are `FLP0085` with the length needed and available, overlapping pads `FLP0086`, a pad outside the guide `FLP0087`. `require = "report"` leaves such a guide as it is, places the others and gives one note `FLP0088`.

| Code | Meaning |
|---|---|
| `FLP0080` to `FLP0093` | The codes of `floorplan.place_pads`; see the code reference. |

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
| `PIN0044` | An I/O table and no `io` table. |
| `PIN0045` | A guide name that is not a guide; the message lists them. |
| `PIN0046` | An I/O value out of range or a malformed entry: an offset, grid, position or pitch that is not a finite whole number of DBU, below 0 or reversed, an empty or repeated name, a group without ports, `pitch_um` and `spacing` that do not go together, an `io_supply` with both or neither of `after` and `at_um`, an `io_pad` that matches more than one port, empty or repeated `fillers`, an empty net name. |
| `PIN0047` | An `after` that names the supply pad itself, an unknown name, a pad on another guide, a port of an unordered group, a pad that another supply pad already follows, or a chain that leads back. |
| `PIN0048` | A pad port in two I/O rules. |
| `PIN0049` | A pad port that is also in a `group`, `region`, `mirror` or `layer` table. |
| `PIN0050` | A supply pad with the name of an instance of the top module that the I/O steps did not make. |
| `PIN0051` | An `io_cells` name that is not an I/O cell of the library set. |
| `PIN0052` | An `io_cells` name whose role is not the named one: decided as another role, not among its candidates, or without a pin of the polarity. The message gives both. |
| `PIN0053` | Warning: `io_cells` names a cell as a core supply pad and the library puts its supplies of that polarity in the I/O ring. The rule file decides; the message names both. |
| `PIN0054` | A role an `io_supply` uses, no cell named in `io_cells`, and no supply pad in the library that could fill it. |
| `PIN0055` | A role an `io_supply` uses and no net for it in `io_supply_nets`. |
| `PIN0056` | A power role and a ground role with one net, or a supply net with the name of a pad port. |
| `PIN0057` | No position grid: no site, no filler and no `slot_um`, or pads on sites of different widths and no `slot_um`. |
| `PIN0058` | Note: the grid is the width of the narrowest filler. |
| `PIN0059` | A `slot_um` that is not a multiple of the width of every pad site (or of the narrowest filler when the pads name no site). |
| `PIN0060` | A pad position, pitch, or interval start or end that is not a multiple of the grid. |
| `PIN0061` | A supply pad with the name of a pad port. |
| `PIN0062` | A library with a database unit that cannot convert microns (a fault of the library). |
| `PIN0063` | A role an `io_supply` uses, no cell named in `io_cells`, and several supply pads that fit, or only pads with no Liberty supplies (a LEF power or ground pin is no proof of one role). The message lists them. |
| `PIN0064` | A corner, filler or supply pad named in `io_cells` whose width is not a multiple of the position grid. |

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

A ring on the sky130 I/O library (cell names from the pinned `sky130_ef_io` files; the pads there have no site, so the grid is the narrowest filler):

```toml
[io]
offset_um = 0.0

[io_cells]
corner = "sky130_ef_io__corner_pad"
fillers = ["sky130_ef_io__com_bus_slice_20um", "sky130_ef_io__com_bus_slice_10um",
           "sky130_ef_io__com_bus_slice_5um", "sky130_ef_io__com_bus_slice_1um"]
core_power = "sky130_ef_io__vccd_lvc_clamped_pad"
core_ground = "sky130_ef_io__vssd_lvc_clamped_pad"
io_power = "sky130_ef_io__vddio_hvc_clamped_pad"
io_ground = "sky130_ef_io__vssio_hvc_clamped_pad"

[io_supply_nets]
core_power = "VDD"
core_ground = "VSS"
io_power = "VDDIO"
io_ground = "VSSIO"

[[io_group]]
name = "left_bus"
guide = "left"
ports = ["d[*]"]
ordered = true
spacing = "even"

[[io_pad]]
port = "clk"
guide = "top"
at_um = 400.0

[[io_supply]]
name = "vdd_l0"
role = "core_power"
guide = "left"
after = "d[7]"

[[io_supply]]
name = "vss_l0"
role = "core_ground"
guide = "left"
after = "vdd_l0"
```

Code: `crates/sc-pins/src/file.rs` and `crates/sc-pins/src/io.rs`. The codes with prefix `PIN` are in the [code reference](/reference/codes/).
