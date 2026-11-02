---
title: Power grid
description: Patterns, strategies and execution of a minimal power grid, and the default sky130 plan.
---

## Decision

A minimal power grid is built so that rings, macro connections and IR-driven refinement become new data later, not new commands. Three ideas are kept apart:

- a **pattern** describes geometry only;
- a **strategy** binds a pattern to nets, a region and via rules;
- **execution** builds what the strategies describe.

Every shape carries a tag and a use (`followpin`, `stripe`, later `ring`, `macro_conn`), so a strategy can be removed and rebuilt alone. Nothing of it is built yet; this page is the design the code follows.

```mermaid
flowchart TD
  sn["floorplan.supply_nets"] --> plan["floorplan.pdn_plan: patterns and strategies"]
  plan -->|"pdn extension"| exec["floorplan.pdn: execution"]
  via["Via rules from the library"] --> exec
  exec -->|"special segments and vias"| chk["floorplan.pdn_check"]
  chk --> drc["sc-drc rule check"]
  exec -.-> rm["floorplan.pdn_remove"]
```

## Commands

| Command | Kind | Does |
|---|---|---|
| `floorplan.supply_nets` | mutation | Declares power and ground nets; connects cell PG pins by pin-name pattern from the library's PG pin data; reports cells with unconnected PG pins |
| `floorplan.pdn_plan` | mutation | Stores patterns and strategies in a checkpointed `pdn` extension |
| `floorplan.pdn` | mutation | Builds all or named strategies; commits once |
| `floorplan.pdn_check` | query | Every cell PG pin reaches the grid; missing vias at crossings; floating shapes; rule check of the PG shapes through `sc-drc` |
| `floorplan.pdn_remove` | mutation | Removes the shapes of a tag or strategy |

**Patterns.** `rails` has a layer (default the cells' rail layer, `met1` on sky130), a width taken from the cell rail pins, and runs along every row. `straps` has a layer, direction, width, spacing, pitch, offset and net order.

**Strategies.** A strategy names a pattern, the nets, a region (default the core), a via rule per layer pair (from the LEF generated via rules) and blockages.

**Execution.** `floorplan.pdn` writes segment rows of kind special with the shape use, and generated vias at every crossing of different layers of one net, stacked through intermediate layers by the via rules. It honours blockages and macro obstructions. Power wiring read from a DEF is treated as fixed obstacles by the routers.

**Decision: plan and execution are separate; the plan is stored data.** Evidence: a strategy that is data can be removed, rebuilt, compared and extended without a new executor. Revisit when: a flow needs a pattern the executor cannot express, for example a ring around a macro with its own pitch.

## The sky130 default plan

`met1` follow pins on rows, vertical `met4` and horizontal `met5` straps at knob pitches, stacked vias `met1` to `met4` at rail and strap crossings and `met4` to `met5`. Knob defaults come from the published configuration of the open sky130 reference flows or from our measurement, and are recorded here with their source when set.

## Later patterns

Rings, macro connection patterns, regions with their own pitch, and a grid refined from IR-drop analysis come as new pattern kinds or plan changes with the same executor. The analysis changes the plan and `floorplan.pdn` runs again. The comparison of strap pitch against routability and IR drop is listed on the [extension points](/design/routing/extension-points/) page.
