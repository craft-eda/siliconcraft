---
title: View geometry
---

`sc-app::view::SceneIndex` projects a leased database publication into an immutable spatial index of owner envelopes. It retains bounded per-definition summaries and uses geometry stored in the shared library and design rather than copying every instance's shapes into the tree. A tile expands intersecting owners for its requested categories and detail level. Per-definition maximum shape areas can reject detail before expansion, and generated via arrays visit only cuts intersecting the query. Every build and query validates the complete view key and lease through the catalog. A completed index may be reused while a matching lease remains live; reclamation removes it on expiry, release, reset or memory pressure. In-flight users retain their charged ownership. Die-only queries avoid building the full index. See [scene projection](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-app/src/view/scene) and [catalog publication](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/publication.rs).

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

Category and technology visibility intersect. Turning off cell pins hides their terminal access shapes on every physical layer; power pins, obstructions and routed geometry have independent controls. A technology catalog entry does not imply that the cell abstraction supplies shapes on that layer. LEF pin ports identify legal connection areas, while obstruction shapes identify routing restrictions. Neither is a complete cell mask layout. A router can connect to a local-interconnect pin using a technology-defined via; the contact need not already appear in the cell's pin geometry [@lefdef58].

Category and technology visibility apply together to drawing and picking. Cell obstructions retain their own layer, so M1 and M2 can be distinguished. They are abstract routing restrictions, not a full internal cell layout. Anonymous library shapes have no invented selectable object identity. Row envelopes include gaps between sites; they are not an inferred core boundary. Missing libraries, unplaced objects and unsupported geometry remain explicit unavailable or partial results. Logical net lines are display aids rather than routes; density is unavailable.

Each tile reports layer availability separately from output truncation. Queries choose clipped bounds or the source bounds of intersecting detail records. Record limits select deterministically, rather than by tree traversal order. Four detail levels distinguish a layer envelope, a 4 by 4 grid of envelopes, individual geometry, and geometry with labels. Technology-bearing shapes use exact detail instead of mixed-metal envelopes. The workstation supplies a `min_area` for physical detail: it divides the tile span by its 512-point grid, rounds up to whole DBU and squares the result. This is an application policy approximating one square logical screen point, not a fixed technology-dependent DBU threshold. It is stable for a tile level and gets finer as the tile grid refines. A coarse parent filtered at a higher cutoff cannot count as exact coverage for a finer child; cached shapes can remain visible while detail refines. Source queries that need full precision use `min_area = 0`. Filtering a truncated tile never makes it complete. The [view protocol](/design/tools-and-ui/view-protocol/) defines transport and lease identity.

## Canvas presentation

The UI resolves object roles and technology-layer styles separately from geometry. The generated scheme uses OKLCH conversions from `palette` 0.7.7, already present in the dependency graph, with fixed hue/lightness and reduced chroma for sRGB output [@css-color-4; @palette-077]. The classic scheme supplies an alternative set of role tokens. Layer identity and visibility do not depend on either palette. See [style resolution](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-ui/src/view_style.rs).

The painter reuses small repeating textures for metal patterns. Each patterned rectangle uses a constant-size mesh; the original source bounds determine outlines while cover regions clip paint. Objectless coarse instance unions are not painted as individual cell boundaries. Pin access, supply access and routing obstructions use different presentation on the same physical layer. Contact cuts use outlines and an X at readable zoom. See [pattern painting](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-render/src/fill_pattern.rs).

Colour-vision checks apply the published Machado full-severity matrices to linear RGB using Palette's conversions [@machado09]. This small test-only transform avoids adding a second general colour library solely for two matrices; it does not establish that every pair in a large stack is distinguishable. Direction patterns, lightness and labels provide additional cues. These presentation choices need visual review on real overlaps; revisit them if that review or measured frame costs show poor legibility or overhead. No rendering-speed improvement is claimed here.

## Spatial index decision

Owner envelopes bound index size by stored owners rather than expanded per-instance shapes. In a 14,019-instance checkpoint, enumerating individual shapes produced 694,158 leaves and a 533,112,832-byte tree reservation against about 507,604,465 bytes of available view credit. This is evidence for the representation choice, not a measurement of the current index or a claim about larger designs. Performance at 100 times this design size has not been measured.

The index uses `rstar` 0.13.0, a maintained MIT or Apache-2.0 R-tree released in May 2026 [@rstar-013; @rstar-013-builds; @rstar-013-manifest]. It uses incremental insertion with bounded node sizes and no reinsertion. These are accounting choices, not a measured performance advantage. Tree construction, traversal and output reserve budget and check work and cancellation. The accounting depends on the pinned implementation, compiler and supported layouts; unknown layouts refuse construction. The budget describes requested allocation, not allocator overhead or process RSS.

A single catalog-owned index slot coordinates lease lifetime and publication pressure without a general cache. `moka` and `quick_cache` are maintained alternatives, but their described memory bounds do not provide the exact slot accounting needed here [@moka-cache-01216; @moka-cache-01216-manifest; @quick-cache-070; @quick-cache-070-release; @quick-cache-070-manifest]. Reconsider the slot if measured multi-view workloads justify more entries with an auditable admission bound. Revisit the tree when its dependency, compiler or targets change, or measurements justify another structure.

For five ascending rectangles, the allocation fixture measured a 1,696-byte requested peak against a 3,904-byte tree-plus-scratch bound; the empty root requested 480 bytes. Other split patterns and sizes exercise the bound. These measurements support the implementation but do not establish performance or replace the allocation derivation in [scene code](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/scene.rs).
