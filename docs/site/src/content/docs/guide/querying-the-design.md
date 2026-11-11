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

## Errors

A parameter outside what a command accepts (a page above 1000, a cursor past the end, an empty pattern, a part that does not apply to the kind) is `APP1415`. An object that does not exist is `APP1416`. A walk above the work budget is `APP1417`, and a name that two objects have is `APP1418`. On the route they are the statuses 400, 404 and 400 with the code in the message; `sc explain APP1415` says more.
