---
title: Routing suites
description: The benchmark sets pinned for global routing, detailed routing and the routing estimate, and the targets set on them.
sidebar:
  order: 10
---

No routing harness exists yet, so no routing result is recorded. This page pins the sets the routing gates run on and the size targets of the estimate; the gates and the external checkers are on [Routing verification](/design/routing/verification/).

## Sets

| Set | Use | Published tables to pin |
|---|---|---|
| ISPD 2007 global routing [@ispd07gr] | Overflow and wirelength | NTHU-Route 2.0 [@nthuroute2-10], NCTU-GR 2.0 [@nctugr2-13], FastRoute 4.0 [@fastroute4-09] |
| ISPD 2008 global routing, 16 designs [@ispd08gr] | Global routing gate | as above |
| ISPD 2018 detailed routing, 10 designs [@ispd18dr] | Guide quality, pin access, detailed routing | TritonRoute [@tritonroute21], Dr. CU 2.0 [@drcu2-19], CUGR with a detailed router [@cugr20] |
| ISPD 2019 detailed routing, 10 designs [@ispd19dr] | Detailed routing with more rules | as above |
| ISPD 2024 and 2025 global routing contests [@ispd24gr; @ispd25gr] | Estimate and global routing at scale (millions of nets); 2025 adds timing | Contest result tables |
| sky130: Ibex (smoke), the corpus designs, the largest pinned design | All stages on a real PDK | None: the external DRC and LVS verdict only |

Downloads go into the benchmark shell as for the placement benchmarks. ISPD 2024 is used from the estimate stage on, for runtime and memory.

## Gates

Each set has its gate on [Routing verification](/design/routing/verification/#gates-per-stage):

- ISPD 2007 and 2008 global routing: total overflow by the contest definitions, and wirelength against the pinned tables. The evaluator is the contest script if found, else an `xtask` evaluator from the published definitions [@ispd08gr].
- ISPD 2018 and 2019 detailed routing: zero shorts, opens and rule violations by OpenROAD's checker; wirelength and vias within a margin of the pinned TritonRoute table. Contest violation counts are not compared.
- ISPD 2024 and 2025: runtime and memory of the estimate and of global routing, as targets.
- sky130: zero DRC errors from Magic, LVS clean by Netgen, zero antenna violations by OpenROAD's antenna checker, and the estimate correlation gates against OpenROAD.

## Estimate targets

At 16 threads on the 61 GB host. "Incremental" is pass 1 on 1 % dirty nets plus the pass-2 replay over `R`, on a routable design. These are targets, not gates.

| Design | Full estimate | Incremental, 1 % of nets | Peak memory beyond netlist and placement |
|---|---|---|---|
| Design S (5M nets, sky130) | < 60 s | < 5 s | < 3 GB |
| `mempool.minpool` placed (1M cells) | < 15 s | < 1 s | < 1 GB |
| Largest ISPD 2024 design [@ispd24gr] | < 120 s | not run | < 6 GB |
| Synthetic, 70M nets, sky130 | < 15 min | < 60 s | < 12 GB |
