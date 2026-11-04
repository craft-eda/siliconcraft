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

## Register name pairs

`register_pairs` (module `regpair`) pairs a gold register bit with a netlist flop by name. The pair is a candidate lemma, `Equal` or `Inverse`; induction keeps it only if it holds.

Where the netlist name comes from. A library flop is a functional module whose register is the Liberty state variable (`IQ`), which says nothing about the design. When the flop instance has the name that synthesis gives a register bit, `<register>_reg` followed by integer indices only (`rdata_q_reg[0]`, `m_reg[2][7]`), its instance path is the name of the flop bit, not inverted: the instance names the stored value, and the netlist may name the output net after the port it drives (`rd_data_o[0]` for the register `rdata_q`). Otherwise the name is the declared name of the net bit its output drives: the mapper gives the signal of a one-bit output pin the declared name of the net bit it connects (`u0.q[3]`), and the encoding follows the register output through plain copies and inverters (at most three steps) to that signal. The route says whether the flop is read through an inverted output (`Q_N`); the name table marks such a latch and the pair is `Inverse`. A flop that reaches no named net, or two different names, keeps its state variable name and pairs with nothing.

The rule. Both sides drop backslash quotes and split the trailing integer indices off the name; the rest is the stem, with the whole dotted path (instances, generate scopes and struct fields are all dotted pieces). A gold bit and a flop pair when the stem and the index list are equal. A flop name is tried as it stands, then without `_reg`, then, for the clash name `foo__reg` of a register `foo_`, without the `_` too (the convention of `bench sec`, `xtask-stack/src/sec/model.rs`). A scalar has no index, a vector bit one, an unpacked array element two (`rf[5][7]`), so `m[1]` never pairs with `m_reg[0][1]`. One exception: a scalar flop name that matches no gold bit pairs with `name[0]` when that is the only gold bit of `name` (a one-bit register declared as a vector, such as the enum `id_fsm_q` of ibex, which synthesis names `id_fsm_q_reg`); a wider vector never pairs with a scalar. A register of a packed struct type has two names per bit: gold names it by member, with the range of the whole vector on the register piece (`dcsr_q[31:0].cause[6]`), and synthesis names its flops by vector bit (`dcsr_q_reg[6]`). The name table (`NameTable::flat`) also holds the vector bit name of such a gold bit, `dcsr_q[6]`, taken from the range at the position of the bit (`RegName::flat_bit`, only when every member sits under the same register piece and its range covers every bit of the register; a register that holds only some members of a struct variable, because they are written in another block or reset apart, gets no vector bit name), and a gold bit pairs by either name, its member name first. A name that more than one bit holds on either side, or that two flop names reach, gives no pair. A range selector or a missing identifier is unreadable and counted. One hash lookup per entry; no loop over pairs of names.

`RegPairStats` counts `paired`, `unmatched_gold`, `unmatched_impl`, `ambiguous_*` and the unreadable names; the counts add up (`readable gold = paired + ambiguous_gold + unmatched_gold`, likewise for flops).

`seed_candidates` is the set that `induct` starts from: the exact name pairs, then the register pairs, then `gx == 0` for the x latch of each paired gold bit, then the simulation candidates that relate two register bits, then the excused equalities, then the x guards, then the other simulation candidates, without duplicates, in that order. The netlist run passes the set (`seeds`) to `induct_staged`; everything before the other simulation candidates is the paired loop.

The x guards (`x_guards`) are the simulation constants that keep the x latches at 0. Every x rail is structurally 0 when the x rails it reads are, so with every x latch at 0 the next state of an x latch is a function of the x sources alone (an index compared with the size of its array, the select of an x constant, a `unique case` with no matching item) and of the value logic that gates them. In a state that the reset reaches it is 0, but not in every state: `gx == 0` is inductive only together with the invariant that keeps the source off, such as `index < size` for an array of 72 entries read through a 7-bit pointer that wraps at 71. That invariant is a gate of the AIG, and simulation from reset sees it constant. The walk starts at the next state of each x latch, skips what is constant once every x latch is 0, keeps each gate that the simulation holds as a constant and stops at a gate it does not, and below a constant gate follows only the inputs that explain it (one 0 input of an AND at 0, both inputs of an AND at 1), so the value logic that gates a source stays out. Of the walked gates it keeps the sources: a gate whose constant follows from walked gates below it (an AND at 0 with a walked input at 0, an AND at 1 whose inputs are walked at 1 or constant 1) holds whenever they do, so it adds no strength and is dropped. These are the x rails between a source and the x latches, a separate gate for every register bit the x reaches. These are the internal-signal constants of signal correspondence [@vaneijk00; @mishchenko08], restricted to the cones of the x sources so that the paired loop stays small. A guard that is false is dropped like any candidate. One pass over the AIG, one over the cones and one over the walked gates. When the walk gives more guards than there are `gx == 0` candidates it has crossed value cones, and the paired loop goes without the guards.

| Design (engine `both`) | x lemmas | x guards | Paired loop | Proved outputs |
|---|---|---|---|---|
| spi_host.default, without guards | 5,108 | | 168 lemmas, 4,900 pairs dropped | 6 of 52 |
| spi_host.default, with guards | 5,108 | 56 | 10,423 lemmas | 52 of 52, certificate accepted, 131 s, 727 MiB |
| ibex-small, with guards | 2,003 | 86 | 31 lemmas, 2,390 of 6,566 items dropped in round 1 (962 out of conflicts) | 168 of 428, 1,268 s, 536 MiB |

On spi_host the 72-entry TX FIFO is read through a 7-bit pointer; a step from a state with the pointer at 96 reads x, the `gx == 0` lemmas behind it fall, their open x guards stop the merges of the speculative reduction, the pointer pairs run out of conflicts, and the pairs fall with them. The guard `pointer < 72` keeps them. On ibex the x sources are the `unique case` selects of the decoder; the walk reaches 22,425 gates, almost all of them the x rails that carry the x of a select to each bit of the register file, the CSRs and the fetch addresses, and 86 of them are sources. With all walked gates as guards the paired loop stops on its budget after 2 rounds.

### Excused equalities

Decision. The paired loop also gets the candidate kind `EqualWhen(a, b, g)`, the lemma `!g | a == b` (`excused_equalities`): two free-start register bits are equal wherever the register literal `g` is 1. In the induction it is an `Equal` item with `!g` as one more excuse, and the witness gives it the bad `!first & g & a != b` with the x guards of `a`, `b` and `g`, so the certificate checks it like any lemma. Two register bits without a reset that are loaded together under a valid bit, such as the replicated `instr_rdata_id_o` and `instr_rdata_alu_id_o` of ibex with `g = instr_valid_id_q`, start at their own free values (rule "free start" on the semantics page): `a == b` is false before the first load, so no `Equal` candidate says it, while `!g | a == b` is inductive because every load that sets `g` writes both. It is a guarded form of the register correspondence of [@vaneijk00].

Random simulation from reset rarely completes such a load (on ibex-small `instr_valid_id_q` is 1 in 944 of 61,440 sampled lanes), so the two bits disagree in most lanes of every step. The search therefore starts from the guards, and uses the simulation of the other candidates (same rounds, steps and seed) three more times:

1. Roles. A free-start bit is a register value latch of the name table whose value in step 1, after the reset step, is not the same in every lane. A guard is a register value latch that is 0 in every lane of step 1 and 1 in at least 64 sampled lanes. At most `MAX_GUARD_CANDIDATES` (256) guards are taken, most often 1 first, and at most `MAX_FREE_BITS` (8,192) free-start bits.
2. Classes. Each free-start bit gets one signature per guard: a hash of its values in the lanes where the guard is 1, a gold bit masked by its x literal. Bits with equal signatures under a guard form a class, and each member pairs with the class leader (the first in name table order). A class of bits that are 0 wherever the guard is 1 is skipped. So is a pair whose bits have the same signature over all lanes (they never differ, as the twin starts of a paired register): it takes no guard slot. The pair table keeps the first `MAX_CANDIDATES` pairs in name table order, the only ones the output can use. Free-start bits beyond `MAX_FREE_BITS` get no signature; their number is the stat `candidates-excused-bits-cut`.
3. Check. A pair and a guard become a candidate when the two bits are equal in every lane where the guard is 1 and differ in some lane (both x literals 0). A pair that never differs is an `Equal` candidate already. Each pair keeps its first `MAX_GUARDS` (2) guards, and at most `MAX_CANDIDATES` (4,096) candidates are kept, in pair order.

The order of the paired loop is the register classes, then the excused equalities, then the x guards. A wrong guess costs a lemma that the induction drops.

Evidence, engine `both`, the same host back to back (load average 17 to 38):

| ibex-small | excused candidates | paired items | round 1 dropped (counterexamples, out of conflicts) | lemmas | proved outputs | induction | total | peak RSS |
|---|---|---|---|---|---|---|---|---|
| without | 0 | 6,566 | 2,390 (1,421, 962) | 31 | 168 of 428 | 608 s | 1,338 s | 440 MiB |
| with | 576 | 7,142 | 1,533 (415, 960) | 2,067 | 168 of 428 | 363 s | 1,287 s | 359 MiB |

Among its 576 candidates on ibex-small (most of them pairs of fetch address and pc bits) are the 17 bits of `instr_rdata_id_o` and `instr_rdata_alu_id_o` that differ after reset in simulation, each against both copies and both valid bits (gold and impl `instr_valid_id_q`): the same invariant that cleared the counterexamples to induction of the x lemmas when it was added by hand. The proved outputs stay at 168: the register file pairs still run out of conflicts in round 1, because the write data cone differs between gold and the netlist and the paired loop has no internal equalities for it. On spi_host.default the search gives no candidate (it has no copies loaded under a valid bit): 52 of 52 outputs equivalent with the certificate accepted, 10,423 lemmas as before, 322 s with 244 MiB at a load average of 43 (the certificate check took 269 s of it).

What would change it: a design whose copies are loaded under different enables that only together imply the equality (a guard that is a gate, not a register literal), copies that are inverted against each other (the search compares equal values only), or a guard that is not cleared by the reset step or is 1 more rarely than the 256 most frequent guards.

Measurement on the ibex-small netlist (`SC_IBEX_NETLIST`, test `ibex_small_flops_are_named_after_their_nets`): the netlist has 1951 flops (1668 `dfrtp`, 10 `dfstp`, 273 `edfxtp`), all with an anonymous instance name (`_23823_`) and a named Q net. All 1951 Q nets are well formed (1920 indexed bits, 31 scalars) and all are distinct, so none is ambiguous; none ends in `_reg`, so on this netlist the pairs come from the net names (the `_reg` form is kept for netlists whose flops carry the register name). No flop is read through an inverted output (no `Q_N` pin is connected). These counts are read from the netlist text; the encoding of the whole netlist is refused today (`EQV0320`, 119 nodes in a combinational loop), so the model-side naming has not run on it, and the gold register mapping of ibex does not exist yet, so the number of pairs is not measured. The test skips with that message and asserts the counts once the encoding passes.

## Cost

| Step | Time | Memory |
|---|---|---|
| Simulation, one round | `steps * size` word operations | one word per variable |
| Signatures and classes | `rounds * steps * size`, one map lookup per node | one word and one flag per node |
| Masked pass | one extra simulation per x rail, at most 16 rails | two words per leader |
| Tseitin | linear in the cone | one literal per variable and frame |
| Name pairs | linear in the table | one map entry per name |
| Register pairs | linear in the table; the net names of flops: one sort of the named net bits and at most three passes over the nodes | one map entry per name |
| Excused equalities | three more simulations, `MAX_GUARD_CANDIDATES * MAX_FREE_BITS` signature steps and `MAX_CANDIDATES` checks per sampled step, a sort of the free-start bits per guard | one word per register latch, at most `MAX_GUARD_CANDIDATES * MAX_FREE_BITS` signatures (16 MiB) and at most `MAX_CANDIDATES` pairs of `MAX_GUARDS` guards |

## Limits

- Only the first 16 distinct x rails get a masked pass; nodes of other rails propose no lemma.
- A masked candidate is a hash match, so a collision gives a false candidate that SAT refutes.
- A node with x lanes is paired with one leader only (the lowest variable with the same masked values), and never with another node that has x lanes.
- A latch of the name table pairs only by the exact declared bit name.
- An excused equality has a register literal that the reset step clears as its guard, relates two bits that are equal wherever it is 1 with both x literals 0, and compares equal values only.

## Zero latches and the search AIG

The gold side is dual-rail: each register bit has a value latch and an x latch. An unreset register starts free with its x latch at 0, so most x latches are 0 in every reachable state, but the model carries their whole x logic. The search (simulation candidates, induction, bounded search for counterexamples and covers) runs on a smaller copy where those latches are the constant 0. `model.aig` is never changed and stays the model the certificate is checked against.

The rule (`prune::zero_latches`) is a greatest fixed point over the latches that start at 0: assume all of them are 0, evaluate the AIG in three values (0, 1, unknown) with every input and every other latch unknown, drop each latch whose next state is not the constant 0, and repeat until none is dropped. The survivors are 0 in every reachable state: they are 0 at the start, and from any state where they are all 0 each next state is 0 whatever the inputs and the other latches. The evaluation is structural constant propagation, never simulation: sound and incomplete. A latch that starts at 1 (the x latch of a register with an x initial value) is never a candidate.

Why the fixed point on the AIG and not a fan-in rule on the model (no x constant, x index, undriven net or x-init register in the transitive fan-in through registers): every x source the encoder emits is a node that is not the constant 0, so the fixed point needs no list of x sources and cannot miss a new one, and it also keeps the latches whose x source a constant masks. Its soundness rests on the AIG alone.

`prune::Reduced` builds the search AIG: the zero latches replaced by 0, the gates rebuilt with structural hashing and constant folding, and only the sequential cone of the bads, the outputs and `first` kept. Every input is kept in order. It maps results back to the model:

- a lemma goes back in model literals (the first model variable behind each search variable), and the witness guards it with the x rail that guarded it in the search (`Reduced::back_rails`);
- the witness carries one more lemma per zero latch, `latch == 0` (`Reduced::zero_lemmas`), so certifaiger proves the fixed point again; a wrong prune is a rejected witness;
- a trace keeps its input lines; each kept latch starts at its value in the trace, and every other latch at its reset value in the model (1 for a latch that starts at 1, else 0). A zero latch starts at 0 and a latch outside the cone reaches no bad, so the replay on `model.aig` gives the same bads and the trace fits the reset values the trace check requires.

A vacuous cover rests on induction over the search AIG of the cover model, which no certificate checks; the fixed point is part of that claim. The error goes one way only: a wrong fixed point makes the search AIG have fewer behaviours than the model, so it can hide a cover trace and call a reachable target vacuous (conservative: the bit is not proved covered), but it cannot make a proof or a counterexample count, because the certificate and the trace check run on `model.aig`.

Cost: the fixed point evaluates each node once and then changes a node at most once (only from a constant to unknown), over fanout lists, so it is $O(V)$ time and memory; the rebuild is one pass with one hash lookup per gate and the cone one worklist pass. `stats.json` holds `model-ands`, `model-latches`, `x-latches`, `zero-latches`, `zero-x-latches`, `search-ands` and `search-latches`.

Measurement on ibex-small (`ibex_top`, gold RTL against itself as the implementation, one reset step; the netlist miter of this netlist is refused with `EQV0325`, the clock gate instance of the netlist has no gold partner). Induction is the base case and one step round over the name pairs and register pairs, without simulation candidates, one thread.

| | Model | Search AIG |
|---|---|---|
| ANDs | 857,906 | 404,647 |
| Latches | 6,280 | 6,010 |
| Zero latches | | 10 (of 2,093 gold x latches) |
| Fixed point | | 0.16 s |
| Induction, base and one round | 317 s | 243 s |

The search AIG without any zero latch has the same size: on ibex the gain is the hashing, the folding and the cone, not the zero latches. 2,083 of the 2,093 x latches have a next state that is not 0 even when every x latch is assumed 0. Their x comes from `unique case` constructs without `default`, which give x when no item matches (rule on the semantics page): the condition is a function of the values, so constant propagation cannot show that it never holds. The x guards of the paired loop are the simulation constants of those conditions.

## Induction and the witness

`induct` runs a houdini loop [@houdini01] over three kinds of item, all in the guarded form `excuse | relation`: the candidate lemmas (register and internal-signal correspondences found by a fixed point [@vaneijk00]), the bad properties of the AIG as `!bad` (the outputs are not properties), and for each latch with a constant reset value the marker `first -> latch == reset value`, which makes a state with `first` set the reset state. A wrong lemma is dropped, never assumed.

- Base case: every item holds in the reset state. `first` excuses the lemmas there, so a lemma that is false only in the reset step survives.
- Step case: all surviving items hold at frame 0 (free latches); each item must hold at frame 1. One solver call asks for a violation of any surviving item; a model drops every item it violates, so there are at most `n + 1` calls for `n` items. Each round also simulates 64 states around frame 0 of the model (the model's own, the others with random inputs and in half of them a few latches flipped); a state in which every surviving item holds is a counterexample to induction as well, so every item that one of its successors violates is dropped too. The fixed point is the same and the rounds are fewer; `stats.json` counts the drops of the solver models (`drops-sat`) and of the lanes (`drops-lanes`).
- The run uses the step check per item (`StepCheck::Each`), as the signal correspondence of `scorr` [@mishchenko08]: per round one check per surviving item against the items that survive at the start of the round at frame 0, with a conflict limit per call (`STEP_CONFLICTS` = 1000, or the conflicts of the run's budget). A counterexample drops its item and what its lanes refute; the next round no longer assumes them. A call that runs out of conflicts drops its item: dropping only weakens the set, so the result is still inductive, though not always the largest inductive subset. The loop ends with a round that drops nothing, in which every survivor was checked against the final set. Per round `stats.json` records the live items, calls, counterexamples, calls out of conflicts, drops, conflicts, assumption literals, wall time, the items settled without a call, the sweep calls, merges and wall time (`induct-<stage>-<round>-<field>`), also for a round the budget cut short. `StepCheck::Any` keeps the single call per round, where running out stops the search.
- When `first` is a reset marker (a latch that starts at 1 with next state 0, as the miter makes it), each round of `StepCheck::Each` runs on a reduced model of its own (`induct/step.rs`), a structurally hashed AIG of the two frames built only for the cones of the items:
  1. Speculative reduction [@mishchenko08; @vaneijk00]: a surviving item that equates two latches, or a latch and a constant, with no excuse left at frame 0, makes them one frame-0 variable. Frame-0 latches are free, so this is the item's hypothesis itself. `first` is 0 in this model, and an x guard is left when a merged `gx == 0` makes it 0, so a register pair with a zero rail merges too. A surviving item `e | a == b` on latches whose excuse `e` is still open (a register pair with its x rail) becomes structural instead: the frame-0 variable of `b` stands for `e ? b' : a`, with `b'` a free variable of its own. The states this gives are exactly those in which the item holds, so the item is settled at frame 0 and narrows nothing more. A variable is substituted once and never read by another substitution, so the substitutions do not chain; the choice is in item order. The other items stay frame-0 hypotheses, asserted in the calls.
  2. Sweeping, as FRAIG [@mishchenko05] and SAT sweeping [@kuehlmann02], with the engineering of [@mishchenko06c]: 256 random patterns put the nodes in classes; in topological order each node is checked against the first node of its class, with a tenth of the call limit, and merged when equal. Counterexamples are simulated 64 at a time to split the classes. The sweep solver holds only the cones of its calls and is made again after 100 calls once it has 5,000 variables. A merge is an equality of the logic alone.

     The sweep also merges under x rails. A gold value with an x rail is the same as its netlist partner only where the rail is 0, so the plain classes never pair them. The model builds the rail of each gold value of the design before the value; a gold gate without a rail of its own (the carries of a blasted `+`) takes the rail every gate it feeds has, if they all have the same one, which for an adder is the rail of its sum. The x latches are 0 in two of the four words of random patterns. Per rail, in the order of the most gates guarded (at most 256 rails per round, each with at least 32 patterns where it is 0), every guarded gate is looked up among the gates without a rail by its values where the rail is 0; the first match is its partner. In topological order a call under `e == 0` shows `e | k == p` for the later gate `k`, and `k` becomes `e ? k : p`: an equality of the logic alone, so it is used everywhere, and where `e` is 1 nothing changes. A gate under its own rail (a signal of the design) gets the call limit of an item, a gate under a rail taken from its fanout a tenth of it. Each such pair costs $O(C)$ per rail to find.
  3. An item whose violation at frame 1 is the constant 0 after the sweep needs no call (`settled`). Every other one gets a call with its cone and the hypotheses that share a model variable with it, transitively. The calls run in item order on shared solvers: an item whose cone meets the cones already in the solver joins it, so the learned clauses and the encoding of a shared fanin (the bits of one adder or one register) serve each call; any other item starts a new solver, and so does every item once the solver has 200,000 variables. A solver holds at most 200,000 variables plus one cone and its hypotheses; the grouping depends only on the item order and the model, so it is the same in every run. Learned clauses follow from the clauses, so a shared solver gives each call the answer of a solver of its own when neither runs out.

  The step from the reset state does not depend on the round (the frame-0 state is the reset state, every surviving bad holds there by the base case and every lemma is excused by `first`), so the first round checks it once, from the reset values. The fixed point is that of the plain encoding: a call on fewer hypotheses that is unsatisfiable is unsatisfiable on all, and a model of a call extends to all hypotheses, because the others share no variable with it and all hold together one step after reset, where `first` is 0 (the reset check dropped every item that does not hold there). A test compares both encodings on 400 random designs with a fixed seed. A model without latches (a combinational design) has no marker and no state; it takes the reduced model too: an item at frame 1 reads the frame-1 inputs alone and a hypothesis the frame-0 inputs alone, so each call is the query of the base case on a copy of the inputs, after the sweep. There is no reset round, no hypothesis is built, and the plain base case (one unswept query per item, which on a multiplier runs out of its conflicts) is skipped. One round is the fixed point, since no call takes a hypothesis. On cvfpu.fp32_fma (an FP32 multiply-add without registers, a 24 x 24 product; our sky130 netlist of `bench corpus synth`, the default conflicts, `dadda_bk`) the plain base case ran out on the 35 datapath outputs and proved 9 of 44; the swept round proves 44 of 44 (engine `both`: 5,036 sweep calls, 3,750 merges, 2 item calls, 2.7 s; certificate accepted by certifaiger in 141 s, the run 145 s, load average 27). A combinational design where a sweep at the conflicts of a call cannot merge the internal points would change it. Otherwise, without a marker, the round uses the plain encoding: one solver with the hypotheses as clauses.

  ibex-small (`bench synth-area` netlist), engine `both`, `SC_IBEX_SECS=1500`, the step call limit 1,000, certificate by `equiv.checker = own`, one run at a time on a shared host. "Cut" is a measurement only, not in the code: the multiplier result `mac_res` is a shared free input of both models, so the different multiplier trees of gold (the array, `equiv.gold_mul = array`, the default when this was measured) and netlist (Dadda) are out of the check. Before is the reduced model with one solver per call and merges of the logic alone (no structural pairs, no guarded merges).

  | | Before, cut | Now, cut | Before, no cut | Now, no cut |
  |---|---|---|---|---|
  | Load average at start, end | 28, 58 | 5, 4 | 58, 3 | 4, 28 |
  | Proved by the search, of 428 | 332 | 428 | 168 | 168 |
  | Certified | 332 | 428 (equivalent) | 168 | 168 |
  | Round 1: calls, counterexamples, out of conflicts | 1,992, 405, 96 | 93, 81, 0 | 2,822, 415, 960 | 1,014, 80, 922 |
  | Round 1: dropped | 664 | 568 | 1,533 | 1,495 |
  | Rounds | | 3 | | |
  | Lemmas | 4,132 | 4,132 | 2,067 | 2,067 |
  | Induction phase | 206 s | 47 s | 219 s | 274 s |
  | Certificate check | 126 s | 117 s | 0 s | 0 s |
  | Wall, whole run | 1,283 s | 187 s | 1,253 s | 1,271 s |
  | Peak RSS | 434 MiB | 350 MiB | 516 MiB | 420 MiB |

  With the multiplier cut the 96 outputs that ran out of conflicts before (`instr_addr_o`, `data_addr_o`, `data_be_o`, `data_wdata_o`, behind the ALU adder, the branch target adder and the register file read) are proved: the register file pairs are structural at frame 0, the read and the adder are merged under their x rails, and no call runs out. Without the cut the register file write data still holds the two multiplier trees: 922 calls (the `rf_reg_q` and `imd_val_q` pairs) run out of conflicts in round 1 as before, and the proved count stays at 168. A test builds that case small: a 32-entry register file read at two registered addresses (gold by a tree on the lowest address bit first, the netlist on the highest first) into a ripple-carry adder in gold and a Kogge-Stone adder in the netlist; the earlier model runs out of conflicts on 31 of the 32 sum bits at the default limit, the current one proves all 32.

  The constants (`XFREE_WORDS` 2, 256 rails per round, 32 lanes per rail, 200,000 variables per solver) are the first values tried, not tuned. What would change the choices: a design where the guarded pairs cost more than the calls they save (the pairs cost $O(C)$ per rail; limiting the partners to the cone of the rail would bound them by the work), a multiplier proved by datapath points (then the case without the cut is the measure), or a mux tree whose read under its rail runs out of the item limit.
- A bad is proved exactly when its property item survives: it is 0 in the reset state and stays 0 for one step from any state where it and all other survivors hold.
- `induct_staged` runs the paired loop to its fixed point first, then its lemmas with the other simulation candidates. The first fixed point is inductive by itself: when it proves every bad the second loop does not run, when the second loop stops on its budget the lemmas and proofs of the first count, and when both finish the one that proves more counts (the second on a tie).
- A used-up budget (`Conflicts` per call, `Work` for the whole loop, `Rounds`, or the wall-clock hang guard `Time`) returns no lemma and no proof of that loop. A failing reset marker also returns none. `Work` counts kernel work units: the loop's job is charged one unit and the conflicts of each solver call, and the solver stops inside a call when the units are used, so the stop point depends on the input only. `Time` is the hang guard of the whole run, a watchdog that cancels the internal solver job at the deadline; no decision uses it. The second loop of `induct_staged` gets the units the first one left.

`witness` copies the model (inputs and latches in the same order, the same gates; the names are `i<k>` and `l<k>`, because certifaiger reads `=<n>` in a name as a mapping) and adds bad outputs in this order: the model's bads, the negated guarded lemmas, and the negated reset markers. certifaiger [@certifaiger-repo] checks that the model's bads are implied and that the witness's bads hold in the reset state and after one step. It requires every bad of the witness to hold, so `witness` refuses a model with a bad that is not proved; the caller restricts the model to the proved bads first. The fixtures in `tests/fixtures/cert/` are two models with witnesses (`two_counters`, and a dual-rail miter with an x-guarded lemma and names that hold `=`) and the output of the pinned `check` on them; a test compares them with what the code writes, and `cargo xtask equiv witness-fixtures` rewrites them.

| Step | Time | Memory |
|---|---|---|
| Encoding, base and step | linear in the cones of the items, a constant number of clauses per item and guard | one literal per variable and frame |
| Base case | `n` solver calls | |
| Step case | at most `n + 1` rounds; a round is one solver call, $O(n)$ assumptions, $O(V)$ to copy the model out and the scan of the assumptions for the core | one activation literal per item |
| Step case, `StepCheck::Each` with a reset marker | per round: the model linear in the cones of the items, the merges $O(n)$ per guard level, the sweep $O(C)$ per 64 counterexamples and the cones of its calls (solver of at most 5,000 variables plus one cone), the guarded pairs $O(C)$ per rail for at most 256 rails, each item call its cone and hypotheses on a solver of at most 200,000 variables plus one cone | the model with the x rails of its gold values, four words per node |
| Proved bads | $O(n)$ | |
| Witness | linear in the model, a constant number of gates per lemma | the copy |
