---
title: Routing verification
description: External verdicts, benchmarks, per-stage gates and the determinism tests.
---

## Decision

Our checker and our metrics are self-checks. The verdict for a gate comes from an external tool, as for equivalence. A benchmark result that the external tool rejects fails CI on the benchmark job. Nothing of it is built yet; this page is the design the gates follow.

```mermaid
flowchart TD
  rt["Routed design"] --> gl["Global routing: contest evaluator"]
  rt --> dd["Detailed rules: OpenROAD checker"]
  rt --> sk["sky130: Magic DRC, Netgen LVS"]
  rt --> an["Antenna: OpenROAD antenna checker"]
  gl --> gate["CI gate"]
  dd --> gate
  sk --> gate
  an --> gate
  own["sc-drc route.check"] -.->|"self-check, compared"| gate
```

## External verdicts

| Check | Tool | Why |
|---|---|---|
| Global routing overflow and wirelength (ISPD 2007 and 2008) | The contest evaluation script, else an `xtask` evaluator from the published definitions [@ispd08gr] | Defines the published numbers |
| Detailed rules on ISPD 2018 and 2019 and sky130 LEF rules | The OpenROAD design-rule checker at a pinned commit | Independent code from ours; already in the reference shell |
| sky130 DRC with the full rule set | Magic with the open sky130 technology file | The sign-off DRC of open sky130 flows |
| sky130 LVS (opens, shorts) | Magic extraction plus Netgen | Separate binaries, run by `cargo xtask` only |
| Antenna | The OpenROAD antenna checker | An independent implementation of the LEF model |

Tools are run by `cargo xtask` only, never linked. Command names and options of each tool are verified at the pinned version and recorded here. Magic and Netgen are packaged in the nix shell; if nixpkgs lacks them, a derivation in the repository provides them.

**Decision: external verdicts.** Evidence: an independent implementation catches the false negatives that would hide in our own metrics, which is the largest risk of the rule checker. Revisit when: packaging blocks a tool.

**Decision: the global routing evaluator.** The contest page for ISPD 2008 is offline and its script was not found. An archived copy is used if one turns up. Otherwise a small `xtask` evaluator computes overflow and wirelength from the published definitions [@ispd08gr], cross-checked by hand on small cases, and its result is the verdict. Revisit when: an archived script turns up, which then replaces the evaluator.

**Decision: contest violation counts are not compared.** The ISPD 2018 and 2019 contests counted violations with a tool we cannot run and do not use [@ispd18dr; @ispd19dr]. We gate on zero violations from our external checker and compare only wirelength and vias with the published tables. Revisit when: published counts from the external checker exist.

## Benchmarks

| Set | Use | Published tables to pin |
|---|---|---|
| ISPD 2007 global routing [@ispd07gr] | Overflow and wirelength | NTHU-Route 2.0 [@nthuroute2-10], NCTU-GR 2.0 [@nctugr2-13], FastRoute 4.0 [@fastroute4-09] |
| ISPD 2008 global routing, 16 designs [@ispd08gr] | Global routing gate | as above |
| ISPD 2018 detailed routing, 10 designs [@ispd18dr] | Guide quality, pin access, detailed routing | TritonRoute [@tritonroute21], Dr. CU 2.0 [@drcu2-19], CUGR with a detailed router [@cugr20] |
| ISPD 2019 detailed routing, 10 designs [@ispd19dr] | Detailed routing with more rules | as above |
| ISPD 2024 and 2025 global routing contests [@ispd24gr; @ispd25gr] | Estimate and global routing at scale (millions of nets); 2025 adds timing | Contest result tables |
| sky130: Ibex (smoke), the corpus designs, the largest pinned design | All stages on a real PDK | None: the external DRC and LVS verdict only |

Downloads go into the benchmark shell as for the placement benchmarks. ISPD 2024 is used from the estimate stage on, for runtime and memory.

## Gates per stage

- **Data.** sky130 technology LEF vias and rules in the library. A routed DEF from OpenROAD (sky130, Ibex) reads, writes and reads back equal, with zero ignored wiring constructs. ISPD 2018 and 2019 DEFs and guides read with no error.
- **Estimate.** On ISPD 2018 and 2019 and on sky130 designs, the estimate's overflow map correlates with the full global route's map (rank correlation per GCell, threshold set at the gate review) and predicts the full router's overflowed GCells better than RUDY [@rudy07]. `timing.wire = groute` per-net wire C correlates with post-route extraction from OpenROAD on the same placement, using the timing correlation harness. Runtime stays within the budget on the largest ISPD 2024 design.
- **Global.** ISPD 2008: total overflow by the contest definitions is 0 on every design the pinned table routes with zero overflow; wirelength is within +5 percent geometric mean and +10 percent per design of the pinned table (the form of the placement gate). ISPD 2018 and 2019: OpenROAD's detailed router run on our guides gives a violation count no worse than on its own global router's guides, both checked by OpenROAD's checker. This is the independent verdict on guide quality.
- **Pin access.** Every pin of every sky130 master and of the ISPD 2018 and 2019 cells has an access point or is reported by code. A test layout with a via on every chosen access point is clean under the external checker.
- **Detailed.** ISPD 2018 and 2019: zero shorts and opens and zero violations of the rules in our checker's list by OpenROAD's checker; wirelength and vias within a margin of the pinned TritonRoute table. sky130: zero DRC errors from Magic and LVS clean by Netgen on Ibex and the largest pinned design. Our checker agrees with the external one on the pinned set for the rules in its list: every external violation of such a rule is found by ours, and ours reports nothing the external tool does not. Violations of rules only the sign-off deck has are fixed by router margins or reported, and counted apart.
- **Repair.** Zero antenna violations by OpenROAD's antenna checker on sky130 designs.

## Determinism and tests

- Results are bit-identical at 1, 8 and 16 threads and after resume from a checkpoint.
- Hand-made grids: a two-pin net, an L and a Z with known costs, a blocked edge, a forced via stack, compared against `pathfinding::dijkstra` on the same small grid as the oracle.
- Capacity model: hand-computed capacities for a GCell with a blockage, an obstruction and pins.
- Property tests with a fixed seed: routes connect all pins of the net; demand equals the sum of routes; equal results at 1 and N threads; checkpoint and resume equal.
- Rule checker: one hand-made layout per rule with a violation and its fixed version; each asserts the code and the rectangle.
- Readers: construct tables and round-trip tests for DEF wiring, guides and the contest formats, and crafted inputs for counts and ranges.

## Time and memory

The bounds on the [routing](/design/routing/) page and the budgets on the stage pages are targets, not gates, until a budget measurement sets gates from measured numbers.
