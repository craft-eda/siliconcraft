---
title: Names, record and simulation
description: "What the equivalence check starts from and does not trust: the register pairs by name, the record of synthesis, the random runs from reset and the bounded search."
---

The crate `fc-search` holds the parts that suggest an answer: which flop stands for a register, and which run may show a bit. Nothing here is trusted. A suggestion becomes a claim that the [certificate](/design/equivalence-check/cones/#the-certificate) proves, or a run that is replayed. A wrong one costs time or leaves a bit undecided, and never makes a verdict.

## What is reused and what is owned

| Part | Source |
|---|---|
| SAT solver, budgets, results | `craft_sat` (`SatSolver`, `BatSolver`, `Budget`); the choice of engine is recorded in [SAT solving](/design/platform/sat-solving/) |
| Random words | `craft_sim::Counter` (SplitMix64 words keyed by seed, input and step, 64 patterns per word) |
| Jobs | `craft_kernel` (`Job`) |
| Sequential simulation of the AIG | `fc-search` (`simulate`, one `SimModel` per AIG) on the kernel `craft-sim` (`Seq`, `run`); the registers, reset values and x rails are the model of the check |
| Encoding of the AIG for the solver | `fc-search` (`sat`): the encoder of `craft-prove` takes its own graph and one step |
| Name pairs, record | `fc-search` (`names`, `regpair`, `record`), from the `NameTable` of `craft-model-aig` |

The equality of two nodes under a register map is not decided here: that is the proof engine `craft-prove`, which `fc-equiv` calls.

## Name pairs

A gold latch and an impl latch with the same absolute declared bit name are paired, by one hash lookup per table entry (`name_pairs`). The match is exact: `q[7:0]` and `q[3:0]` never pair, and a name that occurs more than once on a side gives no pair. In frontend mode both sides have the names of the source, so this pairs nearly every register.

## Register name pairs

`register_pairs` (module `regpair`) pairs a gold register bit with a netlist flop by name. The pair is a guess, `Equal` or `Inverse`: an entry of the [register map](/design/equivalence-check/cones/#the-register-map), whose claim has to hold.

Where the netlist name comes from. A library flop is a functional module whose register is the Liberty state variable (`IQ`), which says nothing about the design. When the flop instance has the name that synthesis gives a register bit, `<register>_reg` followed by integer indices only (`rdata_q_reg[0]`, `m_reg[2][7]`), its instance path is the name of the flop bit, not inverted: the instance names the stored value, and the netlist may name the output net after the port it drives (`rd_data_o[0]` for the register `rdata_q`). Otherwise the name is the declared name of the net bit its output drives: the mapper gives the signal of a one-bit output pin the declared name of the net bit it connects (`u0.q[3]`), and the encoding follows the register output through plain copies and inverters (at most three steps) to that signal. The route says whether the flop is read through an inverted output (`Q_N`); the name table marks such a latch and the pair is `Inverse`. A flop that reaches no named net, or two different names, keeps its state variable name and pairs with nothing.

The rule. Both sides drop backslash quotes and split the trailing integer indices off the name; the rest is the stem, with the whole dotted path (instances, generate scopes and struct fields are all dotted pieces). A gold bit and a flop pair when the stem and the index list are equal. A flop name is read as it stands, without `_reg`, and, for the clash name `foo__reg` of a register `foo_`, without the `_` too (the rule is `craft_core::reg_name`: the writer of the netlist, its reader, `bench sec` and the replay of a simulation trace read the same one). The checker shares this rule with the rest of the tool instead of only plumbing, and so does the model crate, which names library flops with `is_instance` of the same module (the form of the instance name above). Both uses give names only, and it is sound because the rule only proposes pairs: a wrong pair is a claim that does not hold and a missing pair is left to the record and the samples, so no verdict depends on it. A scalar has no index, a vector bit one, an unpacked array element two (`rf[5][7]`), so `m[1]` never pairs with `m_reg[0][1]`. 

A design can have both `x` and `x_reg`, and then `x_reg` is the name of a flop of the first one or that of the second register. A flop that has one reading only takes its bit, and one with several takes the first that no such flop has: with a flop `x_reg_reg` the flop `x_reg` is one of `x`, and with a flop `x` it is one of `x_reg`. The flops with one reading say which reading comes first for the others: the form of synthesis when most have it, else the name as it stands, as in the Word IR. In `caliptra.core` 378 gold bits have their flop by this rule, and the register `share_mem_wr_data_reg` is not in the netlist at all, because nothing reads it.

One exception to the equal indices: a scalar flop name that matches no gold bit pairs with `name[0]` when that is the only gold bit of `name` (a one-bit register declared as a vector, such as the enum `id_fsm_q` of ibex, which synthesis names `id_fsm_q_reg`); a wider vector never pairs with a scalar. A gold register of one bit in a module of its own has two names: the name table calls it by the net that it drives, as a flop of a library, and its latch has the declared name. In the RTL such a module is a flop of the source (`flopr #(1) StallMReg (..., .q(StallMQ))`), and synthesis names the flop by the declared name (`StallMReg/q_reg[0]`), so a gold bit pairs by its declared name first and then by the net (`gold_keys`). The record is read with the same names. A register of a packed struct type has two names per bit: gold names it by member, with the range of the whole vector on the register piece (`dcsr_q[31:0].cause[6]`), and synthesis names its flops by vector bit (`dcsr_q_reg[6]`). The name table (`NameTable::flat`) also holds the vector bit name of such a gold bit, `dcsr_q[6]`, taken from the range at the position of the bit (`RegName::flat_bit`, only when every member sits under the same register piece and its range covers every bit of the register; a register that holds only some members of a struct variable, because they are written in another block or reset apart, gets no vector bit name), and a gold bit pairs by either name, the name of the vector bit last. A name that more than one bit holds on either side, or that two flop names reach, gives no pair. A name with a range selector or without an identifier gives no pair. One hash lookup per entry; no loop over pairs of names.

On ibex-small all 1,951 flops have an anonymous instance name (`_23823_`) and a named output net (1,920 indexed bits, 31 scalars), and all names are distinct, so the pairs come from the net names there. The `_reg` form is for netlists whose flops carry the register name.

## The record of synthesis

Synthesis removes a register that it proves constant and merges two that it proves equal, so no flop has their names. The [equivalence record](/formats/equiv-record/) names these registers. `record::parse` reads the file: it never fails, allocates by no count read from the file and counts every line that it does not use. `record::seeds_of` pairs the names with the gold registers by exact lookup, and a name that no bit or several bits claim is not used. The entries go into the register map after the names.

An entry is a hint like a name. When it is wrong, its claim fails and what reads the register stays undecided.

## Random runs from reset

`simulate::sample_run` runs the model from its initial state, 64 runs in a word. A free register starts at a random value, and the words depend on the seed, the input and the step only, so the result is the same at any thread count and batch size. There are two kinds of run:

| Kind | Reset inputs | Used for |
|---|---|---|
| `Held` | active for the reset phase, inactive after it | the runs that show which outputs gold defines, and the x rate, in a design with resets |
| `Random` | random in every step, like every other input | the same, in a design without a reset |

Decision: a design with a reset runs with the reset held. A reset that is drawn at random in every step resets the design every other step, so a register that leaves its reset value only after a long wait looks constant and an output behind it looks undefined.

The runs that choose entries of the register map and the search for a difference work on the graph of one step instead, because gold has to follow the netlist there. They are part of [the check](/design/equivalence-check/cones/#the-register-map).

## The bounded search

`bmc` looks for a run of a few steps with a solver: for the outputs that no random run defines, and to ask for another start of gold when a run shows a difference. The search, its cost and its limits are on the page [Traces](/design/equivalence-check/traces/). `Cnf` (module `sat`) encodes the cone of each literal asked for, once per frame: three clauses per AND node, none for latches (the latch of frame `f + 1` is the next-state literal of frame `f`), no recursion.

## Cost

| Step | Time | Memory |
|---|---|---|
| Name pairs | linear in the table | one map entry per name |
| Register pairs | linear in the table; the net names of flops: one sort of the named net bits and at most three passes over the nodes | one map entry per name |
| Record | linear in the file, one lookup per name | one entry per line that is read |
| Random runs | rounds times steps times size of the model, in parallel | 28 bytes per node for the model, and the values of a batch ([Simulation kernel](/design/frontend-and-synthesis/simulation-kernel/)) |
| Encoding | linear in the cone | one literal per variable and frame |

## What would change it

- A netlist whose flops have neither the register name nor a net name. The samples then have to give every entry of the map, as they do for the bits without a name.
- A design that needs a sequence on other inputs to leave its reset. The random runs then stay near the reset state and define fewer outputs, and the bounded search has to find the others.
