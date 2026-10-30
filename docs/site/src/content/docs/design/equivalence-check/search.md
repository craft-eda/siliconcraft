---
title: Equivalence search base
description: The simulation candidates, the Tseitin encoding and the name pairs that the untrusted search of the equivalence check starts from.
---

The search suggests lemmas and engines; the certificate decides. Nothing here is trusted: a wrong candidate costs time and never a verdict, because certifaiger and the LRAT proofs check every answer.

## What is reused and what is owned

| Part | Source |
|---|---|
| SAT solver, budgets, results | `sc_sat` (`SatSolver`, `BatSolver`, `Budget`); the choice of engine is recorded in [SAT solving](/design/platform/sat-solving/) |
| Random words | `sc_check::patterns` (SplitMix64 rows, 64 patterns per word) |
| Seeded streams, jobs | `sc_kernel` (`Rng`, `Job`) |
| Sequential simulation of the miter AIG | `sc-equiv-search` (the simulation of `sc_check` covers one combinational cut) |
| Tseitin encoding of the miter AIG | `sc-equiv-search` (the encoder of `sc_check` takes Bit IR) |
| Name pairs | `sc-equiv-search`, from the `NameTable` of `sc-equiv-aig` |

The two-valued equivalence of `sc_check` is never used: the search only suggests lemmas and never rewrites the model AIG.

## Simulation candidates

The simulation runs `rounds` runs of `steps` steps, 64 lanes per `u64` word. A free latch starts at random values, a latch with a reset value at that value, inputs are random. One step is one pass over the AIG, so a run is linear in `rounds * steps * size`. The seed of each round comes from `sc_kernel::Rng`, so a result depends on the seed only.

- Only steps 1 and later are sampled. Step 0 is the reset step, where `first` excuses every lemma.
- Every latch and AND node gets a 64-bit signature over all samples, normalised for polarity by its first sampled lane. Nodes with the same signature form a class; each member is paired with the class leader (the lowest variable), never with every other member. The constant is a leader: a node equal to it gives `Const`. Pairs are `Equal`, `Inverse` or `Const`.
- A gold value literal that has an x rail in the `RailMap` is compared only in the lanes where its x literal is 0. A node whose x rail was ever 1 cannot be hashed with the others, so its nodes are grouped by x rail, and one more pass per rail hashes every class leader and the constant under that rail's valid lanes, in both polarities. The node is found by hash lookup, wherever its partner sits in variable order. A node needs at least 64 valid lane samples to propose a lemma.
- A candidate with a gold literal is the lemma `first | gx | (g == other)`; with impl literals only it is `first | (a == b)`. `Candidate::lemma` returns these literals as `LemmaLits`.

A hash collision gives a false candidate that SAT refutes. A missed pair is a lost lemma.

## Tseitin encoding

`Cnf` owns its solver (it caches solver literals, which mean nothing in another solver) and encodes the cone of each literal asked for, once per frame: three clauses per AND node, no clauses for latches (the latch of frame `f + 1` is the next-state literal of frame `f`), no recursion. Frame 0 takes the reset values or, for an inductive step, free variables. `Cnf::differ` returns an assumption literal for "the two literals differ". The cost is linear in the encoded cone.

## Name pairs

A gold latch and an impl latch with the same absolute declared bit name are paired, by one hash lookup per table entry. The match is exact: `q[7:0]` and `q[3:0]` never pair, and a name that occurs more than once on a side gives no pair.

## Cost

| Step | Time | Memory |
|---|---|---|
| Simulation, one round | `steps * size` word operations | one word per variable |
| Signatures and classes | `rounds * steps * size`, one map lookup per node | one word and one flag per node |
| Masked pass | one extra simulation per x rail, at most 16 rails | two words per leader |
| Tseitin | linear in the cone | one literal per variable and frame |
| Name pairs | linear in the table | one map entry per name |

## Limits

- Only the first 16 distinct x rails get a masked pass; nodes of other rails propose no lemma.
- A masked candidate is a hash match, so a collision gives a false candidate that SAT refutes.
- A node with x lanes is paired with one leader only (the lowest variable with the same masked values), and never with another node that has x lanes.
- A latch of the name table pairs only by the exact declared bit name.

## Induction and the witness

`induct` runs a houdini loop [@houdini01] over three kinds of item, all in the guarded form `excuse | relation`: the candidate lemmas (register and internal-signal correspondences found by a fixed point [@vaneijk00]), the bad properties of the AIG as `!bad` (the outputs are not properties), and for each latch with a constant reset value the marker `first -> latch == reset value`, which makes a state with `first` set the reset state. A wrong lemma is dropped, never assumed.

- Base case: every item holds in the reset state. `first` excuses the lemmas there, so a lemma that is false only in the reset step survives.
- Step case: all surviving items hold at frame 0 (free latches); each item must hold at frame 1. One solver call asks for a violation of any surviving item; a model drops every item it violates, so there are at most `n + 1` calls for `n` items.
- A bad is proved exactly when its property item survives: it is 0 in the reset state and stays 0 for one step from any state where it and all other survivors hold.
- A used-up budget (`Conflicts` per call, `Time`, `Rounds`) returns no lemma and no proof. A failing reset marker also returns none. `Time` is a watchdog that cancels the internal solver job at the deadline, so it ends the call in progress; wall time can only empty the result.

`witness` copies the model (inputs and latches in the same order, the same gates; the names are `i<k>` and `l<k>`, because certifaiger reads `=<n>` in a name as a mapping) and adds bad outputs in this order: the model's bads, the negated guarded lemmas, and the negated reset markers. certifaiger [@certifaiger-repo] checks that the model's bads are implied and that the witness's bads hold in the reset state and after one step. It requires every bad of the witness to hold, so `witness` refuses a model with a bad that is not proved; the caller restricts the model to the proved bads first. The fixtures in `tests/fixtures/cert/` are two models with witnesses (`two_counters`, and a dual-rail miter with an x-guarded lemma and names that hold `=`) and the output of the pinned `check` on them; a test compares them with what the code writes, and `cargo xtask equiv witness-fixtures` rewrites them.

| Step | Time | Memory |
|---|---|---|
| Encoding, base and step | linear in the cones of the items, a constant number of clauses per item and guard | one literal per variable and frame |
| Base case | `n` solver calls | |
| Step case | at most `n + 1` rounds; a round is one solver call, `O(n)` assumptions, `O(V)` to copy the model out and the scan of the assumptions for the core | one activation literal per item |
| Proved bads | `O(n)` | |
| Witness | linear in the model, a constant number of gates per lemma | the copy |
