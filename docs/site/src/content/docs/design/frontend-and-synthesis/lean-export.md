---
title: Lean export
description: The shallow embedding of the Word IR in Lean 4, its trusted parts, what it refuses and how the semantics is held equal to the reference evaluator.
---

The Lean export turns the frozen Word IR into a Lean 4 file, so that a proof about an RTL design can start from the same circuit that synthesis starts from. `io.write_word` writes the frozen Word IR as `.sw` text, and `io.write_lean` writes the Lean file. The exporter is the crate [sc-word-lean](/crates/sc-word-lean/). The format of the input is on [Word IR text](/formats/word-text/) and its meaning on [Word IR](/design/frontend-and-synthesis/word-ir/).

```mermaid
flowchart TD
  rtl["RTL"] -->|"elaborate"| word["Frozen Word IR"]
  word -->|"io.write_word"| sw[".sw text"]
  word -->|"io.write_lean"| lean["Lean file, one namespace per module"]
  sw -->|"io.write_lean, option word"| lean
  pkg["ScWord package, one definition per op"] --> proof
  lean --> proof["User proof"]
  proof --> kernel["Lean kernel"]
```

## Decision

The export is a shallow embedding: a module is a Lean function, not a syntax tree that a Lean interpreter walks. A proof then rewrites and decides terms of the module directly.

- **One namespace per module.** The namespace `M` holds the structures `Inputs`, `State`, `Free` and `Outputs` and three functions: `outputs i s f`, `next i s f` and `step i s f`, which is the pair of the other two. A field of `Inputs` and `Outputs` is a port. A field of `State` is a `reg`, a `memory` or an instance. The initial state is the argument `s` of the first step.
- **One definition per op.** Each op of the Word IR is one function of the Lake package `ScWord` (`ScWord/Ops.lean`), written in `BitVec` of Lean core, with its width as an explicit first argument. The exported body is a chain of `let`s that calls one such function per op, over the cone of what `outputs` or `next` returns. The meaning of the Word IR is in that file and nowhere else.
- **Free values are fields of `Free`.** Every case that the format leaves free (an `undef`, an index past the end, a `shiftx` bit past the operand, a division or remainder by zero, a `onehot_mux` that is not one-hot, a `tristate` that is off) is a field that the op takes as an argument. A theorem quantifies over `f`, so it holds for every choice. A theorem that must hold only for some choice adds the premise on `f`.
- **Hierarchy is calls.** An instance calls `Callee.outputs` and `Callee.next` with the port values as `Callee.Inputs`. The callee `State` and `Free` are fields of the caller, so one `State` and one `Free` hold the whole design below the top.
- **One step is one clock period.** The clock operands of `reg` and `write_port` are not read: a step is one clock edge of the single clock of the design. An asynchronous reset is sampled once per step, so a reset pulse between two clock edges is not modelled.
- **`outputs` and `next` are `@[irreducible]`.** `rfl`, `decide` and `whnf` at default transparency do not open a module by accident, and a large design stays cheap to elaborate. `simp only [M.outputs, M.next]` unfolds one level through the equation lemmas, and leaves each `Callee.outputs ..` folded, so a lemma about the callee rewrites inside the parent. `step` is not irreducible: for a flat module, `simp only [M.step, M.outputs, M.next]` unfolds everything, and `simp only [sc_ops]` then unfolds each op to its `BitVec` term, which `bv_decide` reads.
- **A loop through an instance is split.** The format allows a loop that passes through an instance when no bit takes part in a cycle: an output of the callee does not read the input that the loop feeds. One call of `Callee.outputs` has no order for it, so the export finds the instances on cycles of the word graph and calls `Callee.outputs` once for each class of outputs that read the same input ports, with a zero for the ports that the class does not read. `Callee.next` is called once, with every operand. A cycle that remains after the split is refused.
- **`export` expects a design that the Word IR verifier accepted.** The exporter does not repeat the checks of the verifier.

### What is refused

Each refusal has its own code in the [Diagnostic codes](/reference/codes/) reference, with the message naming the module and the value.

| Construct | Why |
|---|---|
| `latch` | A latch outside a clock gate needs the real time of the clock edges, and a step of one clock period has none. |
| `clock_gate` | It is a latch and a gate on the clock; the model has no clock value. |
| `inout` port | The model has no wires and no pads. |
| Instance of a library module | The output of such an instance is free in every step, and the export has no field for it. |
| An `undef` with more than one reader | The export has one field of `Free` for each `undef` and step, so every reader would see one value. |
| More than one clock | A step is one clock period of one clock. The clock of every register and write port is followed through `freeze`, `bitcast`, `not` and the ports of instances to an input port of the top. The inverse of a port is the other edge, so it counts as another clock. |
| A clock that is not an input port of the top or its inverse | A constant, a free value, a derived value or a gated value as the clock has no period that a step can stand for. |
| A cycle of the word graph that the split cannot cut | There is no order for a straight-line `step`. |

## Tool choice

The repository rule asks for a maintained tool before a new concept. The concept is a proof assistant with a bit-vector decision procedure, where the proof term is checked by a small kernel.

- **Lean 4.** The system is described by de Moura and Ullrich [@lean4-cade21]. Its licence is Apache-2.0, which passes the policy of the repository. It comes from nixpkgs in the dev shell (`lean4`, with Lake), and the file `lean-toolchain` of the package `ScWord` names the release that the dev shell provides. Nothing is downloaded at build or proof time.
- **Fit.** The core library has `BitVec` with the arithmetic, shift, extension and comparison functions of the Word IR, and the tactic `bv_decide`, which closes a goal on fixed-width `BitVec` and `Bool` values with a proof from an external SAT solver that Lean verifies [@lean4-tactics]. A property of a data path of a real design is a goal of that form once the ops are unfolded.
- **Package.** `ScWord` depends on Lean core only. A downstream proof depends on it by a Lake path dependency.

## Trust

A proof over the export rests on:

1. **The frontend and the passes of `elaborate`**, which make the frozen Word IR from the RTL. The export states the meaning of the frozen Word IR, not of the RTL text: the lowering of the frontend and each pass that runs before the freeze are part of what a proof about the RTL rests on. The checks of these passes run with `run.self_check` only. With `word`, `io.write_lean` exports a Word IR text file instead, and the trust then starts at that file.
2. **The emitter**, which turns each module into the let chain. It is checked by the differential test below and by the shape tests, not proved.
3. **`ScWord/Ops.lean`**, which is the meaning of every op. It is small, one definition per op, and each reads as the value column of the format page. The simp set `sc_ops` holds every definition of the file.
4. **The Lean kernel**, which checks every proof term.
5. **For a proof that uses `bv_decide`, the axioms that tactic adds.** It trusts the code generator and adds axioms that assert the result [@lean4-tactics]. Such a proof is weaker than one by `simp`, `omega` or `decide` alone, and a user who needs the weaker base can avoid the tactic.

The non-test code of the exporter does not use the evaluators of `sc-word`. It reads the format page independently, so an error in the evaluator and an error in the exporter are not the same error.

## Evidence

The Lean semantics is held equal to the reference evaluator of the Word IR by a differential test of the crate.

- **Cases.** One generated module per op, at the widths 1, 63, 64 and 65 (the limits of the 64-bit and the big-integer paths of the evaluator), with the register kinds (enable, synchronous and asynchronous reset), a memory with two write ports of different priority, and the ops with free values. One module is the ALU of Ibex, as the frontend lowers it. Further cases have one and two levels of hierarchy and a loop through an instance.
- **Method.** Each case is exported, and `lean` runs the generated `step` once for all cases on random vectors of inputs, state and free values, from one fixed seed. Corner values (zero, all ones, one, the sign bit, the constants of the module) are frequent. The same vectors go to the reference evaluator, which gives each value with a care mask. The outputs and the next state must agree on every bit that the evaluator cares about. Each vector runs with two draws of the free values: a bit that the evaluator leaves free must follow the draw, so a free value that the export fixes to a constant fails the test. The reference evaluator does not cross instances, so the test evaluates each instance alone and iterates until the results settle.
- **Mutations.** Broken copies of `Ops.lean` (for example a swapped `sub`, a logical `shrs`, an unsigned `slt`, an unsigned `divs`, a `shiftx` that takes one bit too many, a write port that ignores its enable, an enable that beats a synchronous reset, an `xor` that is an `or` between two levels of hierarchy) each make the cases of their op differ, so the test can fail. There is one for each source of a free value (an index past the end, a division or remainder by zero, a `shiftx` bit past the operand, a `tristate` that is off, a read port past the end, and in the exported text a `onehot_mux` that is not one-hot and an `undef`), for the signed division of the least value by minus one, for the priority of two write ports and for an asynchronous reset inside a callee.
- **Proofs.** A test elaborates the export of the Ibex ALU and closes a goal on one output with `simp only [ibex_alu.step, ibex_alu.outputs]` and `bv_decide`. A test on a two-level hierarchy proves a lemma about a callee and uses it to rewrite inside the caller without unfolding the callee.

- **Cost in Lean.** Lean 4.35 elaborates that file (9,659 `let`s, the largest def 2,730) in 9 to 24 s, and the file of `ibex_core` with the fast multiplier, the bit manipulation set, 16 PMP regions and the writeback stage (1.38 MB, 18,329 `let`s, the largest def 4,521) in 28 to 59 s, with a peak memory of 1.6 to 2.0 GB, on the same laptop with a load average between 5 and 98. The time follows the largest def and grows faster than its size: a `next` of 2,730 `let`s takes 5.4 s and one of 5,480 `let`s 23.5 s. A def of about 5,000 `let`s passes the default limit of 200,000 heartbeats, so each def is written with `maxHeartbeats 0`. Without the passes `gvn` and `canonicalize` of `elaborate` the two files have 16,051 and 33,760 `let`s.
- **Cost.** The export of the Word IR of `ibex_core` (330 KB of text) gives 789 KB of Lean in 11 ms on one thread and 6.4 ms on 15 threads, on an Apple silicon laptop with a load average between 6 and 16. The peak memory of the process is 14.5 MB on one thread and at most 17 MB on 15 threads, of which reading the text takes 11.9 MB. The modules are written in parallel and the text is the same at any thread count.

## What would change the decision

- A semantics that Lean core cannot express with `BitVec` at an acceptable cost for a width or an op would move that op to a different encoding, with the differential test unchanged.
- A proof of a real design that the let chain makes too slow to elaborate, which only a different structure of the functions (for example a record of wires) would fix.
- A need for latches or several clocks, which needs a model of time between the clock edges. The export would then carry the real times of the edges, and a step would no longer be one period.
- A removal of `bv_decide` from Lean core, or a change of its trust base, changes the fifth item of the trust list.
