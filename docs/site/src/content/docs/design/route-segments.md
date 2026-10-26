---
title: Route segments
---

## Decision

Route segments live in one table, `SegTable`, with a `layer` column: `net`, `layer`, two end points `a` and `b`, and `width`. A segment is horizontal or vertical (`a` and `b` share an X or a Y) and at least 1 DBU wide and on a layer other than `u32::MAX`, which the tables use for "no layer"; `Txn::add_seg` and the checkpoint reader both enforce this with `DB0011`. With a library set loaded, a segment must also be on a layer of the set: `Txn::add_seg` gives `DB0010` and the checkpoint reader `DB0106` (see Library sets). Without a library set, any other layer is accepted. Segments refer to nets only, so deleting an instance does not touch them.

The per-layer segment array is derived. `Design::segs_by_layer` returns `SegsByLayer`: the distinct layers that have a live segment, ascending, and a `Csr` with one row per listed layer holding live segment IDs in ID order. `SegsByLayer::of(layer)` looks a layer up and gives an empty slice when it has none. The memory depends on the number of segments, never on the layer value, so a checkpoint with a huge layer number cannot force a large allocation. It is rebuilt on every call and is not stored or checkpointed.

Vias are not stored. Nothing writes or reads them until routing exists.

Blockages, regions, groups and the group of each instance share the same table pattern: tombstones padded to the high-water mark, one journal operation per call, sentinel `u32::MAX` columns for optional references, and rank-based compaction. A region cannot be deleted while a live group is bound to it (`DB0012`); deleting a region deletes its rectangles, and deleting a group takes its members out of it.

## Evidence

- A checkpoint has a fixed list of sections, so the number of tables must not depend on the design. The layer count is known only after a library loads, so a table per layer cannot be a section.
- One table with a layer column keeps the section list at six columns for segments and lets an editor add a segment on any layer without a library.
- Grouping by layer is one counting sort over the live rows (`Csr::from_pairs`), the same pass that builds the per-net and per-instance pin tables.

## Revisit when

- Routing (M6) needs vias, or needs to keep route topology beyond straight pieces.
- A measurement shows that rebuilding the per-layer array on each call, or reading one layer from a table that holds all layers, is slow enough to matter.
