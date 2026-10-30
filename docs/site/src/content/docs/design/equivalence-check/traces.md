---
title: Counterexamples, cover traces and the x rate
description: How bounded model checking finds traces, how they are confirmed, and the x rate that feeds the x warning.
---

The search finds traces; the trace check decides. A trace that the search returns counts as a counterexample or a cover only after it is replayed on the AIG with `sc_equiv_aig::eval` and the target holds in its last step.

## Bounded model checking

`bmc(aig, target, max_depth, budget)` unrolls the AIG from the initial state. A target is a bad property of the AIG, by index. Frame `k` is asked one question: can the target hold here? The first frame where the answer is yes gives a `Trace`, so the trace is the shortest one. The result is one of:

| Result | Meaning |
|---|---|
| `Trace` | The target holds in the last step of the trace. Not yet confirmed. |
| `NoneUpTo(n)` | The target holds in none of the frames 0 to `n`. This proves nothing about deeper frames. |
| `Stopped(reason)` | The conflict limit or the time limit was used, or the job was cancelled. |

`covers(cover, max_depth, budget)` does this for every target of a cover AIG. The targets share one unrolling and one solver.

Cost. Each frame adds the clauses of the cones that are not encoded yet: linear in the AIG, three clauses per gate, none for latches. Each frame makes one SAT call under one assumption and the solver keeps what it learned. A run is `O(depth * size)` clauses plus the SAT work. The conflict limit applies to each call and is deterministic; the time limit only decides whether a run is stopped. `budget.rounds` does not apply.

## Trace format

A trace holds the initial value of every free latch and the inputs of each step. It is written in the AIGER witness format by `sc_equiv_aig::write_trace` (the property line names the target as `b<index>`) and read by `read_witness`. Inputs the target does not depend on are 0.

## Confirmation and output

The trace check evaluates the AIG on the trace and requires the target in the last step. A confirmed counterexample is written as a waveform with `write_vcd`. A cover target that BMC does not reach within the bound is reported as `NoneUpTo`; only a proof of unreachability by induction makes the bit vacuous.

## The x rate

`x_rate(cover, rounds, steps, seed)` simulates the cover AIG from the initial state with random inputs, 64 lanes at once. A target is 0 when the gold value is x. Per target the result is the number of sampled steps where the target is 0 and the number of steps sampled. Step 0 is not sampled, so the second number is `rounds * (steps - 1) * 64`. The warning for x in more than the limit of the simulated steps is raised from this rate. It is a hint: random inputs can reach x more or less often than real stimulus. The cost is linear in `rounds * steps * size` and the result depends only on the seed.
