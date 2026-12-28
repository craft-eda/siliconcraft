---
title: Clock tree synthesis
description: Stages, crates, commands, the flow recipe and the decisions behind clock tree synthesis.
---

This group covers the clock tree synthesis (CTS) design: the stages, the crates, the commands, the decisions behind them and the interfaces that keep other published methods possible. The clock tree record with its hooks, `cts.adopt`, `cts.report`, `cts.remove`, the user data commands, `cts.check` and `cts.build` are built; the rest is the design the code follows. The [capability matrix](/overview/capabilities/) holds the status of each part.

CTS builds the clock network of a placed, legal design: buffers and wires from each clock source to every register clock pin, with low skew, short latency and clean slew. It has three jobs. As an estimator it gives pre-CTS timing the clock arrival at each clock gate. As a builder it commits a buffered, legal tree and records it. As a tuner it refines a tree, its own or one built elsewhere, against the real timer.

## Stages

| Stage | Delivers |
|---|---|
| C0 Timer readiness and schedule | Propagated clocks in a clock pre-pass with clock slew, latency rules, the latency annotation table with zero-offset and offset kinds, a per-net wire source with Steiner trees on clock nets, clock design-rule checks, incremental clock edits, latency, skew and register-pair queries (the [timer requirements](/design/cts/timer-requirements/)); `cts.schedule` on ideal clocks |
| C1 Trial tree | The trees of `cts.build` made in memory up to the commit, and the clock arrival at each clock gate stored in the latency annotation table; `cts.annotate` (see [Trial trees](/design/cts/tree-building/#trial-trees)); the corpus flow runs it once, right before the setup repair of the first placement |
| C2 Build | `cts.check`, `cts.build`, the `ctree` extension with its transaction hooks, `cts.adopt`, `cts.report`, `cts.remove` |
| C3 Refine | `cts.refine`: buffer sizing, relocation and repeaters against the timer, each pass kept or undone by it, on built and adopted trees; wire detour and delay buffers |
| C4 Useful skew and hold | Building and refining to the schedule's targets; hold repair and concurrent clock and data optimisation as `opt.*` steps |
| C5 Gates and power | Clock gate cloning, merging and moving; activity-aware cost |
| Later | Meshes and multisource trees, routing rules and shielding, multi-corner tree resynthesis |

C0 is useful alone: a netlist whose tree another tool built can be read and timed in propagated mode, and pre-CTS optimisation sees the scheduled latencies. That run is also the first correlation of propagated timing with an external timer. Its decisions are C0-D1 to C0-D13 on [Timer requirements](/design/cts/timer-requirements/).

```mermaid
flowchart TD
  sdc["Constraints and placement"] --> sch["cts.schedule: target offsets on ideal clocks"]
  sch -->|"latency annotations"| chk["cts.check"]
  sdc --> chk
  chk --> bld["cts.build: cluster, merge, buffer, embed, legalise"]
  ext["Tree built elsewhere"] --> adp["cts.adopt"]
  bld -->|"ctree extension"| ref["cts.refine against the timer"]
  adp -->|"ctree extension"| ref
  ref --> rt["route.global, route.detailed"]
  rt --> opt["opt.*: useful skew moves, hold repair"]
```

## Crates

| Crate | Layer | Holds |
|---|---|---|
| `sc-ctree` | L2 | The clock tree record `ctree` and the work on it every stage shares: adoption of a netlist tree, the transaction hook, removal, the report and the user data; below every crate that reads the record, and with no dependency on the timer |
| `sc-cts` | L3 | The tree builders on plain data: clustering, the merges of deferred-merge embedding, buffering, embedding and the Elmore evaluation of a built tree; later the refinement passes and skew schedulers. It depends on `rstar` for the partner search of merges, not on `sc-timing`: `sc-app` traces the trees, characterises the clock cells through the timer and commits the result |

`sc-cts` reads delays through its `DelayModel` trait; `sc-app` fills the characterised model from the timer, the same split as placement and routing. Unit tests of the builders run on Elmore delay alone. DME, clustering and the scheduling graph algorithms are our own code: no maintained Rust crate implements them. The LP scheduler uses `good_lp` with the pure-Rust `microlp` solver, the routing choice; an out-of-process solver can sit behind the same trait as a [worker process](/design/platform/worker-processes/).

## Commands and facts

| Command | Kind | Requires | Provides | Invalidates |
|---|---|---|---|---|
| `cts.check` | query | library, netlist, constraints, placed | | |
| `cts.annotate` | mutation | library, netlist, constraints, placed | latency annotations | |
| `cts.schedule` | mutation, cancellable | library, netlist, constraints, placed | latency annotations (offsets) | |
| `cts.build` | mutation, cancellable | library, netlist, constraints, floorplan, legal | clock_tree | parasitics |
| `cts.adopt` | mutation | library, netlist, constraints, placed | clock_tree | |
| `cts.refine` | mutation, cancellable | clock_tree, legal | clock_tree kept | parasitics, global_routed, routed |
| `cts.report` | query | netlist, clock_tree | | |
| `cts.remove` | mutation | netlist | | clock_tree, parasitics |
| `cts.group`, `cts.balance_point`, `cts.exclude` | mutation | netlist, constraints | user data in the record | |
| `timing.clock_latency`, `timing.clock_skew` | query | library, netlist, constraints | | |
| `timing.drc` | query | library, netlist | | |

- `cts.check` runs before the build and reports each finding as a coded diagnostic: the clock cell list is set and its cells exist, are buffers and are usable (`CTS0001` to `CTS0004`); slew and capacitance limits present (`CTS0005`, `CTS0006`); register clock pins that no clock tree reaches (`CTS0008`); trees that meet or loop (the trace errors of `cts.adopt`); generated clocks, which get their own trees (`CTS0015`); clocks with no source or on an output port, which have none (`CTR0005`, `CTR0009`); inverters that stay for the clock sense of their sinks (`CTS0019`); a design with no tree to build (`CTS0018`); the build notes of the timer. Fan-out limits and the paths of generated clocks to their masters are not checked. `cts.build` runs the same checks and refuses on the first error.
- `cts.annotate` builds the trees of `cts.build` in memory, as far as its commit, and stores the clock arrival at each clock gate in the timer's latency annotation table, so timing with ideal clocks sees the early clock at the gates. It needs a placement but not a legal one, edits nothing but the table, and refuses a design that has a clock tree record (`CTS0034`), where the propagated latency wins. The corpus flow runs it once, right before `timing_gp`, with the clock tree knobs of `cts` and the timer knobs of the timed steps; `timing_legal` reads the table too, `cts_check` and `cts` do not.
- `cts.schedule` needs only constraints and a placement. It times with ideal clocks, computes target offsets from the setup and hold slacks of register pairs and writes them into the same table as `Offset` entries, next to the zero-offset `Absolute` entries of `cts.annotate`. `cts.build` builds to them and `cts.refine` tunes to them.
- `cts.adopt` derives the `ctree` record from a tree already in the netlist, for example one built by OpenROAD or read with the netlist. `cts.refine` and `cts.report` run on adopted trees. `cts.report` gives the figures of the record (levels, sinks, repeaters, nets, planned wire); latency and skew come with propagated clocks in the timer. Its work past the timer is split by cost, not by tree: units of at most 1024 record nodes (a node is a pin of one net) for the Steiner wire and the sink pins, which are found by pin ID, sorted in parallel and matched with the sorted latencies of `Timer::clock_latency` by binary search; the global skew of a tree is a fixed-tree reduction. The loop over the trees and their clocks is serial, a few steps per tree, and the repeater areas of a tree are summed in node order, so the figures do not depend on the threads.
- Skew groups, balance points and exceptions are user data, set by `cts.group`, `cts.balance_point` and `cts.exclude`. They are recorded in the record by pin name, outlive adoption, removal and dropped trees, and enter the step hash. `cts.build` does not use them and says so (`CTS0033`).
- Hold repair and concurrent clock and data optimisation are `opt.*` steps of optimisation that use CTS moves through the `ctree` hooks. They are not `cts.*` commands.
- The fact `ClockTree` means the trees in `ctree` match the netlist and placement. `cts.build` and `cts.adopt` provide it; `cts.refine` and every transaction whose clock-cell edits the `ctree` hooks absorb keep it. `place.global` and `place.detailed` move sinks and invalidate it. Contracts are static, so `place.legalize` keeps the fact in its contract; with `scope = all` it drops the trees from the record (`CTR0102`), and a command that needs live trees then fails with `CTR0201`; `scope = illegal` keeps them.
- After `cts.build`, flows set `timing.clocks = propagated`.
- A mutation commits once, so undo restores the old state; engines never commit per iteration.

**The flow is a recipe.** CTS is a set of composable commands, not one command:

```text
cts.schedule        optional: useful-skew targets on ideal clocks
cts.check
cts.build           or cts.adopt for a tree built elsewhere
cts.refine          target: zero skew, or the schedule
route.global, route.detailed
opt.*               useful-skew moves, hold repair
```

## Pages, in reading order

1. [Tree building](/design/cts/tree-building/): the clock graph, the `ctree` record, characterisation, the tree builders, embedding and determinism.
2. [Refinement and useful skew](/design/cts/refinement-and-useful-skew/): the tuning passes, the cost model, the skew scheduler and clock gates.
3. [Timer requirements](/design/cts/timer-requirements/): what the timer must do before CTS can be built or checked.
4. [Verification](/design/cts/verification/): the external verdicts, the benchmarks, the gates per stage and the tests.
5. [Extension points](/design/cts/extension-points/): the interfaces that keep other methods possible and the experiments that compare them.

## Decisions

Every decision below has its evidence and its revisit condition here or on the page named in the last column.

| ID | Decision | Evidence | What would change it | Page |
|---|---|---|---|---|
| D1 | Stage order: timer readiness first, the estimate next, then the build | Every later gate is a timing number in propagated mode; the timer stage alone times trees built by other tools, which is also the baseline of the build gate | A stage proves useful without its predecessor | This page |
| D2 | New L3 crate `sc-cts` without a dependency on `sc-timing`; a delay provider trait in `sc-app` | The same split as placement and routing; builder tests run on Elmore alone | A same-layer edge costs less than the trait | This page |
| D3 | Level-by-level clustering with zero-skew DME clusters and per-level cell choice is the default `TreeBuilder`; buffered greedy DME with sink clustering and sink offsets is a peer builder; the generalised H-tree and a multi-level top are options | On the sky130 Ibex the level builder left 88 ps of global skew under the external timer against 206 ps for greedy DME, at lower latency: the clock wire of a 130 nm layer balances only picoseconds, so equal buffer levels matter more than the tapping point; DME keeps the least wire inside each cluster [@chao92; @tsay93; @han20] | The ISPD part of the experiment, or greedy DME with level-balanced buffering, favours the merge builder | [Tree building](/design/cts/tree-building/) |
| D4 | The clock cell list `cts.cells` is required; an empty list is an error | sky130 marks no cell for clock use; a fallback would put data-path buffers with unbalanced rise and fall into clock trees | A library marks clock cells, and that mark is read instead | [Tree building](/design/cts/tree-building/) |
| D5 | The tree is stored as a checkpointed `ctree` extension, kept up to date by transaction hooks, and derivable from a netlist tree by `cts.adopt` | Removal, optimisation, routing guides and rules, the GUI and the timer's wire model all need roles and the planned topology; hooks let hold repair and optimisation edit the tree without losing it | Deriving the record on demand costs less than keeping it | [Tree building](/design/cts/tree-building/) |
| D6 | Before routing, clock nets are timed on the planned topology from `ctree`, not on a fresh Steiner tree | A fresh tree disagrees with the embedding by construction, so our skew and the router's result would differ | Clock routing does not follow the planned topology | [Timer requirements](/design/cts/timer-requirements/) |
| D7 | Zero skew within one group per clock is the default; a bounded skew per group is a knob | Zero skew is the published target of DME [@chao92]; bounded skew trades wire for skew [@huang95; @cong98] | A measured trade-off favours a bound | [Tree building](/design/cts/tree-building/) |
| D8 | A generated clock's tree is built from its source pin and is not balanced against its master by default; the inter-clock latency is reported | Balancing is a skew-group option, not a rule | A design needs balanced generated clocks by default | [Tree building](/design/cts/tree-building/) |
| D9 | Buffers and inverters already on clock nets are removed and rebuilt (`cts.existing = rebuild`); gates and user cells stay; `keep` keeps them | A clean rebuild is the only way to reach the builder's targets; `cts.adopt` covers trees that must stay | Netlists arrive mostly with good trees | [Tree building](/design/cts/tree-building/) |
| D10 | The default skew scheduler is a graph algorithm (minimum mean cycle); an LP scheduler is an experimental implementation behind the same trait and the test oracle; scheduling runs before CTS on ideal clocks | Graph methods scale to large designs and are deterministic with no external solver [@albrecht99; @held03]; the LP is the exact formulation [@fishburn90]; scheduling before the build is the published order [@held03] | The LP scheduler wins on slack at an acceptable run time on the pinned designs | [Refinement and useful skew](/design/cts/refinement-and-useful-skew/) |
| D11 | The verdict comes from external tools: OpenSTA in propagated mode on our SPEF, OpenROAD extraction, OpenROAD's CTS on the same placement as the baseline, and the equivalence gate on every CTS netlist | Our skew numbers are self-checks, as for equivalence and routing | A packaging problem blocks a tool | [Verification](/design/cts/verification/) |
| D12 | The ISPD 2009 and 2010 benchmarks are used if an archived copy is found; without the evaluator, an `xtask` evaluator from the published definitions with ngspice is the verdict | The contest pages are offline; the definitions are published [@ispd09cts; @ispd10cts] | An archived evaluator turns up | [Verification](/design/cts/verification/) |
| D13 | Memory and time figures are targets, not gates | They are sizes and estimates, not measurements of our code | A budget gate sets numbers from measurements | [Tree building](/design/cts/tree-building/) |
| D14 | Parts with no published source take the nearest published method: tuning passes [@contango10; @lkm10], gated clock routing [@ohpedram01], activity-driven design [@farrahi01]; the combination of hold and power terms in the scheduler is our engineering on top of [@albrecht99] | Algorithms come from published sources only | A published method for the combination appears | [Refinement and useful skew](/design/cts/refinement-and-useful-skew/) |
| D15 | The timer follows a clock through buffers, inverters, integrated clock gates and the plain gates and muxes that lead to a clock pin; the inferred clock gating checks on plain gates are not done (their gating pins are listed by `TIM0514`), and `set_clock_gating_check` is skipped with the warning `SDC0033` | Synthesis maps a behavioural clock gate to a latch plus a gate, and the published clock semantics propagate a clock through combinational cells; a clock stopped at the gate leaves the registers behind it without a clock | The inferred gating checks are built, or a design needs a clock stopped at a gate | [Timer requirements](/design/cts/timer-requirements/) |
| D16 | Hold repair is an `opt.*` step on the optimisation buffering and sizing API, using CTS moves through the `ctree` hooks; CTS has no data-path buffer inserter | One buffering implementation; hooks keep the tree valid | The optimisation API cannot express a CTS move | [Refinement and useful skew](/design/cts/refinement-and-useful-skew/) |
| D17 | With one scenario, CTS builds and checks in that scenario and records it in the tree metadata of the clock tree record; with several, it builds in `cts.scenario` and refines on the worst over all | The timer has one scenario; all delays in the traits are per-scenario vectors, so more scenarios need no interface change | Several scenarios land and a multi-corner method [@roy14] is measured better | [Extension points](/design/cts/extension-points/) |
