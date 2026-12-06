---
title: Timing-driven synthesis verification
description: The external verdicts, the technologies, the benchmarks, the QoR protocol and the gate of each stage.
---

Not built yet. This page states the design the code follows.

## Decision

Our own timing numbers are self-checks. The verdict comes from external tools, as for equivalence, placement and routing.

### External tools

| Check | Tool | Why |
|---|---|---|
| Slack before placement, worst and total negative slack, violators | OpenSTA on our Verilog with the same Liberty and SDC, no wires | The harness of [Timing correlation](/design/timing/timing-correlation/) |
| Placed and routed timing, the verdict of every gate from S1 | OpenROAD placement, global and detailed routing and extraction on our netlist, ideal clocks; OpenSTA with the extracted parasitics | Wire-dominated nodes; the correlation gate of the wire model |
| Design-rule violations | OpenSTA's slew, capacitance and fanout checks | Checks `timing.drc` and the buffering gate |
| Reference row R1 | Yosys plus ABC with the delay target and its buffering and resizing script (see [Reference synthesis](/design/frontend-and-synthesis/reference-synthesis/)) | The synthesis reference |
| Reference row R2 | R1's netlist and ours, each followed by OpenROAD design repair and timing repair | What an open optimiser still finds on each netlist |
| Function | The equivalence gate on every netlist a gate reads | A netlist that is not proved fails |

OpenROAD [@ajayi19] and OpenSTA are pinned in the `ref` shell. Command names and options of every external tool are checked at the pinned version and recorded here when the harness is built.

### Technologies

| Kit | Why |
|---|---|
| sky130 hd | The mature open kit of the existing benchmarks |
| ASAP7 [@asap7-16] | An open predictive FinFET kit, wire-dominated |
| GT2N [@gt2n] | An open predictive 2 nm nanosheet kit with backside power delivery, wire-dominated |

Every open kit is required before the first release candidate. A commercial-grade kit comes later; the wire models and the delay modes are compared again on it.

### Benchmarks

| Set | Use |
|---|---|
| EPFL arithmetic and random-control | Mapping and logic optimisation |
| ibex-small, cdc-fifo-gray | Full flow, smoke |
| The [benchmark corpus](/benchmarks/corpus-method/), up to 5 million cells | Scale; fanout-dominated designs (FIFOs); datapath-heavy designs |
| Synthetic scale netlists | Run time and memory targets only |

### QoR protocol

- Sweep of delay targets to convergence for both flows; area-delay frontiers per design; named points at the reference's best delay `D_ref` and at 1.2 and 1.5 times it; ratios against the reference.
- Timed by our timer and by OpenSTA after OpenROAD place and route; a gate passes only when both agree on the winner at every named point.
- The area-only rows stay in every report.
- Run time and peak memory per step in a separate file outside the hashed results.

### Gates

Thresholds marked `proposed` are set at each gate review.

| Stage | Gate |
|---|---|
| B | The area-only flow finishes every corpus variant within the corpus limits, or the variant is excused at review; every finished netlist proved; worst and total negative slack, violators, maximum fanout, maximum slew and `TIM0303` counts recorded in both delay modes and by OpenSTA |
| S0 | Boundary times equal the netlist timer's values at the same pins, bit for bit, in each delay mode; `timing.drc` counts equal OpenSTA's on ibex-small and two corpus designs; the same result at 1, 8 and 16 threads |
| W | Rank correlation of endpoint slack against OpenROAD placed and routed slack by OpenSTA recorded per wire model, delay mode and kit; a default per kit set from it; the trial placement within 20 % of the `map` stage time (`proposed`); nothing committed |
| S1 | At a period of 10 times `D_ref`, area within +1 % of the area-only cover on each design (`proposed`); after sizing, our best delay at most `D_ref` on every EPFL and pinned design (`proposed`); rank correlation of endpoint slack per delay mode of the timer and of pass-D arrival per `MatchDelay` model recorded against slack after sizing and after place and route; frontier per objective and per K at the named points, our timer and OpenSTA agreeing on the winner; scope `critical` with nothing selected leaves the netlist unchanged (same database epoch, a note); equivalence proved; the same result at 1, 8 and 16 threads. Without S2, "after sizing" is OpenROAD design repair and timing repair after placement, on our netlist and on the reference's (row R2). `objective = delay` at most 2 times `objective = area` on the same module, read-back excluded, is a target |
| S2 | On the area-only netlists: no design-rule violations by OpenSTA except reported drivers; `TIM0303` count down by at least 90 % (`proposed`); ibex-small worst slack at 17.5 ns no worse than the reference's minus 5 % of the period (`proposed`); equivalence proved |
| S3 | At equal area (±1 %, `proposed`), worst or total negative slack better than S1 alone on designs with critical jobs; logic optimisation CPU time at most 1.5 times recipe A alone (`proposed`) |
| S4 | On arithmetic designs, best delay better than the default candidates; area at 1.5 `D_ref` no worse than +2 %; boundary area loss recorded |

Timing in S1 to S4 is placed and routed timing, on sky130, GT2N and ASAP7.

### Determinism and tests

- Arrivals and required times in the mapper are integer femtoseconds summed in a fixed order; ties break by area flow, cut rank, cell ID and candidate order.
- Buffer trees are built per net in parallel and committed in net-ID order; sizing rounds evaluate against the timer state at the start of the round and commit in instance-ID order; new instances and nets are named in commit order.
- The trial placement is deterministic at any thread count, as global placement is.
- Every step gives the same result at 1, 8 and 16 threads, run to run and on resume.

### Budgets

Targets, not gates, until a budget gate measures them. Reference sizes: 5 million instances and 10 million nets, about 3 Bit IR nodes per instance.

| Data | Bound |
|---|---|
| Mapper state per node, with arrival and required time per phase and the best-delay candidate | at most 540 bytes per node, held for the module being mapped |
| Extra covers (K above 1) | about 64 bytes per extra cover per node and phase |
| Table from literal to pin | 8 bytes per gate |
| Trial placement overlay | 8 bytes per instance plus the timer's wire data |
| Timer view `Timing` | the timer's own per-pin budget |

a scoped `map` stage (`map.scope = critical`) at most 2 times `map` stage with `map.scope = all` on the same module; the timer view one full timer update; the stage `buffer` linear in sinks; `opt.size` under 50 rounds on the pinned designs.

## Evidence

- Our timer agrees with OpenSTA before placement and on our parasitics, and with OpenROAD's own extraction after placement (see [Timing correlation](/design/timing/timing-correlation/)); the same harness extends to routed designs.
- Gates judged without wires would reward deep, wide logic that placement then penalises [@alpert07].

## Revisit when

- A packaging problem blocks an external tool.
- A commercial-grade kit arrives: it joins the technologies.
- A budget gate measures time and memory: the targets become limits.
