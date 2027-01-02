---
title: Floorplan constraints over a hierarchy
description: Why blocks over the hierarchy are a small TOML file resolved into a floorplan part of the placement bundle, what resolve does with them, and how its passes run in parallel.
---

## Decision

A floorplan over the hierarchy is stated as blocks in a [floorplan constraint file](/formats/blocks/) and resolved against a netlist part and a base floorplan part of the [placement bundle](/design/placement/placement-bundle/) into a new floorplan part. `sc-blocks` owns the model and resolve and needs no design database; [`blocks.check`](/reference/commands/blocks-check/) and [`blocks.resolve`](/reference/commands/blocks-resolve/) run them. The file states only what a person decides: where each block is, its shape and orientation, and how foreign nets may cross it. Everything that follows from it (which node is in which box, where a node goes when its block moves, which pin offsets change) is computed, so the file stays small and the part is always consistent with it.

- **Blocks are hierarchy paths.** A block is the subtree of the hierarchy at its path; a node belongs to the innermost block that holds the path of its cluster, so nested blocks need no member lists and a block is checked to hold at least one cluster. A fixed outline for a subtree is the setting of hierarchical floorplanning [@adya-markov-fixed-outline]. Paths are compared with `craft_core::hier_name`, the one scope test of the workspace.
- **Hard and soft.** A hard block keeps its members inside and other nodes out, a soft block keeps its members inside and lets others in: the fence and guide regions of DEF [@lefdef58]. The floorplan part holds the kind; a placer applies it. Movable nodes of no block next to a hard block are a warning, because the part does not keep them out.
- **Shapes.** A shape is a rectangle or a union of up to 256 rectangles that may touch but not overlap and form one region, relative to the lower-left corner of their bounding box. It is mirrored as a whole inside that box and placed at `at`; the floorplan part holds it as a box set. Inside a block means covered by the union.
- **Orientations.** A block takes the mirror set (`N`, `FN`, `FS`, `S`) [@lefdef58], which keeps the width and height of a shape, so a mirrored block occupies the same box. A node in any of the eight orientations moves with its block; orientations compose with `craft_core::geom::compose` and the maps of points and rectangles are those of `craft_core::geom`. The footprint of a turned node is its height by its width.
- **Units.** Lengths are microns in keys that end in `_um`, as in the pin rule file, and must be whole database units of the netlist part, so a file written for one scale is refused, not rescaled, under another.
- **Masters.** A master gives one shape and one routing policy to several blocks, so a repeated block cannot drift from its siblings; a block with a master gives no shape or routing of its own.
- **Routing.** A block states how nets that do not belong to it may pass: around it, through it or over it, with a capacity in tracks per micron of the edge crossed, the routing table of the floorplan part. The file writes it the same way, so there is one routing type.
- **Macros.** A macro moves and mirrors with its block unless a macro rule anchors it to the die; either way its block's shape must hold it. A macro array lays out the macros under a path as islands of rows and columns, relative to the block or to the die, so a regular field of macros is stated once instead of macro by macro.
- **Blockages and caps.** A blockage is a box and a density cap; a block's density cap becomes one blockage per rectangle of its shape.
- **Utilisation.** Resolve reports the utilisation of every block (the area of the movable nodes of the block and its descendants over the free area of the shape, where each point counts once with its strongest claim: fully under a fixed node, else with one minus the smallest cap of the blockages over it; the exact area of the union, by a sweep with a segment tree per distinct weight, per block in parallel) and refuses a block above its limit, so a floorplan whose blocks cannot hold their nodes fails before a placer runs. Whether a node fits a shape is decided on the union of its rectangles (the widths and heights of the largest rectangles inside it), so the verdict does not depend on how the shape is cut.

```mermaid
flowchart TD
  f["Constraint file (sc.blocks)"] --> m["Model: masters, blocks placed, tree, rules, arrays"]
  n["Netlist part: clusters, sizes, kinds, pins"] --> m
  b["Base floorplan part: die, rows, positions, fixed, base blocks"] --> m
  m --> c["Cluster pass: innermost block and macro rule of each cluster"]
  c --> a["Macro arrays: the macros each takes, their places"]
  a --> p["Node pass: box set, move with the block, anchor, faults and sums"]
  p --> u["Utilisation per block"]
  p --> q["Pin pass: offsets of nodes not in N"]
  u & q --> w["New floorplan part, or every error in order"]
```

## How resolve works

1. The file is read and every key classified; the model is built against the cluster paths of the netlist part and the die of the base part: masters, blocks placed in their orientations, the parent of each block (the block with the longest path that holds it), shapes in the die and in their parents, siblings apart, rules and arrays.
2. The cluster pass gives each cluster its innermost block and its first macro rule.
3. Each base block that the file also has, with a bounding box of the same size and a mirror orientation, becomes the carrier of its nodes and of the nodes of its descendants without a carrier of their own: a node keeps its place relative to the block while the block moves and mirrors.
4. The macro arrays take their macros in node order and give each a place; count, size, step and fit are checked.
5. The node pass gives each node its block and box set; places a macro of an array; keeps a macro anchored to the die; carries any other node of a block (a fixed node also takes the mirror); and checks that a fixed node lies in its block and that a movable node fits some rectangle of it. It sums the movable cell area of each block and the area of each shape that fixed nodes of the block or below cover.
6. The pin pass writes the offsets of the pins of every node not in `N`, mapped by its orientation.
7. Resolve returns the part, or every error with the notes and warnings in order and no part.

**Parallel plan.** The work that grows with the design (the clusters, the nodes and the pins) is split into fixed chunks (16384 clusters, 65536 nodes, 262144 pins) and run with `craft_kernel::try_map_costed`, the cost of a chunk being its length; the chunks are joined in order, the sums are exact integers added in chunk order, and faults are reported in node order, so the output is the same at any thread count (a test compares 1 and 4 threads on 300,000 nodes in 20,000 clusters, a run that succeeds and one that fails). A cluster finds its block and its first macro rule by looking up its own path and each of its scopes, so the work per cluster is its depth, not the number of blocks or rules. A fixed node adds the area it covers of every block shape through a grid of 64 by 64 cells over the die that holds the rectangles of the shapes.

Serial parts: the checks of the file (they grow with the file; the shape checks and the fit table of a shape are bounded by its 256 rectangles, and the search for overlapping siblings sorts them by their left edge and compares only boxes that meet along x, quadratic only when every sibling spans the die); the layout of the macro arrays, which grows with the macros they take; and the join of the chunk results (the faults and the oriented pins, one copy).

**Memory.** Every chunk result lives until the join: the output columns, the faults, and per chunk 40 bytes of sums per block and 16 per macro rule, so the sums of the blocks take 40 bytes times the blocks times the nodes over 65536 (0.6 MB for 1000 blocks and a million nodes).

## Measurements

A generated design: 20 million nodes in 64 clusters (cells of 10 by 10, a fixed macro every 4096 nodes), one pin per node and two pins per net; a base floorplan part with 16 blocks in a 4 by 4 grid, each node inside the box of its cluster's block; a constraint file that mirrors every block (`FN`), so every node of a block moves and every fixed macro takes the mirror. The tests `measure_write` and `measure_resolve` of `sc-blocks` (`tests/it/measure.rs`, ignored by default; the node count is `SC_BLOCKS_NODES`) write the parts and resolve them, each run in its own process, in a release build, on a 16-core slot of a shared Linux compute host whose 1 minute load average was 30 to 35 during the runs (other jobs ran on it), from the page cache. Wall time and CPU time are those of `resolve` alone (the parts are open before); peak RSS is that of the process, the two open parts included; the one-thread share is the part of the samples (one every millisecond) with exactly one thread running. One job on one host, the two thread counts back to back, twice:

| Threads | Wall (s) | CPU (s) | Efficiency | One thread busy | Peak RSS (MiB) |
|---|---|---|---|---|---|
| 1 | 0.340, 0.331 | 0.34, 0.34 | 1.00, 1.03 | 1.00, 1.00 | 1247, 1247 |
| 16 | 0.103, 0.126 | 0.59, 0.72 | 0.36, 0.36 | 0.08, 0.03 | 1249, 1248 |

Resolve is a few passes over the columns with little work per node, about 17 ns per node on one thread, so at 16 threads on a loaded host it is bound by the memory of the host and by its serial parts: the model of the file, the join of the chunks and the reading of the faults. The one-thread share of a run of about 100 ms is a few samples, so it varies between runs. The memory is the two open parts and the output columns; it does not grow with the thread count.

## Choices and crates

| Need | Choice | Why |
|---|---|---|
| File syntax | TOML through `toml` (already in the workspace for the offload configuration and the pin rules) | A person edits the file; TOML has tables and arrays of tables for the repeated entries and is read with the reader of the workspace. |
| Orientation, rectangles, maps | `craft_core::geom` | The one orientation type and map of the workspace; no second one. |
| Routing, block kind, orientation codes | `sc_bundle` | The file states what the floorplan part holds, in its types. |
| Union of rectangles in one region | `craft_kernel::union_find` | The union-find of the workspace. |
| Parallel passes | `craft_kernel::try_map_costed` | Chunks in input order with the error of the lowest index, the same at any thread count. |

## What would change it

- Blocks that must turn by 90 degrees would need the turned orientations, with the width and height of the shape swapped, for blocks, carried nodes and arrays.
- A design whose blocks are given per instance rather than per hierarchy path (two blocks from one cluster) would need member lists, which the model does not have.
- A flow that derives block shapes from a placement adds keys for that step; those keys are not part of version 1.

## Extension points

| Point | Where | What it takes |
|---|---|---|
| A key | `model.rs`, `model::keys`, the format page | The field, its place in the key list, its check with its own code, and a note when it has a default. |
| A check of resolve | `resolve.rs` (node pass) or `check.rs` (model) | A fault list or a diagnostic with its own code, reported in node or file order. |
| A column of the new part | `Resolved` and `Resolved::write` | The column of the floorplan part and the value per node. |
