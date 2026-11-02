---
title: Timer requirements
description: What the timer must do before clock trees can be built, refined and checked.
---

## Decision

Every CTS gate is a timing number in propagated mode, so the timer meets the requirements below before CTS is built. None of them is met yet. Today the [timing engine](/design/timing/timing-engine/) times ideal clocks only: a register clock pin has the arrival edge time plus source latency plus network latency, clock slew 0, and the cells between the clock source and the register carry no delay. `set_clock_latency` and `set_clock_uncertainty` are supported; generated clocks and clock groups are resolved; the clock network is traced through buffers, inverters and integrated clock gates; the enable of an integrated clock gate is a checked endpoint. There is one scenario and no derates.

The requirements are useful without CTS: they time a design whose clock tree another tool built.

```mermaid
flowchart TD
  t1["T1 Propagated arrival"] --> t2["T2 Clock slew"]
  t1 --> t3["T3 Latency rules"]
  t4["T4 Latency annotation table"] --> t1
  t5["T5 Wires from the stored topology"] --> t1
  t1 --> t9["T9 Gate enable timing"]
  t1 --> t10["T10 Latency and skew queries"]
  t6["T6 Clock design-rule checks"]
  t7["T7 Incremental clock edits"] --> t1
  t1 --> t11["T11 CPPR"]
  t12["T12 Several scenarios"] --> t11
```

## Requirements

| ID | The timer must | Current state |
|---|---|---|
| T1 | Time the clock network as ordinary arcs from each clock source: delay through clock buffers, inverters, gates and clock wires, per clock pin, per edge, early and late. Each clock is `ideal` or `propagated`; `set_propagated_clock` on clocks and pins is supported; the knob `timing.clocks` (`sdc`, `propagated` or `ideal`; default `sdc`) forces the mode | Ideal clocks only; `set_propagated_clock` is skipped with a warning |
| T2 | Propagate slew to clock pins and use it in clock-to-output arcs and in setup and hold tables; support `set_clock_transition` for ideal clocks | Clock slew 0 everywhere; `set_clock_transition` is skipped with a warning |
| T3 | Replace the network latency of a propagated clock by the propagated delay and keep its source latency [@bc09]; include in a generated clock's source latency the propagated delay of its master to the generated clock's source pin | Latency from constraints only |
| T4 | Keep a latency annotation table: per clock pin, clock, edge and early or late, a latency that a command sets without rewriting the constraints (from `cts.estimate`, `cts.schedule` or macro clock pins). Precedence: propagated, then annotation, then SDC pin latency, then SDC clock latency. It is a checkpointed extension, so a resumed run times the same, and a change is a local update | Only SDC `set_clock_latency` on pins |
| T5 | Take the RC tree of a net listed in `ctree` from the stored embedding, not from a fresh Steiner tree; the same path as the wire model from a stored global route | `timing.wire = steiner` builds its own tree per net |
| T6 | Report design-rule checks (transition, capacitance, fan-out) over all nets or clock nets only, with the clock-path limits of SDC `set_max_transition -clock_path`; `set_max_transition` and `set_max_capacitance` are supported | Limits are in the compiled library; no check is reported; the SDC commands are ignored with a note |
| T7 | Patch the clock network on a topology edit inside it (a buffer added or removed on a clock net) and update arrivals forward from the edit; resize and move of a clock buffer are local updates; a rebuild stays the fallback with its counter | Any change of the clock network rebuilds the timer; nets of the ideal clock network are skipped by the local update |
| T8 | Gating checks on plain AND and OR gates in the clock network are not required: integrated clock gates are required, and `set_clock_gating_check` stays an error | `set_clock_gating_check` is an error; a clock through a plain gate input starts as data |
| T9 | Check the enable of a gate against the propagated arrival at the gate's clock pin | Uses the ideal arrival; follows from T1 |
| T10 | Answer `timing.clock_latency` and `timing.clock_skew`: per sink latency (early, late, rise, fall), global skew per clock or group (largest minus smallest latency), local skew over launch and capture pairs that share a timed path, and per tree level | None |
| T11 | Remove common path pessimism on shared clock paths by the lowest common ancestor on the clock tree [@uitimer14; @tau15] | None; with one scenario and no derates the credit is zero except where slews merge, so it follows derates |
| T12 | Time several scenarios, so CTS can build in one and refine on the worst over all | One scenario |
| T13 | Evaluate the slack change at the endpoints of a sink for a latency change at its clock pin without committing; a latency move kind for the cone evaluator | Cone evaluation exists for cell moves only |
| T14 | Give switched capacitance per clock net (pin plus wire); internal power of clock cells needs library power models | No power models |

T1 to T7, T9 and T10 come first. T8 is settled by the requirement above. T11 follows derates, T12 follows multi-scenario timing, T13 comes with useful skew and T14 with power models.

Determinism: the clock network becomes part of the levelised graph, so propagated arrivals use the same per-level parallel passes as data arrivals and are the same at any thread count.

**Decision: clock nets are timed on the planned topology.** Evidence: a fresh Steiner tree on a clock net disagrees with the embedding by construction, so the skew in our timer and in the routed result would differ. Revisit when: clock routing does not follow the planned topology.

**Decision: integrated clock gates are required.** Evidence: synthesis maps behavioural gates to library gates, which carry their own setup and hold checks. Revisit when: a pinned design needs gating checks on plain gates.

**Risk.** Without derates and CPPR, propagated timing has no on-chip variation, so long latencies look free. Reports show latency next to skew, and the build gate limits latency against the baseline.
