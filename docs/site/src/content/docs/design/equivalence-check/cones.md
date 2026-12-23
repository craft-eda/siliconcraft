---
title: One check for each cone
description: "The engine `cones`: a fixed register map, one claim of one step for each cone and a check of the reset phase, why that proves the netlist, what is trusted, and the measured cost."
---

The engine `cones` (`equiv.engine = cones`) proves a netlist against the RTL without a joint induction. It fixes what stands for each register of the RTL in a state of the netlist, asks one claim about one clock step for each cone, and checks that the correspondence holds after the reset. No claim needs the proof of another one, so all of them go to the proof engine `sc-prove` in one run and an open claim takes nothing else down but what reads it.

It makes no certificate. A proved result says so (`EQV0032`, `"certificate": "none"` in `verdict.json`) and rests on our proof engine and its solver. The engine is off by default for that reason: the default engine has an independent check of every proof.

## The claims

Let $n$ be a state of the netlist and $i$ the inputs. The map $M$ gives each gold register bit that a cone reads a flop of the netlist, the complement of one, a constant, or nothing. Several gold bits may name one flop, so a register that synthesis merged or found constant is an entry and needs no lemma.

Gold is encoded with registers that hold a 0 or a 1 (`sc_equiv_model::step`). A bit is a value $v$ and a literal $u$, "undefined", which is 1 only for an x that starts inside its own cone. With $s = M(n)$ the claims, for every $n$ and $i$, are:

| Point | Claim |
|---|---|
| gold register bit $r$ that a cone reads | $u_r(s,i) \lor v_r(s,i) = M_r(\mathrm{next}(n,i))$ |
| output bit $o$ | $u_o(s,i) \lor v_o(s,i) = o(n,i)$ |
| enable and value of a three-state output bit | the same for the drive, and for the value where gold drives |
| input bit of a library cell that is not modelled | as an output bit; both sides read the same free cell outputs |

A gold bit without an entry is a free variable: a claim that holds, holds for each of its values. Such bits are counted and named (`EQV0035`).

The set of points is bookkeeping that no solver sees. A second walk over the finished list (`cones/complete.rs`) requires a point with the right literals for every compared bit, for every register bit that is read, and an entry in the list of free bits for the others, and compares the counts with those of the models. A gap is an internal error (`EQV0034`).

## The base

The points say that a step keeps the map. The base says that the map holds after the `equiv.reset_steps` steps with the resets active, from every start of the netlist. A gold bit without an initial value whose entry is a flop that can start at any value starts at the start of that flop (the rule "paired start" of [Semantics](/design/equivalence-check/semantics/#state)); every other bit has its initial value or any value.

The phase is taken step by step. $H$ is the set of register bits for which the map holds.

1. A register bit or a cell input whose point is proved and reads bits of $H$ only holds after the step. Nothing is asked.
2. For every other one the claim is asked on logic unrolled from the starts.
3. A register bit that is not proved leaves $H$ and carries its own logic on, with the value of the netlist where it is undefined.

After the phase every register bit that a cone reads must be in $H$. It is not enough to check the entries that no start satisfies: a register can read a wrong start in the first reset step and keep the result. The inputs of cells that are not modelled are compared in every step of the phase, because their later outputs depend on what they were fed.

## Why the claims prove the netlist

Values are ordered by $a \sqsubseteq b$: each bit of $a$ is x or equals that bit of $b$.

- **Operators are monotone.** For each operator of the model but `TwoState`, $a \sqsubseteq b$ gives $\mathrm{op}(a) \sqsubseteq \mathrm{op}(b)$. A defined result of a bitwise operator, a reduction, a logical operator or a comparison is fixed by bits that are defined; arithmetic and shifts by an x amount give x; an x condition merges its arms, and a more defined condition only removes arms; more defined enables only remove drivers.
- **Registers are monotone.** The next value and the visible output are chains of the same merges in the data, the enable, the resets and the clock gates.
- **One step.** Take a state of gold with the x rail in its registers, in which every bit is x or what $M$ says, and assume that the points hold. By the two lemmas, what is defined from that state is defined from $s = M(n)$ with the same value, and the point says that it equals the netlist. So no output and no cell input differs where gold is defined, and the next state has the same property.

**Theorem.** If all points and the base hold, no run from reset reaches a difference of the miter, which keeps the x rail in the registers. In the reset phase the induction goes over the steps with the set $H$, and after it every step repeats the last lemma.

Seen from the side of gold: gold has a run with equal outputs when it may choose the value of an undefined bit at each point, which needs no monotone operators.

| Assumption | Where it is ensured |
|---|---|
| Every register bit that a cone reads has its point | `points.rs`, and the second walk in `complete.rs` |
| The points use the encoder of the miter | `step::one_step` and `miter::build` share `miter::sides` |
| Free values of the netlist stand for each value | the two-valued encoding makes them inputs |
| Cells that are not modelled pair one to one, with the same clock edges | `pair_cells`, `EQV0344`, `EQV0348` |
| The resets are active in the phase, and nothing else is held | the base puts their level in at the input itself, not by its name: a free value can have the name of a port |

Exceptions, each handled before a claim is made:

- `TwoState` reads an x as 0, so it is not monotone. The RTL mapping makes it only for `?:` over unpacked aggregates, where an x matches an x. For this engine the mapping uses the plain merge (`Rules::with_plain_aggregates`), which is defined with the same value wherever the rule of the aggregates is. Any other `TwoState` in gold is refused (`EQV0320`).
- `Free` in gold and side conditions are refused (`EQV0320`).

The converse is false: the claims are stricter than the miter. A stored x that two registers copied is one value here, and the netlist may read it as two. A netlist that has a copy of a flop is not proved, because the map goes from gold to the netlist and cannot say that two flops are equal. A state that no run reaches can fail a claim. In all these cases the bit is undecided.

## Verdict

A bit is proved when its point holds and nothing that it rests on is open: one walk takes out the points that read a register bit whose point is open, theirs in turn, and those that read the outputs of a cell with an open input. The status is `equivalent` only when every compared bit is proved.

A claim that fails shows a state that may be out of reach. So a difference is never reported from a claim: when one fails, the bounded search of the other engines looks for a trace from reset on the miter with the x rail in the registers and the rule of the aggregates, the trace is replayed, and the check of the gold start follows ([The run in frontend mode](/design/equivalence-check/#the-run-in-frontend-mode)). Without a trace the bit stays undecided, and `EQV0033` names first the open claims that read no other register bit whose claim is open. `equiv/points.tsv` has every claim with its entry, its status and, for the first failures, the variables at 1.

An output that gold defines in no state of the map is `vacuous`. Its own cone does not show an x that a register stored, so the bits that store an x in every step are encoded as x and the question is asked again, once for each step before the first compared one (`cones/vacuous.rs`). Only the entries of the map with a proved claim count for it. A state of the map may be out of reach, so an output counts as compared only when a sample from reset defines it too; else it stays undecided ("cover open"). The samples run on two-valued registers, which has two effects: an output that is undefined only through a stored x in every reachable state can count as compared, and the x rate of the verdict leaves stored x out. The other engines find a cover trace on the miter and have neither limit.

The run reads its inputs again for the search and for the report. Files with other content then are refused (`EQV0037`).

## The register map

1. **Names.** The register pairing by name of the [search](/design/equivalence-check/search/#register-name-pairs).
2. **Record.** The constants and merges of the [equivalence record](/formats/equiv-record/), when the run has one. A merge spreads the entry of one bit to the other.
3. **Simulation** (`cones/guess.rs`), for the bits that a cone reads and that have no entry. The method is the correspondence by partition refinement of [@vaneijk00]. The flops of the netlist and the open bits start in classes of equal values in the samples from reset, with one class for the bits that never changed and the constant. A round takes random states in which the whole partition holds, does one step and splits the classes. A longer run from reset cannot replace this: two registers that no short run moves look like two constants. The failures of the points of the open bits refine the classes further.

Every entry is a guess and its point decides. A guess that fails is taken back and what reads it is asked again.

## The value of an undefined bit

A value under an x has no meaning, so gold may take any function there. Synthesis takes one too, and the two sides share more logic when it is the same. The blaster makes a free input for each bit that a source of x makes undefined and keeps its place: the index and the rows of an array read, a slice outside its value, or the other arms (`blast/fill.rs`). By the lemmas above no defined bit depends on such an input; a slice gates it by "outside the value". That gate is trusted, so a simulation gives every undefined bit random values and stops the run when a defined bit changes (`EQV0036`). `cones/fill.rs` tries 0, 1, a tree of the rows, the row at the low index bits, and the first and last row for each place, and takes the one for which the most signals of gold above the place have the values of some signal of the netlist.

## Evidence

Our measurement: `equiv.netlist` in the corpus flow (`cargo xtask bench corpus synth --kit sky130 --equiv --equiv-engine cones --threads 16`), netlists of our own synthesis, with its record. The host has 16 cores and no other job ran. Efficiency is CPU over wall time times threads.

| Design | Claims | Open | Outputs proved | Wall | CPU | Peak memory | Efficiency |
|---|---|---|---|---|---|---|---|
| `ibex.minimal` | 2,401 | 0 | 394 of 394 | 2.8 s | 8 s | 504 MiB | 0.18 |
| `cv32e40p.default` | 2,644 | 0 | 232 of 232 | 3.4 s | 11 s | 554 MiB | 0.21 |
| `cva6.default` | 39,470 | 0 | 10,499 of 10,499 | 59 s | 332 s | 3,344 MiB | 0.35 |
| `cvfpu.full` | 6,994 | 163 | 4 of 73 | 78 s | 572 s | 3,006 MiB | 0.46 |

The default engine takes 152 s and 581 s of CPU for `ibex.minimal` and 127 s and 282 s of CPU for `cv32e40p.default`, with 8 threads and with its certificate.

Of the wall time of `cva6.default` the claims take 47 %, the map 11 %, the encoding of the step 9 %, reading the netlist and mapping the RTL 5 %, the undefined bits 2 % and the base less than 1 %; the rest is outside the phases of the check, in the command around it. The encoding of the step and the building of the questions run on one thread and grow with the design. They are the first thing to divide.

- **The base.** On `cva6.default` and `cv32e40p.default` the constants of the reset decide all 20,795 and 2,410 claims of the phase that one step leaves. `ibex.minimal` asks 177.
- **`cvfpu.full`** stays open. The 163 open claims are not decided within their conflict budget; 158 register bits have no entry.
- **Without the record** the first three designs are proved too, with entries from the samples (44, 284 and 5,600 bits). `cvfpu.full` proves no output: 4,580 claims fail and 920 register bits have no entry.
- **Seeded errors.** One wrong gate, three places in each of the first three designs: no run is `equivalent`. Two are `different` with a replayed trace, the others are undecided, because the bounded search does not reach the difference. That search holds the miter with x rails: 10.4 GB on `cva6.default` against 3.1 GB for a proof.
- **Threads.** The verdict and `points.tsv` are the same at 1 and 8 threads on the three designs.
- **Random modules** (`tests/it/cones_random.rs`): small modules of gold with every operator that is allowed, cells that are not modelled, clock gates, resets of both kinds and levels and drivers of a net, against netlists that are right or wrong, and with wrong entries of the map. The miter is decided by enumeration of its reachable states. In 1,264,725 decided modules no proved bit has a reachable difference and no bit called never defined is defined. In about 1 % of them the engine calls a design equivalent that has an output with no reachable defined state (a stored x). The test shares the x rules of the encoder with the engine, so it says nothing about those; [Semantics](/design/equivalence-check/semantics/#mutation-controls) has their tests.
- **Aggregates.** None of the four designs has a `?:` over an unpacked array with a condition that may be x (`TwoState`), so the plain merge changes nothing for them.

## What would change it

- A certificate for the claims and the base, checked by `sc-equiv-cert`, removes the trust in the proof engine. Until then the engine is not the default.
- A netlist with copied or retimed registers needs relations between flops of the netlist with claims of their own.
- A design whose netlist relies on facts of the reachable states needs invariants, each proved by its own induction.
