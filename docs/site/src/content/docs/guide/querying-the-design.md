---
title: Querying the design
description: Find objects by kind and name pattern, describe one object with its connections, pins, children and wires, from a flow and over the command route of sc serve.
requires: getting-started
sidebar:
  order: 3
---

Two commands answer questions about the objects of a design. `design.find` says which objects: by kind and name pattern, counted or listed in pages. `design.object` describes one object and adds the parts you ask for. The workstation asks the same two commands over the command route of `sc serve`, so what a panel shows is what these examples print. The design is the netlist and placement of [Getting started](/guide/getting-started/). The decision behind the commands is on the [design queries](/design/tools-and-ui/design-queries/) page and the fields of each kind are in the [field reference](/reference/design-fields/).

Each step of a flow is one command with its parameters. On the route the same parameters are the JSON body of `POST /v1/{content id}/cmd/design.find` (or `design.object`); a `GET` with the parameters in the query string answers the same. Run every command from the repository root. This flow loads the library and the design, then has one step for each question below; `--to` stops after one step and `--print-output` prints what that step answered:

```toml write title="out/query.toml"
[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "find"
command = "design.find"
params = { kind = "instance", name = "f*", limit = 3 }

[[step]]
path = "fuzzy"
command = "design.find"
params = { kind = ["instance", "net"], name = "f1", match = "fuzzy", limit = 3 }

[[step]]
path = "count"
command = "design.find"
params = { kind = ["instance", "net"], name = "*f*", count = true }

[[step]]
path = "page"
command = "design.find"
params = { kind = ["instance", "net"], name = "*f*", limit = 2, after = "inst:f1" }

[[step]]
path = "instance"
command = "design.object"
params = { ref = "inst:f0" }

[[step]]
path = "connections"
command = "design.object"
params = { ref = "inst:f0", include = "connections", limit = 2, nearest = 2 }

[[step]]
path = "children"
command = "design.object"
params = { include = "children", limit = 3 }

[[step]]
path = "pins"
command = "design.object"
params = { ref = "net:clk", include = "pins", limit = 3 }

[[step]]
path = "shapes"
command = "design.object"
params = { ref = "net:clk", include = "shapes", within = [0, 0, 20000, 20000] }
```

## Find objects by name

`kind` is one kind (`module`, `instance`, `net`, `pin`, `port`) or a list; without it all kinds are searched. `name` is a pattern with `*` for any text, `?` for one character and `\` as the escape. A plain text matches only that exact name, so `*f0*` finds the names that contain `f0`. A pin is `instance/pin`. Every item has its kind, row, full name and a typed reference that `design.object` takes. The order is the kind (module, instance, net, pin, port) and then the name in byte order. A name without a wildcard is one lookup in the name index; `f*` walks only the names under `f`; a pattern that starts with `*` walks the whole index under the work budget. When more match than `limit`, `next` is the cursor, the reference of the last item, to pass as `after`:

```sh run
target/debug/sc run out/query.toml --to find --print-output --run-dir out/q-find
```

```json out
✓ load
✓ netlist
✓ place
✓ find
{
  "items": [
    {
      "kind": "instance",
      "id": 4,
      "name": "f0",
      "ref": "inst:f0",
      "module": "top"
    },
    {
      "kind": "instance",
      "id": 5,
      "name": "f1",
      "ref": "inst:f1",
      "module": "top"
    },
    {
      "kind": "instance",
      "id": 6,
      "name": "f2",
      "ref": "inst:f2",
      "module": "top"
    }
  ],
  "next": "inst:f2"
}
```

The route request is `{"kind": "instance", "name": "f*", "limit": 3}`.

## Fuzzy search

`match = "fuzzy"` is for a search box: `name` is typed text and its characters in order anywhere in the full name are a match. Case is ignored unless the text has an upper-case letter. The answer is the best `limit` matches, best first, each with its `score` and the `positions` of the matched characters, so a client can highlight them. A fuzzy answer has no cursor and no `count`; `cut` is true when the work budget stopped a walk, so a better match may be missing:

```sh run
target/debug/sc run out/query.toml --to fuzzy --print-output --run-dir out/q-fuzzy
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
{
  "items": [
    {
      "kind": "instance",
      "id": 5,
      "name": "f1",
      "ref": "inst:f1",
      "module": "top",
      "score": 59,
      "positions": [
        0,
        1
      ]
    }
  ],
  "next": null
}
```

The route request is `{"kind": ["instance", "net"], "name": "f1", "match": "fuzzy", "limit": 3}`.

## Count and page

`count = true` gives the number of matches and no items. A page has at most 1000 items. The cursor is the reference of the last item, so it stays valid while the design does not change. A walk that needs more than the work budget (`work`, or the bound of the server) in keys and transitions is stopped with its own code instead of being slow.

```sh run
target/debug/sc run out/query.toml --to count --print-output --run-dir out/q-count
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
{
  "items": [],
  "next": null,
  "count": 4
}
```

The next page starts after the reference of the last item of the one before:

```sh run
target/debug/sc run out/query.toml --to page --print-output --run-dir out/q-page
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
{
  "items": [
    {
      "kind": "instance",
      "id": 6,
      "name": "f2",
      "ref": "inst:f2",
      "module": "top"
    },
    {
      "kind": "instance",
      "id": 7,
      "name": "f3",
      "ref": "inst:f3",
      "module": "top"
    }
  ],
  "next": null
}
```

## Describe one object

`design.object` takes a typed reference (`inst:`, `net:`, `pin:`, `port:`, `module:` and the name), or `kind` and `id`, or nothing for the top module. It always gives the kind, row, name, reference, the box of a placed instance and the fields of its kind:

```sh run
target/debug/sc run out/query.toml --to instance --print-output --run-dir out/q-instance
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
✓ instance
{
  "kind": "instance",
  "id": 4,
  "name": "f0",
  "ref": "inst:f0",
  "has_children": false,
  "rect": [
    460,
    2720,
    7820,
    5440
  ],
  "fields": [
    {
      "name": "module",
      "value": "top"
    },
    {
      "name": "master_kind",
      "value": "library_cell"
    },
    {
      "name": "master",
      "value": "sky130_fd_sc_hd__dfxtp_1"
    },
    {
      "name": "status",
      "value": "placed"
    },
    {
      "name": "orientation",
      "value": "FS"
    },
    {
      "name": "x",
      "value": "460"
    },
    {
      "name": "y",
      "value": "2720"
    }
  ]
}
```

`include` adds parts, one or a list; `limit` and `after` page the part you asked for. `connections` lists, for each pin of an instance, the net and the other pins of the net with their places, nearest first (`nearest` limits them):

```sh run
target/debug/sc run out/query.toml --to connections --print-output --run-dir out/q-connections
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
✓ instance
✓ connections
{
  "kind": "instance",
  "id": 4,
  "name": "f0",
  "ref": "inst:f0",
  "has_children": false,
  "rect": [
    460,
    2720,
    7820,
    5440
  ],
  "fields": [
    {
      "name": "module",
      "value": "top"
    },
    {
      "name": "master_kind",
      "value": "library_cell"
    },
    {
      "name": "master",
      "value": "sky130_fd_sc_hd__dfxtp_1"
    },
    {
      "name": "status",
      "value": "placed"
    },
    {
      "name": "orientation",
      "value": "FS"
    },
    {
      "name": "x",
      "value": "460"
    },
    {
      "name": "y",
      "value": "2720"
    }
  ],
  "connections": {
    "items": [
      {
        "pin": {
          "pin": {
            "kind": "pin",
            "id": 24,
            "name": "CLK",
            "bit": null
          },
          "owner": {
            "kind": "instance",
            "id": 4,
            "name": "f0"
          },
          "x": 725,
          "y": 4140,
          "no_point": null,
          "dir": "load",
          "rect": [
            460,
            2720,
            7820,
            5440
          ]
        },
        "net": {
          "id": 0,
          "name": "clk"
        },
        "others": [
          {
            "pin": {
              "kind": "pin",
              "id": 38,
              "name": "CLK",
              "bit": null
            },
            "owner": {
              "kind": "instance",
              "id": 6,
              "name": "f2"
            },
            "x": 725,
            "y": 6740,
            "no_point": null,
            "dir": "load",
            "rect": [
              460,
              5440,
              7820,
              8160
            ]
          },
          {
            "pin": {
              "kind": "port",
              "id": 0,
              "name": "clk",
              "bit": null
            },
            "owner": {
              "kind": "module",
              "id": 0,
              "name": "top"
            },
            "x": 230,
            "y": 70,
            "no_point": null,
            "dir": "driver",
            "rect": null
          }
        ],
        "others_total": 4,
        "cut": true,
        "bbox": [
          230,
          70,
          8545,
          6740
        ]
      },
      {
        "pin": {
          "pin": {
            "kind": "pin",
            "id": 25,
            "name": "D",
            "bit": null
          },
          "owner": {
            "kind": "instance",
            "id": 4,
            "name": "f0"
          },
          "x": 1970,
          "y": 4250,
          "no_point": null,
          "dir": "load",
          "rect": [
            460,
            2720,
            7820,
            5440
          ]
        },
        "net": {
          "id": 10,
          "name": "r0"
        },
        "others": [
          {
            "pin": {
              "kind": "pin",
              "id": 5,
              "name": "X",
              "bit": null
            },
            "owner": {
              "kind": "instance",
              "id": 0,
              "name": "b0"
            },
            "x": 1620,
            "y": 1360,
            "no_point": null,
            "dir": "driver",
            "rect": [
              460,
              0,
              1840,
              2720
            ]
          },
          {
            "pin": {
              "kind": "pin",
              "id": 58,
              "name": "A",
              "bit": null
            },
            "owner": {
              "kind": "instance",
              "id": 9,
              "name": "u_nor"
            },
            "x": 1580,
            "y": 9680,
            "no_point": null,
            "dir": "load",
            "rect": [
              460,
              8160,
              1840,
              10880
            ]
          }
        ],
        "others_total": 2,
        "cut": false,
        "bbox": [
          1580,
          1360,
          1970,
          9680
        ]
      }
    ],
    "next": 2
  }
}
```

The route request for it is `{"ref": "inst:f0", "include": ["connections"], "limit": 2, "nearest": 2}`. `children` lists the instances in a module, or in an instance of a module; without a reference the object is the top module:

```sh run
target/debug/sc run out/query.toml --to children --print-output --run-dir out/q-children
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
✓ instance
✓ connections
✓ children
{
  "kind": "module",
  "id": 0,
  "name": "top",
  "ref": "module:top",
  "has_children": true,
  "rect": null,
  "fields": [
    {
      "name": "top",
      "value": "true"
    }
  ],
  "children": {
    "items": [
      {
        "kind": "instance",
        "id": 0,
        "name": "b0",
        "ref": "inst:b0",
        "module": "top",
        "has_children": false
      },
      {
        "kind": "instance",
        "id": 1,
        "name": "b1",
        "ref": "inst:b1",
        "module": "top",
        "has_children": false
      },
      {
        "kind": "instance",
        "id": 2,
        "name": "b2",
        "ref": "inst:b2",
        "module": "top",
        "has_children": false
      }
    ],
    "next": 3
  }
}
```

## Pins and wires of a net

`pins` lists the pins and ports of a net with place and direction:

```sh run
target/debug/sc run out/query.toml --to pins --print-output --run-dir out/q-pins
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
✓ instance
✓ connections
✓ children
✓ pins
{
  "kind": "net",
  "id": 0,
  "name": "clk",
  "ref": "net:clk",
  "has_children": false,
  "rect": null,
  "fields": [
    {
      "name": "module",
      "value": "top"
    }
  ],
  "pins": {
    "items": [
      {
        "pin": {
          "kind": "pin",
          "id": 24,
          "name": "CLK",
          "bit": null
        },
        "owner": {
          "kind": "instance",
          "id": 4,
          "name": "f0"
        },
        "x": 725,
        "y": 4140,
        "no_point": null,
        "dir": "load",
        "rect": [
          460,
          2720,
          7820,
          5440
        ]
      },
      {
        "pin": {
          "kind": "pin",
          "id": 31,
          "name": "CLK",
          "bit": null
        },
        "owner": {
          "kind": "instance",
          "id": 5,
          "name": "f1"
        },
        "x": 8545,
        "y": 4140,
        "no_point": null,
        "dir": "load",
        "rect": [
          8280,
          2720,
          15640,
          5440
        ]
      },
      {
        "pin": {
          "kind": "pin",
          "id": 38,
          "name": "CLK",
          "bit": null
        },
        "owner": {
          "kind": "instance",
          "id": 6,
          "name": "f2"
        },
        "x": 725,
        "y": 6740,
        "no_point": null,
        "dir": "load",
        "rect": [
          460,
          5440,
          7820,
          8160
        ]
      }
    ],
    "next": 45
  }
}
```

`shapes` gives the wires and vias of a net as rectangles, and `within` keeps only those that touch a box. This is how the viewer draws the wires of a selected net in the visible box. The design has no routing, so the list is empty:

```sh run
target/debug/sc run out/query.toml --to shapes --print-output --run-dir out/q-shapes
```

```json out
✓ load
✓ netlist
✓ place
✓ find
✓ fuzzy
✓ count
✓ page
✓ instance
✓ connections
✓ children
✓ pins
✓ shapes
{
  "kind": "net",
  "id": 0,
  "name": "clk",
  "ref": "net:clk",
  "has_children": false,
  "rect": null,
  "fields": [
    {
      "name": "module",
      "value": "top"
    }
  ],
  "shapes": {
    "items": [],
    "cut": false,
    "limit": 50000,
    "within": [
      0,
      0,
      20000,
      20000
    ]
  }
}
```

## Clock trees

The clock trees of the record (`cts.adopt` or `cts.build`) are objects too. Their nodes have no names of their own, so they are not in the name index: a node is the reference `ctree:<tree>/<node>` (`ctree:<tree>` is the root), and `design.find` lists the nodes of one tree with `kind` `ctree_node` and `under` set to the tree. The order is the order of the record, breadth-first from the root with a parent before its children, so a page is a slice and costs the page; `after` is the reference of the last node. `fields` adds the columns of a table to each item in the same request (the fields are in the [field reference](/reference/design-fields/)). The arrivals are not part of the object: they come from the timer, with `timing.clock_latency` for the pins of a page, and `cts.report` gives the figures of a tree, the histogram of its sink arrivals and, with `subtree`, the same for the part below one node. This flow adopts the clock tree of a small placed design with propagated clocks:

```toml write title="out/ctree.toml"
[knobs]
"timing.clocks" = "propagated"

[knobs.diag.policy]
TIM0304 = "allow"
TIM0509 = "allow"

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-app/help/data/clock_tree.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/clock_tree.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.3, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "legalize"
command = "place.legalize"
params = { scope = "all" }

[[step]]
path = "adopt"
command = "cts.adopt"
params = {}

[[step]]
path = "nodes"
command = "design.find"
params = { kind = "ctree_node", under = "ctree:0", limit = 3, fields = ["role", "pin", "level", "children"] }

[[step]]
path = "node"
command = "design.object"
params = { ref = "ctree:0/1", include = ["children", "path"] }

[[step]]
path = "arrivals"
command = "timing.clock_latency"
params = { pins = ["cb0/A", "cb1/A"], network = true }

[[step]]
path = "tree"
command = "cts.report"
params = { tree = 0, histogram_bins = 4 }

[[step]]
path = "subtree"
command = "cts.report"
params = { tree = 0, subtree = 1, histogram_bins = 4 }

[[step]]
path = "cut"
command = "cts.report"
params = { tree = 0, cut = { budget = 2, ticks = 3 } }
```

The first three nodes of the tree, with their columns:

```sh run
target/debug/sc run out/ctree.toml --to nodes --print-output --run-dir out/c-nodes
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
{
  "items": [
    {
      "kind": "ctree_node",
      "id": 0,
      "name": "0/0",
      "ref": "ctree:0/0",
      "module": null,
      "fields": [
        {
          "name": "role",
          "value": "root"
        },
        {
          "name": "pin",
          "value": "clk"
        },
        {
          "name": "level",
          "value": "0"
        },
        {
          "name": "children",
          "value": "1"
        }
      ]
    },
    {
      "kind": "ctree_node",
      "id": 1,
      "name": "0/1",
      "ref": "ctree:0/1",
      "module": null,
      "fields": [
        {
          "name": "role",
          "value": "buffer"
        },
        {
          "name": "pin",
          "value": "cb0/A"
        },
        {
          "name": "level",
          "value": "1"
        },
        {
          "name": "children",
          "value": "2"
        }
      ]
    },
    {
      "kind": "ctree_node",
      "id": 2,
      "name": "0/2",
      "ref": "ctree:0/2",
      "module": null,
      "fields": [
        {
          "name": "role",
          "value": "buffer"
        },
        {
          "name": "pin",
          "value": "cb1/A"
        },
        {
          "name": "level",
          "value": "2"
        },
        {
          "name": "children",
          "value": "2"
        }
      ]
    }
  ],
  "next": "ctree:0/2"
}
```

One node with its path from the root and the nodes directly below it, each with its fields (the viewer draws the path and the children on the canvas from this one answer):

```sh run
target/debug/sc run out/ctree.toml --to node --print-output --run-dir out/c-node
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
✓ node
{
  "kind": "ctree_node",
  "id": 1,
  "name": "0/1",
  "ref": "ctree:0/1",
  "has_children": true,
  "rect": null,
  "fields": [
    {
      "name": "tree",
      "value": "0"
    },
    {
      "name": "node",
      "value": "1"
    },
    {
      "name": "parent",
      "value": "0"
    },
    {
      "name": "role",
      "value": "buffer"
    },
    {
      "name": "pin",
      "value": "cb0/A"
    },
    {
      "name": "pin_ref",
      "value": "pin:cb0/A"
    },
    {
      "name": "cell",
      "value": "sky130_fd_sc_hd__clkbuf_4"
    },
    {
      "name": "x",
      "value": "5200"
    },
    {
      "name": "y",
      "value": "3760"
    },
    {
      "name": "level",
      "value": "1"
    },
    {
      "name": "net",
      "value": "c0"
    },
    {
      "name": "wire",
      "value": "4068"
    },
    {
      "name": "detour",
      "value": "0"
    },
    {
      "name": "children",
      "value": "2"
    }
  ],
  "children": {
    "items": [
      {
        "kind": "ctree_node",
        "id": 2,
        "name": "0/2",
        "ref": "ctree:0/2",
        "module": null,
        "has_children": true,
        "fields": [
          {
            "name": "tree",
            "value": "0"
          },
          {
            "name": "node",
            "value": "2"
          },
          {
            "name": "parent",
            "value": "1"
          },
          {
            "name": "role",
            "value": "buffer"
          },
          {
            "name": "pin",
            "value": "cb1/A"
          },
          {
            "name": "pin_ref",
            "value": "pin:cb1/A"
          },
          {
            "name": "cell",
            "value": "sky130_fd_sc_hd__clkbuf_4"
          },
          {
            "name": "x",
            "value": "6580"
          },
          {
            "name": "y",
            "value": "9200"
          },
          {
            "name": "level",
            "value": "2"
          },
          {
            "name": "net",
            "value": "c1"
          },
          {
            "name": "wire",
            "value": "6820"
          },
          {
            "name": "detour",
            "value": "0"
          },
          {
            "name": "children",
            "value": "2"
          }
        ]
      },
      {
        "kind": "ctree_node",
        "id": 3,
        "name": "0/3",
        "ref": "ctree:0/3",
        "module": null,
        "has_children": true,
        "fields": [
          {
            "name": "tree",
            "value": "0"
          },
          {
            "name": "node",
            "value": "3"
          },
          {
            "name": "parent",
            "value": "1"
          },
          {
            "name": "role",
            "value": "buffer"
          },
          {
            "name": "pin",
            "value": "cb2/A"
          },
          {
            "name": "pin_ref",
            "value": "pin:cb2/A"
          },
          {
            "name": "cell",
            "value": "sky130_fd_sc_hd__clkbuf_4"
          },
          {
            "name": "x",
            "value": "7040"
          },
          {
            "name": "y",
            "value": "7120"
          },
          {
            "name": "level",
            "value": "2"
          },
          {
            "name": "net",
            "value": "c2"
          },
          {
            "name": "wire",
            "value": "5200"
          },
          {
            "name": "detour",
            "value": "0"
          },
          {
            "name": "children",
            "value": "2"
          }
        ]
      }
    ],
    "next": null
  },
  "path": [
    {
      "kind": "ctree_node",
      "id": 0,
      "name": "0/0",
      "ref": "ctree:0/0",
      "module": null,
      "has_children": true,
      "fields": [
        {
          "name": "tree",
          "value": "0"
        },
        {
          "name": "node",
          "value": "0"
        },
        {
          "name": "role",
          "value": "root"
        },
        {
          "name": "pin",
          "value": "clk"
        },
        {
          "name": "pin_ref",
          "value": "port:clk"
        },
        {
          "name": "x",
          "value": "5750"
        },
        {
          "name": "y",
          "value": "242"
        },
        {
          "name": "level",
          "value": "0"
        },
        {
          "name": "net",
          "value": "clk"
        },
        {
          "name": "wire",
          "value": "0"
        },
        {
          "name": "detour",
          "value": "0"
        },
        {
          "name": "children",
          "value": "1"
        }
      ]
    },
    {
      "kind": "ctree_node",
      "id": 1,
      "name": "0/1",
      "ref": "ctree:0/1",
      "module": null,
      "has_children": true,
      "fields": [
        {
          "name": "tree",
          "value": "0"
        },
        {
          "name": "node",
          "value": "1"
        },
        {
          "name": "parent",
          "value": "0"
        },
        {
          "name": "role",
          "value": "buffer"
        },
        {
          "name": "pin",
          "value": "cb0/A"
        },
        {
          "name": "pin_ref",
          "value": "pin:cb0/A"
        },
        {
          "name": "cell",
          "value": "sky130_fd_sc_hd__clkbuf_4"
        },
        {
          "name": "x",
          "value": "5200"
        },
        {
          "name": "y",
          "value": "3760"
        },
        {
          "name": "level",
          "value": "1"
        },
        {
          "name": "net",
          "value": "c0"
        },
        {
          "name": "wire",
          "value": "4068"
        },
        {
          "name": "detour",
          "value": "0"
        },
        {
          "name": "children",
          "value": "2"
        }
      ]
    }
  ]
}
```

The arrivals at the pins of a page: `pins` is a list, and `network` adds the clock merged over the clocks at each pin of the clock network, buffers and inverters included, not only at register pins:

```sh run
target/debug/sc run out/ctree.toml --to arrivals --print-output --run-dir out/c-arrivals
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
✓ node
✓ arrivals
note[TIM0303]: 16 delay queries lay outside the fit range of their arc: the gain was clamped and the slew clipped to the range
{
  "sinks": [],
  "network": [
    {
      "pin": "cb0/A",
      "latency": {
        "rise": {
          "early": 0.0,
          "late": 0.0
        },
        "fall": {
          "early": 0.0,
          "late": 0.0
        }
      },
      "slew": {
        "rise": {
          "early": 100.0,
          "late": 100.0
        },
        "fall": {
          "early": 100.0,
          "late": 100.0
        }
      },
      "clocked": []
    },
    {
      "pin": "cb1/A",
      "latency": {
        "rise": {
          "early": 140.2686119278246,
          "late": 140.2686119278246
        },
        "fall": {
          "early": 155.4220790477928,
          "late": 155.4220790477928
        }
      },
      "slew": {
        "rise": {
          "early": 36.20329440905942,
          "late": 36.20329440905942
        },
        "fall": {
          "early": 30.077234905634956,
          "late": 30.077234905634956
        }
      },
      "clocked": []
    }
  ]
}
```

The report of the tree with a histogram of the arrivals at its sinks in four bins: counts per bin for the early and the late arrival, rising and falling edge at the pin, all on the axis from `lo` to `hi`, with the worst sink of each kind and the skew per edge:

```sh run
target/debug/sc run out/ctree.toml --to tree --print-output --run-dir out/c-tree
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
✓ node
✓ arrivals
note[TIM0303]: 16 delay queries lay outside the fit range of their arc: the gain was clamped and the slew clipped to the range
✓ tree  levels 2  sinks 4
{
  "trees": [
    {
      "tree": 0,
      "target_skew_ps": null,
      "root": "clk",
      "clocks": [
        "clk"
      ],
      "parent_gate": null,
      "builder": "adopted",
      "levels": 2,
      "sinks": 4,
      "gates": 0,
      "buffers": 3,
      "inverters": 0,
      "owned": 3,
      "nets": 4,
      "wire_dbu": 31588,
      "max_path_dbu": 15953,
      "min_path_dbu": 11953,
      "steiner_wire_dbu": 22398,
      "repeater_area_um2": 22.5216,
      "latency": [
        {
          "clock": "clk",
          "propagated": true,
          "sinks": 4,
          "rise": {
            "min_latency": 253.70281478874614,
            "min_pin": "f0/CLK",
            "max_latency": 253.70281478874614,
            "max_pin": "f0/CLK",
            "skew": 0.0
          },
          "fall": {
            "min_latency": 275.76605145759714,
            "min_pin": "f0/CLK",
            "max_latency": 275.76605145759714,
            "max_pin": "f0/CLK",
            "skew": 0.0
          }
        }
      ],
      "histogram": {
        "sinks": 4,
        "lo": 253.70281478874614,
        "hi": 275.76605145759714,
        "early_rise": [
          4,
          0,
          0,
          0
        ],
        "early_fall": [
          0,
          0,
          0,
          4
        ],
        "late_rise": [
          4,
          0,
          0,
          0
        ],
        "late_fall": [
          0,
          0,
          0,
          4
        ],
        "worst": {
          "early_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "early_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "late_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "late_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "early_last_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "early_last_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "late_first_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "late_first_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          }
        },
        "skew": {
          "rise": 0.0,
          "fall": 0.0,
          "early": {
            "rise": 0.0,
            "fall": 0.0
          },
          "late": {
            "rise": 0.0,
            "fall": 0.0
          }
        }
      }
    }
  ],
  "buffer_levels": 2,
  "insertion_delay_max_ps": 275.76605145759714
}
```

With `subtree` the figures, the latency and the histogram are those of the part of the tree below one node, at the cost of that subtree:

```sh run
target/debug/sc run out/ctree.toml --to subtree --print-output --run-dir out/c-subtree
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
✓ node
✓ arrivals
note[TIM0303]: 16 delay queries lay outside the fit range of their arc: the gain was clamped and the slew clipped to the range
✓ tree  levels 2  sinks 4
✓ subtree  levels 1  sinks 4
{
  "trees": [
    {
      "tree": 0,
      "subtree": 1,
      "runs": [
        [
          1,
          2
        ],
        [
          2,
          4
        ],
        [
          4,
          8
        ]
      ],
      "target_skew_ps": null,
      "root": "cb0/A",
      "clocks": [
        "clk"
      ],
      "parent_gate": null,
      "builder": "adopted",
      "levels": 1,
      "sinks": 4,
      "gates": 0,
      "buffers": 3,
      "inverters": 0,
      "owned": 3,
      "nets": 3,
      "wire_dbu": 27520,
      "max_path_dbu": 11885,
      "min_path_dbu": 7885,
      "steiner_wire_dbu": 18330,
      "repeater_area_um2": 22.5216,
      "latency": [
        {
          "clock": "clk",
          "propagated": true,
          "sinks": 4,
          "rise": {
            "min_latency": 253.70281478874614,
            "min_pin": "f0/CLK",
            "max_latency": 253.70281478874614,
            "max_pin": "f0/CLK",
            "skew": 0.0
          },
          "fall": {
            "min_latency": 275.76605145759714,
            "min_pin": "f0/CLK",
            "max_latency": 275.76605145759714,
            "max_pin": "f0/CLK",
            "skew": 0.0
          }
        }
      ],
      "histogram": {
        "sinks": 4,
        "lo": 253.70281478874614,
        "hi": 275.76605145759714,
        "early_rise": [
          4,
          0,
          0,
          0
        ],
        "early_fall": [
          0,
          0,
          0,
          4
        ],
        "late_rise": [
          4,
          0,
          0,
          0
        ],
        "late_fall": [
          0,
          0,
          0,
          4
        ],
        "worst": {
          "early_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "early_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "late_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "late_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "early_last_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "early_last_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          },
          "late_first_rise": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 253.70281478874614
          },
          "late_first_fall": {
            "node": 4,
            "pin": "f0/CLK",
            "arrival": 275.76605145759714
          }
        },
        "skew": {
          "rise": 0.0,
          "fall": 0.0,
          "early": {
            "rise": 0.0,
            "fall": 0.0
          },
          "late": {
            "rise": 0.0,
            "fall": 0.0
          }
        }
      }
    }
  ],
  "buffer_levels": 1,
  "insertion_delay_max_ps": 275.76605145759714
}
```

The viewer does not ask for a tree node by node. With `cut` the report gives the nodes that fit a diagram: `budget` of them (200 without it), opened breadth-first from the root, with `expand` and `collapse` to open or close nodes by number. Each node has its arrival and slew at the pin (the early and the late value for the rising and the falling edge), its level, its place and the aggregates of the subtree below it (sinks, buffers, inverters, gates, the smallest and the largest sink arrival of each kind, and the box of its nodes). A node that is not opened is `collapsed`; a node whose children are all sinks is a `driver` and gives `ticks`, quantiles of the arrivals of its sinks and not the sinks themselves. The cut costs its visible nodes whatever the size of the tree, and the aggregates of the whole tree are made once for a served timer:

```sh run
target/debug/sc run out/ctree.toml --to cut --print-output --run-dir out/c-cut
```

```json out
✓ load
✓ netlist
✓ constraints
✓ floorplan
note[PIN0036]: pins is not given: 9 I/O pins are spread evenly over the free slots in port order (pins = "even"); give pins = "none" to place them with the pin steps
note[PIN0001]: io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer
note[PIN0001]: io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer
note[PIN0001]: io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 1000 DBU on met2 (bottom and top), 1000 DBU on met3 (left and right)
note[FLP0045]: tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: li1 x 230/460 y 170/340, met1 x 170/340 y 170/340, met2 x 230/460 y 230/460, met3 x 340/680 y 340/680, met4 x 460/920 y 460/920, met5 x 1700/3400 y 1700/3400
✓ global  place.hpwl.dbu 167 578  overflow 0.058
✓ legalize  place.lg.disp.max 1 161.30  place.hpwl.dbu 169 770
✓ adopt  trees 1  sinks 4
✓ nodes
✓ node
✓ arrivals
note[TIM0303]: 16 delay queries lay outside the fit range of their arc: the gain was clamped and the slew clipped to the range
✓ tree  levels 2  sinks 4
✓ subtree  levels 1  sinks 4
✓ cut
note[TIM0303]: 16 delay queries lay outside the fit range of their arc: the gain was clamped and the slew clipped to the range
{
  "trees": [],
  "buffer_levels": 0,
  "insertion_delay_max_ps": null,
  "cut": {
    "total": 8,
    "trees": [
      {
        "tree": 0,
        "offset": 0
      }
    ],
    "nodes": [
      {
        "node": 0,
        "tree": 0,
        "local": 0,
        "parent": null,
        "role": "root",
        "level": 0,
        "at": [
          5750,
          242
        ],
        "pin": "clk",
        "out_pin": null,
        "out_arrival": null,
        "cell": null,
        "instance": null,
        "state": "open",
        "children": 1,
        "arrival": {
          "early_rise": 0.0,
          "early_fall": 0.0,
          "late_rise": 0.0,
          "late_fall": 0.0
        },
        "slew": {
          "early_rise": 100.0,
          "early_fall": 100.0,
          "late_rise": 100.0,
          "late_fall": 100.0
        },
        "agg": {
          "sinks": 4,
          "buffers": 3,
          "inverters": 0,
          "gates": 0,
          "min": {
            "early_rise": 253.70281982421875,
            "early_fall": 275.76605224609375,
            "late_rise": 253.70281982421875,
            "late_fall": 275.76605224609375
          },
          "max": {
            "early_rise": 253.70281982421875,
            "early_fall": 275.76605224609375,
            "late_rise": 253.70281982421875,
            "late_fall": 275.76605224609375
          },
          "bbox": [
            5200,
            242,
            9465,
            12300
          ]
        },
        "ticks": null
      },
      {
        "node": 1,
        "tree": 0,
        "local": 1,
        "parent": 0,
        "role": "buffer",
        "level": 1,
        "at": [
          5200,
          3760
        ],
        "pin": "cb0/A",
        "out_pin": null,
        "out_arrival": null,
        "cell": "sky130_fd_sc_hd__clkbuf_4",
        "instance": "cb0",
        "state": "collapsed",
        "children": 2,
        "arrival": {
          "early_rise": 0.0,
          "early_fall": 0.0,
          "late_rise": 0.0,
          "late_fall": 0.0
        },
        "slew": {
          "early_rise": 100.0,
          "early_fall": 100.0,
          "late_rise": 100.0,
          "late_fall": 100.0
        },
        "agg": {
          "sinks": 4,
          "buffers": 3,
          "inverters": 0,
          "gates": 0,
          "min": {
            "early_rise": 253.70281982421875,
            "early_fall": 275.76605224609375,
            "late_rise": 253.70281982421875,
            "late_fall": 275.76605224609375
          },
          "max": {
            "early_rise": 253.70281982421875,
            "early_fall": 275.76605224609375,
            "late_rise": 253.70281982421875,
            "late_fall": 275.76605224609375
          },
          "bbox": [
            5200,
            3760,
            9465,
            12300
          ]
        },
        "ticks": null
      }
    ],
    "over_budget": false
  }
}
```

## Rule check markers

The violations of the rule check (`route.check`) are objects too: a marker is the reference `marker:<scope>/<n>`, the `n`-th violation of the check of a scope (`routed`, `wiring` or `all`), and `design.find` lists the markers of one check with `kind` `marker` and `under` set to `drc:<scope>`, in the order of the check (by layer, then rectangle, rule kind and owners). The filters `rule` (a short name of a rule kind, as `route.check` gives it, or a list), `layer`, `owner` (a `net:` or `inst:` reference) and `within` (a box in DBU: a marker is in when the centre of its rectangle is) apply to markers only; `count` counts them, and with `after` the markers after one. `design.object` of a marker gives its rectangle, the rule kind, the layer, what was measured with the value the rule requires (in DBU, DBU squared for an area) and the owners with their references. A session checks the design for each call; a served view checks it once, as the job `drc:<scope>` of the view. This flow reads a routed DEF and checks every shape of it (`scope` `all`, the pins and obstructions of the cells too):

```toml write title="out/drc.toml"
[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "bench/reference/routed-def/routed.def" }

[[step]]
path = "check"
command = "route.check"
params = { require = "report", scope = "all" }

[[step]]
path = "markers"
command = "design.find"
params = { kind = "marker", under = "drc:all", limit = 2, fields = ["rule", "title", "layer", "rect", "owners", "measure", "required", "value"] }

[[step]]
path = "shorts"
command = "design.find"
params = { kind = "marker", under = "drc:all", rule = "short", layer = "met1", count = true }

[[step]]
path = "marker"
command = "design.object"
params = { ref = "marker:all/0" }
```

The counts of the check, by rule kind and by layer:

```sh run
target/debug/sc run out/drc.toml --to check --print-output --run-dir out/d-check
```

```json out
✓ load
✓ place
note[DEF0003]: ignored `USE` in `SPECIALNETS` (2 times): special net data is lost; the connections are not read
    ,-[ bench/reference/routed-def/routed.def:94:24 ]
    |
 94 |     - VDD ( * VPWR ) + USE POWER
    |                        ^^^^|^^^^  
    |                            `------ here
----'
note[DEF0013]: a via without OFFSET has the offsets 0 0 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
note[DEF0013]: a via without ORIGIN has the origin 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
✓ check
note[DRC0101]: layer `li1`: the rule `antenna` is not checked
note[DRC0101]: layer `mcon`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via2`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via3`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via4`: the rule `antenna` is not checked
note[DRC0101]: layer `met5`: the rule `antenna` is not checked
note[DRC0090]: 34 rule violations: 18 short, 16 ns_metal
{
  "shapes": 3201,
  "polygons": 1263,
  "windows": 8,
  "violations": 34,
  "rules": [
    {
      "code": "DRC0001",
      "rule": "short",
      "title": "Short",
      "count": 18,
      "layers": {
        "met1": 18
      }
    },
    {
      "code": "DRC0012",
      "rule": "ns_metal",
      "title": "NsMetal",
      "count": 16,
      "layers": {
        "li1": 16
      }
    }
  ],
  "layers": [
    {
      "layer": "li1",
      "kind": "routing",
      "count": 16
    },
    {
      "layer": "met1",
      "kind": "routing",
      "count": 18
    }
  ]
}
```

The first two markers with the columns of a list, and the markers of one rule kind:

```sh run
target/debug/sc run out/drc.toml --to markers --print-output --run-dir out/d-markers
```

```json out
✓ load
✓ place
note[DEF0003]: ignored `USE` in `SPECIALNETS` (2 times): special net data is lost; the connections are not read
    ,-[ bench/reference/routed-def/routed.def:94:24 ]
    |
 94 |     - VDD ( * VPWR ) + USE POWER
    |                        ^^^^|^^^^  
    |                            `------ here
----'
note[DEF0013]: a via without OFFSET has the offsets 0 0 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
note[DEF0013]: a via without ORIGIN has the origin 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
✓ check
note[DRC0101]: layer `li1`: the rule `antenna` is not checked
note[DRC0101]: layer `mcon`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via2`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via3`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via4`: the rule `antenna` is not checked
note[DRC0101]: layer `met5`: the rule `antenna` is not checked
note[DRC0090]: 34 rule violations: 18 short, 16 ns_metal
✓ markers
{
  "items": [
    {
      "kind": "marker",
      "id": 0,
      "name": "all/0",
      "ref": "marker:all/0",
      "module": null,
      "fields": [
        {
          "name": "rule",
          "value": "ns_metal"
        },
        {
          "name": "title",
          "value": "NsMetal"
        },
        {
          "name": "layer",
          "value": "li1"
        },
        {
          "name": "rect",
          "value": "9405 20535 9515 20615"
        }
      ],
      "owners": [
        {
          "kind": "net",
          "ref": "net:q1",
          "name": "q1"
        }
      ]
    },
    {
      "kind": "marker",
      "id": 1,
      "name": "all/1",
      "ref": "marker:all/1",
      "module": null,
      "fields": [
        {
          "name": "rule",
          "value": "ns_metal"
        },
        {
          "name": "title",
          "value": "NsMetal"
        },
        {
          "name": "layer",
          "value": "li1"
        },
        {
          "name": "rect",
          "value": "9405 31415 9515 31495"
        }
      ],
      "owners": [
        {
          "kind": "net",
          "ref": "net:q2",
          "name": "q2"
        }
      ]
    }
  ],
  "next": "marker:all/1"
}
```

```sh run
target/debug/sc run out/drc.toml --to shorts --print-output --run-dir out/d-shorts
```

```json out
✓ load
✓ place
note[DEF0003]: ignored `USE` in `SPECIALNETS` (2 times): special net data is lost; the connections are not read
    ,-[ bench/reference/routed-def/routed.def:94:24 ]
    |
 94 |     - VDD ( * VPWR ) + USE POWER
    |                        ^^^^|^^^^  
    |                            `------ here
----'
note[DEF0013]: a via without OFFSET has the offsets 0 0 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
note[DEF0013]: a via without ORIGIN has the origin 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
✓ check
note[DRC0101]: layer `li1`: the rule `antenna` is not checked
note[DRC0101]: layer `mcon`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via2`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via3`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via4`: the rule `antenna` is not checked
note[DRC0101]: layer `met5`: the rule `antenna` is not checked
note[DRC0090]: 34 rule violations: 18 short, 16 ns_metal
✓ markers
✓ shorts
{
  "items": [],
  "next": null,
  "count": 18
}
```

One marker with its owners:

```sh run
target/debug/sc run out/drc.toml --to marker --print-output --run-dir out/d-marker
```

```json out
✓ load
✓ place
note[DEF0003]: ignored `USE` in `SPECIALNETS` (2 times): special net data is lost; the connections are not read
    ,-[ bench/reference/routed-def/routed.def:94:24 ]
    |
 94 |     - VDD ( * VPWR ) + USE POWER
    |                        ^^^^|^^^^  
    |                            `------ here
----'
note[DEF0013]: a via without OFFSET has the offsets 0 0 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
note[DEF0013]: a via without ORIGIN has the origin 0 0 (LEF/DEF 6.0, Vias) (3 times)
    ,-[ bench/reference/routed-def/routed.def:36:7 ]
    |
 36 |     - via2_3_1600_480_1_5_320_320 + VIARULE M1M2_PR + CUTSIZE 150 150  + LAYERS met1 via met2  + CUTSPACING 170 170  + ENCLOSURE 85 165 55 85  + ROWCOL 1 5  ;
    |       ^^^^^^^^^^^^^|^^^^^^^^^^^^^  
    |                    `--------------- here
----'
✓ check
note[DRC0101]: layer `li1`: the rule `antenna` is not checked
note[DRC0101]: layer `mcon`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `antenna` is not checked
note[DRC0101]: layer `met1`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `antenna` is not checked
note[DRC0101]: layer `met2`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via2`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `antenna` is not checked
note[DRC0101]: layer `met3`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via3`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `antenna` is not checked
note[DRC0101]: layer `met4`: the rule `MAXIMUMDENSITY or MINIMUMDENSITY` is not checked
note[DRC0101]: layer `via4`: the rule `antenna` is not checked
note[DRC0101]: layer `met5`: the rule `antenna` is not checked
note[DRC0090]: 34 rule violations: 18 short, 16 ns_metal
✓ markers
✓ shorts
✓ marker
{
  "kind": "marker",
  "id": 0,
  "name": "all/0",
  "ref": "marker:all/0",
  "has_children": false,
  "rect": [
    9405,
    20535,
    9515,
    20615
  ],
  "fields": [
    {
      "name": "rule",
      "value": "ns_metal"
    },
    {
      "name": "title",
      "value": "NsMetal"
    },
    {
      "name": "code",
      "value": "DRC0012"
    },
    {
      "name": "layer",
      "value": "li1"
    },
    {
      "name": "rect",
      "value": "9405 20535 9515 20615"
    }
  ],
  "owners": [
    {
      "kind": "net",
      "ref": "net:q1",
      "name": "q1"
    }
  ]
}
```

## Errors

A parameter outside what a command accepts (a page above 1000, a cursor past the end, an empty pattern, a part that does not apply to the kind) is `APP1415`. An object that does not exist is `APP1416`. A walk above the work budget is `APP1417`, and a name that two objects have is `APP1418`. On the route they are the statuses 400, 404 and 400 with the code in the message; `sc explain APP1415` says more.
