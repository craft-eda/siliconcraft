---
title: View protocol
description: Bounded view identities, leases and queries.
---

The view protocol connects clients to immutable database publications. `sc-view` defines wire types, framing, validation and the client; `sc-app::view` owns publication, queries and the server. [View transport](/design/tools-and-ui/view-transport/) describes how a client reaches a service.

```mermaid
flowchart TD
  db["Database"] --> catalog["Published view catalog"]
  catalog --> lease["Lease and view key"]
  lease --> query["Bounded queries"]
  query --> client["Validated client replies"]
  client --> ui["Workstation"]
```

## Frame and identity

A view key contains a session, design, generation, epoch and revision. Object references include the complete key, table kind and raw ID. A lease grants access to one exact view; renewal, release, expiry and disconnect affect that lease, and a query validates its key and lease again. Old retained views can remain valid while a newer view is published. Structural key ordering does not imply freshness.

The custom version 1 frame has a 24-byte header and carries JSON or a binary tile. The JSON protocol uses a restricted JSON-RPC profile with canonical request IDs and explicit errors [@json-rpc-2; @rfc8259]. Hello requires a matching protocol version and reports the service limits. Frame, JSON, request, output and shared-view limits bound retained work. See [frame](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-view/src/frame.rs), [identity](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-view/src/identity.rs) and [limits](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-view/src/limits.rs) for the current encoding and checks.

The fixed binary tile layout has canonical encoding and validation. Protocol 1.10 uses 32-byte records and gives physical rectangles an explicit technology-layer ID. Placed via rectangles also carry the owning definition's cut-layer ID. Rectangle flag 2 is reserved for objectless via geometry: the auxiliary word holds the physical layer and the raw-object word holds the owning cut layer. The client requires that owner to name a cut layer in the catalog. Hiding a cut layer hides the via's own cuts and metal enclosures, while connected route geometry remains visible. Each tile query requires a minimum physical rectangle area in source DBU squared; zero requests full precision. Correlated metadata carries the view key, tile ID, a bounded layer catalog, availability and truncation. The catalog preserves layer type, routing direction and source stack order; explicit library vias can establish a cut's lower routing layer. Missing or ambiguous relationships remain null. Source-content classification is currently unknown, so catalog presence does not promise drawable shapes. The client rejects tile records with unknown layer IDs; the workstation rejects inconsistent catalogs within one view. Technology visibility filters resident geometry locally, without copying shapes or discarding the cache. There is no benchmark claiming an advantage over schema-based serialization. Reconsider the layout if interoperability or versioning needs outweigh it, while retaining bounded and canonical output. [View geometry](/design/tools-and-ui/view-geometry/) describes the source data and detail levels.

## Publication and queries

The catalog admits immutable snapshots against shared byte and lease limits. Publication may refuse when its handoff or budget is exhausted; it does not change the database. The handoff is full when every cell holds a candidate the worker has not yet taken: the worker locks only filled cells and empties a cell under its lock, so the producer's nonblocking attempt meets it only while it takes a candidate. Queries and their outputs retain credit until their backing is destroyed. The server bounds connections, queued work and output, and gives cancellation separate admission. Deadlines and cancellation apply to query work, while a serialized session owner governs commands. Query cancellation does not cancel engine work. See [publication](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/publication.rs) and [server](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-app/src/view/server).

The server supports properties, geometry, paged hierarchy, name search and joined-net inspection. Cursors bind the query and view; they do not grant authority. Joined nets follow logical hierarchy boundaries, matching port names and optional bit indices [@ieee1800-2023]. Shared or cyclic hierarchy is reported explicitly where a unique occurrence cannot be established. Selected-net lines connect available endpoint anchors for display and do not represent routes. [Hierarchy](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/hierarchy.rs), [search](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/search.rs) and [connectivity](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/connectivity.rs) define the query behavior.

Hierarchy traversal uses vectors over database IDs rather than the maintained MIT or Apache-2.0 `petgraph` 0.8.3 dependency: the queries need explicit allocation admission and work checks on each visit [@petgraph-083; @petgraph-project]. Reconsider a general graph API if it supplies these bounds or measurements show a benefit. In a fixture with 65 modules, 64 module instances and 2,048 nets, the first name-search page of 17 entries used 1,713 charged work units and retained 14,159 output bytes on the audited target. This measures requested allocation and deterministic work, not latency or RSS.

Journal queries expose the current publication's applied boundary and redo tail, not historical snapshots. The Console uses the serialized command owner; checkpoint sessions reject mutation, and live sessions can admit it. A final command report carries the outcome and diagnostics, even if a display lease expires. See [history](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/history.rs) and [commands](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/commands.rs).

## Timing availability

A service can capture explicit resolved timing configuration alongside a publication, including signal and clock wire layers and their resistance and capacitance settings. `sc serve --timing-config FILE` requires the complete configuration and rejects missing, duplicate or unknown fields. Timing identity combines the structural view key with a digest of that configuration. The current timing query reports missing inputs or `bounded_analysis_unsupported`; it does not run a timing analysis or return timing values. The sample timing display is separate. See [timing queries](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/timing.rs) and [timing configuration](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-app/src/view/timing_config.rs).
