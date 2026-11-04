---
title: Native workstation
description: Native inspection of checkpoints and live sessions.
---

The native workstation opens a local checkpoint or an explicitly selected sample. A persistent local live session also permits commands and follows accepted changes. The source checkpoint remains unchanged. The sample is illustrative; it is not a substitute for missing source data.

```mermaid
flowchart TD
  source["Checkpoint"] --> service["Local service: database and live session"]
  service -->|"Leased geometry tiles"| client["sc-view: transport and reply cache"]
  client --> ui["sc-ui: visible tiles, selection and panels"]
  ui --> renderer["sc-render: canvas drawing and picking"]
  ui -->|"Console commands"| service
```

## Responsibilities

| Component | Owns |
| --- | --- |
| `sc-app` service | Database, commands and immutable view publication |
| `sc-view` client | Protocol validation, transport and charged reply ownership |
| `sc-ui` | Tile scheduling, session state, selection, panels and preferences |
| `sc-render` | Coordinate transforms, drawing and picking |
| `sc-craft-adapter` | Shared native menus, docking and window facilities |

The native shell reuses the shared application UI [@craft-application-ui; @craft-libs-ui]. The connected interface exposes geometry, properties, hierarchy, name search, logical net endpoints, command reports, metrics and current-publication history. Connected timing values are unavailable. The timing and layout sample views are separate fixtures.

A local checkpoint opens through a managed service and a view client. Opening, polling and dropping UI state do not wait on the service process. The outer event-loop shutdown boundary joins registered workers and reaps their owned processes, including on error or unwind. See [view transport](/design/tools-and-ui/view-transport/) for discovery and connection ownership, and the [session](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-ui/src/session) and [shutdown](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-ui/src/shutdown.rs) code for lifecycle details.

## Display and interaction

The canvas requests bounded tiles for the visible region and composes same-view tiles into a scene. Exact geometry can remain visible while the view refines, and the UI marks stale or incomplete data rather than treating it as current. Coarse envelopes do not stand in for exact pins or row shapes. Selection resolves real object identities through the same leased view. Logical net lines are display aids, not routes. Geometry availability and detail levels are described in [view geometry](/design/tools-and-ui/view-geometry/).

The bounded `lru` 0.18.5 cache orders resident tiles; the application accounts for bytes and ownership separately. The crate is maintained and MIT licensed, and fits the workspace's Rust version [@lru-0185; @lru-0185-manifest; @lru-changelog]. Reconsider this choice if measured request traffic or retained memory makes the cache unsuitable. The implementation is in [tile sessions](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-ui/src/session/tiles.rs) and the [scene renderer](https://github.com/zarubaf/siliconcraft/blob/main/crates/sc-render/src/scene.rs).

The Console submits discovered registry commands through the session. History describes the current publication's journal, while metrics come from final command reports. Activity and diagnostic receipts are bounded summaries; the complete command report retains its diagnostics. The interface uses the shared theme and supports brightness preferences. [Panels](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-ui/src/panels) and [console](https://github.com/zarubaf/siliconcraft/tree/main/crates/sc-ui/src/console) contain the interaction details.

## Evidence

On an M1 MacBook Air at 1200 by 720 points, a local live session with 280,065 visible records completed 100 input bursts per case after warmup. Camera p50/p95 was 69.003/81.867 ms for overview pan and 12.026/14.147 ms for overview zoom; complete-scene p50/p95 from the last input was 12.295/14.637 ms and 290.013/321.660 ms respectively. The 400 measured windows issued no tile requests or decodes. These results describe that resident-tile workload, not opening time, general latency, CPU or RSS. The input checkpoint SHA-256 was `66c5cfa83e5ac5994466303c01eb666cfaddb49fc29cd651991f8c78ce62658c`.
