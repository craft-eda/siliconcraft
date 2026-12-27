---
title: Library and delay
description: The compiled library, library sets and the cell delay model.
---

This group covers how cell data reaches the timer. A library is built once from Liberty and LEF into an immutable compiled form with two hashes. A design holds a set of such libraries for one corner. Each timing arc stores a fitted delay plane, and the delay calculation reads it through one trait.

```mermaid
flowchart TD
  lib["Liberty and LEF"] -->|"lib.build"| comp["Compiled library"]
  comp -->|"fit per arc"| dm["Delay model"]
  id["Library identity"] -.->|"input hash, body digest"| comp
  comp -->|"lib.load"| ls["Library set"]
  ls -->|"packed library"| dc["Delay calculation"]
  dm --> dc
  dc -->|"cell delays and slews"| tm["Timer"]
```

## Pages, in reading order

1. [Library identity and caching](/design/library-and-delay/library-identity/): the two hashes and what each one keys.
2. [Library sets](/design/library-and-delay/library-sets/): the libraries that a design uses for one corner.
3. [Cell delay model](/design/library-and-delay/delay-model/): the delay plane of an arc.
4. [Delay calculation](/design/library-and-delay/delay-calculation/): the trait and its two modes.
5. [I/O cell roles](/design/library-and-delay/io-cell-roles/): the roles of pad, corner, filler, bond pad and bump cells, and the markers that decide them.
6. [Low-power cell data](/design/library-and-delay/low-power-cell-data/): the supply pins, related pins, pin roles and ranges of every cell.
7. [Masks and spacing of cell shapes](/design/library-and-delay/cell-shape-masks/): the mask data that the library keeps, and why an obstruction `SPACING` is not kept.
