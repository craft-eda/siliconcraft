---
title: View geometry
---

`sc-app::view::SceneIndex` projects an exact published database view into an immutable spatial index. It is an in-process query API. Both index construction and every tile request resolve their lease and complete key through `ViewCatalog`, including requests made while a published view or index is retained. Construction derives its captured view and shared byte budget from that catalog; the raw-view projection is private. A tile's captured view and index must belong to the same catalog budget. Expiry, release and disconnect reject subsequent requests; a request already holding its validated captured view can finish.

The catalog retains at most one completed index for an exact view key while a matching lease remains live. Tile queries revalidate their own lease on a hit and again when querying. Concurrent misses build outside catalog locks; an eligible completed build installs one index, and a same-key winner is reused. A warm query skips construction work but still applies tile work, output and cancellation limits. The reclamation worker removes the cache on the last matching lease, reset, closure or publication byte pressure. In-flight handles keep their index and credit until dropped. A retained index can cause a transient publication refusal; the caller must explicitly retry publication after reclamation. No retry runs automatically.

Die-only requests use the stored die bounds through a temporary empty or
singleton index and the same tile projector and codec. They retain lease,
layout, byte-admission, insertion-stride and deadline checks without building
or populating the full-scene cache. A fixture with 128 unrelated blockages
checks canonical output parity for every detail level, both bounds modes and
present or absent die geometry. The Die-only path fits 256 structural visits;
full-scene construction on that fixture exhausts the same work budget.
Ordinary geometry queries still use the complete index described below.

The single slot is stored in the existing catalog state. General cache crates were considered: `moka` 0.12.16 was released on 9 August 2026 and declares `(MIT OR Apache-2.0) AND Apache-2.0`; it uses best-effort bounds and deferred maintenance [@moka-cache-01216] [@moka-cache-01216-manifest]. `quick_cache` 0.7.0 was released on 27 June 2026 and declares MIT; it offers atomic insertion and lifecycle hooks but describes its table memory as an estimate and can grow that table [@quick-cache-070] [@quick-cache-070-release] [@quick-cache-070-manifest]. Both have recent releases and their direct licences fit the configured allow list; their transitive dependencies were not admitted. Neither removes the need for catalog-specific lease and pressure coordination or supplies this slot's exact fixed bookkeeping bound. A multi-entry workload with measured benefit and an auditable admission bound would change this choice.

Each shared index handle reserves the full audited Arc allocation before cloning. Its Arc is destroyed before that reservation is returned, so the final allocation stays charged even after the index returns its own wrapper credit. This deliberately charges the wrapper twice. Each concurrent builder independently reserves its tree and scratch; the query admission limit bounds their count. This single-slot policy avoids a new dependency and bounds idle retention. Reconsider it if measured workloads show repeated key changes or memory pressure outweighing reuse.

## Geometry and availability

The index contains the stored die, placement row envelopes, placed instance boxes, placed master-pin rectangles, placed physical I/O rectangles and blockages. The Pins layer includes both master pins and physical I/O pins with their actual object kinds and IDs. Each physical I/O row stores one shape, with shape ordinal zero. Instance placement is the lower-left corner after orientation. Master-pin rectangles transform within their master box; physical I/O rectangles transform their local offsets around the placement origin. Both use the eight LEF/DEF transformations with widened intermediate coordinates [@lefdef58]. Placed and fixed objects are included; deleted objects are omitted. Rows resolve the site's size from the library set and combine the oriented site size, origin, count and step. Their envelope covers all sites, including gaps between sites. The database does not store an exact core: the enclosing rectangle of rows is not substituted for one.

Unplaced instances and physical I/O pins have no location geometry. Missing libraries, masters, sites and pin shapes produce explicit layer omissions. A physical I/O shape with zero width or height is unavailable. Physical I/O shapes do not require a master or library. The index never supplies sample geometry. Labels use real placed instance names. Tile-wide logical connections and quantitative density have explicit unavailable results. Selected-net queries provide bounded logical connections through the [view protocol](/design/tools-and-ui/view-protocol/).

The binary tile format is unchanged. A typed `QueryResult<TileMetadata>` accompanies each tile, with the same complete key and tile ID. Each requested layer has at most one unavailable entry, in layer order, with a bounded aggregate reason. `partial` is true when a layer has representable geometry and known omissions; it is false when the projection is wholly unavailable. A valid empty layer has no unavailable entry. Availability describes the projection, including omissions outside the viewport. Record or label-pool truncation is a separate flag. Tile metadata has no continuation cursor.

## Selection and detail

Each request selects `clipped` or `source` bounds. Individual records in `clipped` mode use their intersection with the request rectangle; `source` mode retains the original bounds of each intersecting record. Touching half-open edges emit nothing. Overview envelopes remain clipped in either mode. A bounded maximum heap selects the smallest identities across all matching candidates, so a record limit does not select the first leaves encountered in the tree. Ordering is layer, object kind and raw ID, shape ordinal, then coordinates. Query traversal and heap draining check work and cancellation explicitly. No input-sized sorting call hides traversal work.

Source mode preserves the full geometry of intersecting individual detail records across tile edges. It does not change physical source availability, and it does not disable record-cap truncation; those remain separate response states.

Level of detail is application policy:

| LOD | Projection |
| --- | --- |
| 0 | One nonselectable geometry envelope per requested layer, clipped to the viewport. |
| 1 | Up to sixteen nonselectable envelopes per requested layer on a viewport-relative 4 by 4 grid. |
| 2 | Individual geometry records; labels are explicitly unavailable at this detail. |
| 3 | Individual geometry and requested instance labels. |

Overview envelopes union actual clipped geometry within each bin. They can include empty space between shapes and do not encode a count, occupancy or density. Labels are explicitly unavailable at LOD 0 and 1 as well. Record limits can truncate aggregates. Fine-detail records retain real object IDs; overview records have no selectable object. Offscreen instances do not produce individual records or labels.

Labels are whole UTF-8 strings in the canonical length-prefixed pool. A name exceeding the string limit refuses the query. A full label pool omits whole label records and sets truncation. Frame, output, record, JSON, label and shared-view byte limits are checked before allocation. Conservative envelope admission can refuse a small configured byte limit even when a particular response could fit.

## Spatial dependency and byte proof

The implementation pins `rstar` 0.13.0. Its published interface supports custom parameters and public node traversal [@rstar-013]. Its release build is dated 24 May 2026 [@rstar-013-builds]. It is MIT or Apache-2.0 licensed, and its manifest declares active maintenance by GeoRust [@rstar-013-manifest]. It supplies the maintained R-tree implementation needed here. The index uses incremental insertion with maximum size 4, minimum size 2 and zero reinsertion. These are application choices within the supported interface, selected for bounded work and allocation, rather than upstream performance defaults (6, 3 and 2). There is no measured performance claim.

Only incremental insertion and read-only public-node traversal are admitted. Bulk loading, tree cloning, removal, deserialization and other insertion strategies are outside this certificate. The source pin is commit `82c969d4677a6f624900056e044d7e7ec8439c18`. The accounting model also requires the database's pinned compiler and supported targets. Unknown layouts refuse construction.

Let `n` be the admitted leaf count, `N` the size of `RTreeNode<Leaf>` and `A` the size of the two-variant insertion-action enum, each variant holding one node. The accounting-only enum mirror relies on the pinned compiler layout. The supported 64-bit layouts are `N = 96` and `A = 112` bytes; construction checks both sizes. Before even creating an empty root, construction reserves:

```text
retained tree = 8 * max(1, n - 1) * N
build scratch = 4 * N + 4 * A
```

The initial root allocates five child slots. A split at length five creates a sibling with two or three slots. With pinned `Vec` growth, the possible capacities are 5, 2 to 4 to 8, or 3 to 6. Every child allocation therefore has at most eight slots. Every parent has at least two children except the initial root, so there are at most `max(1, n - 1)` parent allocations. Parent metadata is inline in each node [@rstar-013-node] [@rstar-013-insertion] [@rust-vec-layout] [@rust-rawvec-layout].

The scratch terms cover overlap of an old four-slot allocation with its replacement, and the insertion action vector's four-slot minimum allocation. Zero reinsertion limits the action vector to at most one element after recursion returns. Splitting and unstable sorting are in place. The bound includes requested capacity, not only logical lengths. The index wrapper is additionally charged. Leaves contain only coordinates, identity, layer and shape ordinal, with no owned allocations. Enumeration counts and projects geometry in two charged passes without a scene-copy vector. All arithmetic in admission is checked.

Build scratch stays charged until insertion has completed and scratch backing has been destroyed. Failure destroys the unpublished tree before returning either reservation. Index credit lasts until the actual tree is destroyed. Output admission includes both selection and record capacities, label capacity, metadata strings and wrapper storage. Replies expose only immutable borrowing, so their owned storage cannot be moved out of the credit-owning wrapper. Snapshot publication, indexes and replies contend for one counter. These are requested-layout bounds, not allocator metadata or RSS. Infallible allocations inside `rstar` can still fail at the operating system allocator; preadmission does not make OS allocation failure recoverable.

## Work and arithmetic

A visit is a structural tree node or entry, including one rejected by envelope pruning. It is not each arithmetic operation or envelope copy inside an already visited fixed-size node. With zero reinsertion, insertion follows one parent path and propagates at most one split per level. For `h` parent levels, `7h + 3` bounds structural visits: one parent, up to four children, a grandchild probe and an inserted or split entry per level, plus root replacement. Minimum occupancy bounds height by the leaf count and by the platform word size, yielding at most 451 visits on a 64-bit platform [@rstar-013-insertion].

Before each insertion, the view job checks cancellation and precharges that conservative structural bound; it checks cancellation again after insertion. If the configured check stride is smaller than the count-derived indivisible bound, construction refuses explicitly. It never silently enlarges the stride. The default stride is 1,024. Geometry enumeration independently charges every row, instance, master pin, physical I/O pin, library candidate and shape. Queries use a fixed-depth DFS stack through the public node API and check before each child consideration, including pruned children. They support every positive stride by checking each visit.

Local work is separately bounded. The pinned standard library sorts five elements with insertion sort, at most ten comparisons. The split scans, three small sorts and envelope recomputations take at most 105 envelope reads; subtree selection and merging give the conservative bound `128h + 1`, at most 8,193 at the 64-bit height ceiling [@rust-smallsort] [@rstar-013-insertion]. This is not a wall-clock bound or a claim of 1,024 primitive operations between checks.

Tree envelopes widen each signed i32 DBU coordinate to i128 before subtraction or area arithmetic. A full-range width is at most $2^{32} - 1$, and its area and the bounded overlap sums fit i128. The empty envelope sentinel is merged with a real envelope before area arithmetic [@rstar-013-aabb]. Canonical emitted coordinates remain i32; transformed geometry outside that range gives an explicit error.

## Evidence and reconsideration

Real database/library fixtures check asymmetric boxes and pin IDs for all eight orientations, row site dimensions, clipped and offscreen geometry, missing inputs, detail levels, labels, lease authorization, cancellation, work and byte exhaustion. Reversed insertion-order fixtures check deterministic selection. The test allocator measures isolated same-thread requested peaks, including conservative old-plus-new reallocation overlap. It rejects untracked frees, escaped backing, ledger overflow, nested measurement and arithmetic overflow. Split-pattern tests cover ascending, descending, permuted and overlapping inputs at 0, 1, 2, 5, 16, 127 and 1,024 leaves against the source-derived formula. Five ascending rectangles produced a measured requested peak of 1,696 bytes against the 3,904-byte tree-plus-scratch bound; the empty root requests 480 bytes. These measurements are evidence for the implementation, not a substitute for the capacity proof.

Revisit this decision when the dependency or compiler changes, the supported target set changes, arbitrary smaller insertion strides are required, or measured build/query performance warrants a different structure. Any replacement must retain preadmission, bounded traversal, exact identity and destruction-lifetime accounting.
