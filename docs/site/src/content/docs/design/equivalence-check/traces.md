---
title: Counterexamples, cover traces and the x rate
description: Where the traces of the equivalence check come from, how bounded model checking works, how a trace is confirmed, and the x rate that feeds the x warning.
---

The searches find traces; the trace check decides. A trace counts as a counterexample or a cover only after it is replayed on the AIG and the target holds in its last step.

| Trace | Found by | Replayed on |
|---|---|---|
| a run that defines output bits (cover) | random runs from reset, then bounded model checking for the bits that are left ([Bits that gold defines](/design/equivalence-check/cones/#bits-that-gold-defines)) | `cover/cover.aig` |
| a difference | the [search for a difference](/design/equivalence-check/cones/#the-search-for-a-difference) | `cert/model.aig`, the miter with the x rail in the registers of gold |

## Bounded model checking

`bmc(aig, target, max_depth, budget)` unrolls the AIG from the initial state. A target is a bad property of the AIG, by index. The result is one of:

| Result | Meaning |
|---|---|
| `Trace` | The target holds in the last step of the trace. Unconfirmed. |
| `NoneUpTo(n)` | The target holds in none of the frames 0 to `n`. This proves nothing about deeper frames. |
| `Stopped(reason)` | The conflict limit, the work limit or the wall-clock hang guard was used, or the job was cancelled. |

`covers(cover, max_depth, budget)` does this for every target of a cover AIG. It goes frame by frame over all targets that are still open. In frame `k` it asks, under a fresh activation literal, for any open target at once. A model gives one trace, and every open target that holds in that model is closed with it. The activation literal is then disabled and the question is asked again until it is unsatisfiable; then the search moves to frame `k + 1`. The trace of a target is the shortest one. `bmc_with_job` and `covers_with_job` also take the caller's job.

### Cost

For `T` targets, depth `D` and an AIG of `V` variables:

| Part | Cost |
|---|---|
| Questions | Each asks for the OR of the open targets in the frame: a clause of `\|open\|` literals and $O(\lvert \mathrm{open} \rvert)$ work besides the SAT call; the open targets are kept in a vector pruned in place. $O((D + 1 + T) \cdot T)$ in the worst case. |
| SAT calls | At most `(D + 1) + T`: one per frame without a hit, one per group of hits. Not `T * (D + 1)`. |
| Clauses | Each frame adds the cones of the targets and inputs that are not encoded yet: three clauses per gate, none for latches. $O(D \cdot V)$ in all. |
| Model copy | Every SAT answer copies the model, $O(\mathrm{variables})$. The traces read only the inputs. |
| Memory | A dense table of `V + 1` solver literals (8 bytes each) per frame: `8 * V * D` bytes, plus the clauses. |

### What bounds a run

- The conflict limit bounds each SAT call and is deterministic. A call that uses it gives `Stopped(Conflicts)`.
- The work limit (`SearchBudget::work`, kernel work units: one per solver call plus its conflicts) bounds the whole run; the solver stops inside a call when it is used, and the result is `Stopped(Work)` for every target still open. The wall-clock hang guard is checked before every question, and a watcher thread cancels the solver at the deadline, so a call in progress stops too. Its result is `Stopped(Time)` for every target still open.
- Cancelling the caller's job gives `Stopped(Cancelled)` in the same way. Only cancellation is honoured: the work is not charged to the job. If the watcher thread cannot be started, no run starts and every target is `Stopped(Cancelled)`.

The traces and the stop point of the work limit do not depend on the host; only the hang guard does.

## Trace format

A trace holds the value of every latch before step 0 and the inputs of each step. With several clocks the clock edges of a step are inputs too, and the levels of the ports with both edges are latches. `equiv/cex/b<i>.clocks` lists the edges of each step in words. A latch with a reset value carries that value; a free latch carries its value from the model. The trace is written in the AIGER witness format by `craft_model_aig::write_trace` (the property line names the target as `b<index>`) and read by `read_witness`.

## Confirmation and output

The trace check evaluates the AIG on the trace and requires the target in the last step ([Trace check](/design/equivalence-check/certificates/#trace-check)). For a difference the bounded search then answers one more question: with the start of the netlist and the inputs of the trace fixed, is there a start of gold that keeps the bit equal (rule "paired start" of [Semantics](/design/equivalence-check/semantics/#state))? A difference that is confirmed is written as a waveform with `write_vcd`. With several clocks it has a signal `clock.<edge>_<port>` for each edge, 1 in the steps that have it, and the level of each port with both edges.

A cover target that no run reaches within the bound (`NoneUpTo`) is open, unless a proof says that gold never defines the bit. The bit is then `undecided`.

## The x rate

The random runs of the cover model give the x rate too (`cones/cover.rs`). They start from the initial state, 64 in a word, and `equiv.sim_rounds` is the number of words. A target is 0 when the gold value is x. For each target the result is the number of steps after the reset phase in which the target is 0 (`x_steps`) and the number of steps sampled (`sim_steps`). A share above `equiv.x_rate_warn` raises the warning `EQV0011`. It is a hint: random inputs can reach x more or less often than real stimulus. The cost is linear in rounds, steps and the size of the model, and the result depends only on the seed.
