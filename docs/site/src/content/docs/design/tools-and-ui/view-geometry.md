---
title: View geometry
---

`sc-app::view::SceneIndex` projects a leased database publication into an immutable spatial index. Every build and query validates the complete view key and lease through the catalog. A completed index may be reused while a matching lease remains live; reclamation removes it on expiry, release, reset or memory pressure. In-flight users retain their charged ownership. Die-only queries avoid building the full index. See [scene projection](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-app/src/view/scene) and [catalog publication](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/publication.rs).

## Geometry and availability

The projection applies the eight LEF/DEF orientations to stored geometry [@lefdef58]. Object categories and technology layers answer different questions:

| Control | Geometry |
| --- | --- |
| Cells and placement rows | Instance bounds and row envelopes |
| Port pins and cell pins | Physical connection shapes |
| Power pins | Library power and ground connection shapes |
| Cell obstructions | Library routing keep-outs, separate from pin shapes |
| Routes and vias | Stored wire shapes and via metal/cuts, including power grids |
| Technology layers | Named library layers such as `met1`, `met2` and their cuts |

Category and technology visibility apply together to drawing and picking. Cell obstructions retain their own layer, so M1 and M2 can be distinguished. They are abstract routing restrictions, not a full internal cell layout. Anonymous library shapes have no invented selectable object identity. Row envelopes include gaps between sites; they are not an inferred core boundary. Missing libraries, unplaced objects and unsupported geometry remain explicit unavailable or partial results. Logical net lines are display aids rather than routes; density is unavailable.

Each tile reports layer availability separately from output truncation. Queries choose clipped bounds or the source bounds of intersecting detail records. Record limits select deterministically, rather than by tree traversal order. Four detail levels distinguish a layer envelope, a 4 by 4 grid of envelopes, individual geometry, and geometry with labels. Technology-bearing shapes use exact detail instead of mixed-metal envelopes. Cached exact shapes can remain visible during refinement. Filtering a truncated tile never makes it complete. The [view protocol](/design/tools-and-ui/view-protocol/) defines transport and lease identity.

## Spatial index decision

The index uses `rstar` 0.13.0, a maintained MIT or Apache-2.0 R-tree released in May 2026 [@rstar-013; @rstar-013-builds; @rstar-013-manifest]. It uses incremental insertion with bounded node sizes and no reinsertion. These are accounting choices, not a measured performance advantage. Tree construction, traversal and output reserve budget and check work and cancellation. The accounting depends on the pinned implementation, compiler and supported layouts; unknown layouts refuse construction. The budget describes requested allocation, not allocator overhead or process RSS.

A single catalog-owned index slot coordinates lease lifetime and publication pressure without a general cache. `moka` and `quick_cache` are maintained alternatives, but their described memory bounds do not provide the exact slot accounting needed here [@moka-cache-01216; @moka-cache-01216-manifest; @quick-cache-070; @quick-cache-070-release; @quick-cache-070-manifest]. Reconsider the slot if measured multi-view workloads justify more entries with an auditable admission bound. Revisit the tree when its dependency, compiler or targets change, or measurements justify another structure.

For five ascending rectangles, the allocation fixture measured a 1,696-byte requested peak against a 3,904-byte tree-plus-scratch bound; the empty root requested 480 bytes. Other split patterns and sizes exercise the bound. These measurements support the implementation but do not establish performance or replace the allocation derivation in [scene code](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/scene.rs).
