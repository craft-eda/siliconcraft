---
title: Timing-driven synthesis extension points
description: The interfaces that keep other published methods possible, and the experiments that compare them.
---

## Decision

No decision of timing-driven synthesis may make another published method hard to adopt or to compare by experiment. Each point below is an interface added from the start. The table records what each interface keeps open, the experiment that compares the alternatives, and what would change the default. E2 (`TimingProvider`, with scalar boundary times as E4's default) and E11 (`WireModel`, with `none`) exist in `sc-synth`, without arrival and required time per literal, the WNS and positions; the other interfaces are the design the code follows, and no comparison has been run.

```mermaid
flowchart TD
  wm["E11 WireModel"] --> prov["E2 TimingProvider"]
  bt["E4 Boundary times"] --> prov
  prov --> md["E1 MatchDelay"]
  lv["E13 Library view"] --> md
  md --> obj["E3 CoverObjective"]
  sel["E14 Critical-set selector"] --> obj
  cs["E5 Cut sources"] --> obj
  obj --> map["Mapper"]
  map --> pv["E15 Map record"]
  pv -->|"noncritical scope"| map
  map --> fb["E6 FanoutBuilder"]
  fb --> sz["E7 Sizer"]
  pol["E8 RecipePolicy"] --> mv["E12 Moves and the what-if"]
  lm["E9 LogicMove"] --> mv
  dp["E10 Datapath catalogue"] --> mv
  sz --> mv
```

| ID | Interface | Implementations | Keeps open | Experiment |
|---|---|---|---|---|
| E1 | `MatchDelay`: `pin_delay(cell, pin, load)` and `fanout_delay(load, cell)`, the fanout costed per candidate; the reference capacitance `C_ref` a model parameter | Own-cell gain line at `h_t` with the ideal-tree stage count and the candidate's `C_in` (default); family line; sizeless actual gain (structural load over the mean input capacitance of the family) [@hu03]; load-binned delay; logical-effort load distribution; a slew term | Load-dependent and sizeless mapping | Rank correlation of pass-D arrival with slack after sizing and after place and route, per model |
| E2 | `TimingProvider`: boundary times, times and slack of literals, region times, refresh; WNS on every delay run; copy lists of shared modules; a delay mode (`nldm`, `gain`, `nldm_drc`) and a wire model; one scenario as a vector of length 1 | Netlist timer (default) | A Bit IR timing view, a placement-aware provider, several scenarios | Netlist-based against Bit IR-based boundary times; each delay mode's rank correlation [@otten98; @kudva02] |
| E3 | `CoverObjective`: `rank` over a candidate view (arrival, required time, slack, area flow or exact area, cut rank, cell, input pin capacitance, level; optional power and wire length) and `accept`; a tie tolerance in femtoseconds; up to K non-dominated covers per node and phase | Area; delay with lexicographic ranking; weighted `area_delay`; weights per slack class; normalised multi-objective ranking [@kudva02]; level and pin-capacitance terms | Area-delay curves per node [@chaudhary95; @kukimoto98]; size choice inside the mapper with (class, size) candidates | Frontier per objective and per K at the named points |
| E4 | Boundary times per cut point | A scalar, worst over tags (default); per tag | Exact multi-clock and exception handling in the mapper | Count and slack of endpoints the collapse makes pessimistic |
| E5 | Cut sources | One structure (default); structural choices | Removal of structural bias | Delay and area with and without choices |
| E6 | `FanoutBuilder` | Effort-based tree (default) [@rezvani03]; critical-sink heuristic [@singh90]; inverter pairs; placement-aware clustering; buffering on Steiner trees | Buffering after placement | Buffers, area and worst slack per builder on the FIFO designs |
| E7 | `Sizer` | Gain-based plus greedy (default) [@fishburn85]; Lagrangian relaxation | Sizing after placement | Worst and total negative slack and area per sizer |
| E8 | `RecipePolicy`: recipe per job | By slack class (default); area; delay; other engines | Other recipes and engines | Slack and area per policy |
| E9 | `LogicMove`: own timing moves producing `ReplaceCone` | Arrival-ordered decomposition and multiplexer trees [@singh88] | Arrival-ordered restructuring | Gain per move kind |
| E10 | Datapath catalogue and `RegionCost` | Prefix generator [@harris03], arrival-ordered compressor trees, final adders; slack-regime cost [@zimmermann09] | More candidate dimensions, timing-driven prefix synthesis | Delay and area per candidate set |
| E11 | `WireModel`, an argument of the provider and of the mapper's load; the net shape carries optional sink positions or a bounding box, `ModuleTimes` optional cut-point positions | `none`; `wlm` (fallback) [@liberty-rm]; `table` from the trial placement [@puri02]; `trial`, coarse placement and Steiner RC [@alpert08]; `route`, the routing estimate with per-layer RC [@rudy07]; Rent's-rule lengths | Estimation before placement in any later form | Rank correlation with OpenROAD placed and routed slack by OpenSTA, per kit [@gopalakrishnan02] |
| E12 | Moves through the timer's what-if, with rollback | `Resize`, `BufferTree`, `ReplaceCone`, `SwapRegion` | One move loop for sizing, buffering, logic and datapath | Cone accuracy of each move kind |
| E13 | Library view: the usable-cell set (threshold-voltage classes, `dont_use`), an input of the pin-delay table and of matching, recorded per run | Every usable cell (default); a restricted threshold-voltage set | Mapping on a subset of flavours, with sizing or threshold-voltage assignment choosing the rest | Delay, area and leakage per view after sizing |
| E14 | Critical-set selector, shared by the mapper's scope and the slack classes of `CoverObjective` | `slack:<fs>` (default); `wns_range:<r>`; `percent_cells:<p>` | Other selections of the critical region | Area at loose constraints and best delay per mode and threshold |
| E15 | Map record: a netlist side table "placed by map as cell X" per instance | Written by the splice (default) | Steps that tell mapped, sized and buffered gates apart; (class, size) candidates | None; a structural record |

The interfaces are acceptance criteria of the work that builds them.

## Revisit when

- An experiment above shows that a non-default implementation wins on every gated design and kit: it becomes the default.
- A published method needs a decision that no interface above covers: a new interface is added before the method.
