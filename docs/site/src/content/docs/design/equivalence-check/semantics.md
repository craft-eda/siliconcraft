---
title: Semantics
description: Which reading of SystemVerilog the equivalence verdict uses, rule by rule with its IEEE clause, where it departs from IEEE 1800 simulation, and the mutation controls that show each rule can fail.
---

The verdict of the equivalence check is a statement about one reading of SystemVerilog. This page states it. The reading is the synthesis reading of IEEE 1364.1-2002 clause 5.5 [@ieee1364-1-2002, p. 13] with the operators of IEEE 1800-2023 [@ieee1800-2023]. Where a rule below names a clause, the model implements that clause. Where the standards leave the meaning of an unknown value open (an unknown `if` condition or `case` selector bit), the rule is the checker's own, and the deviation table says where it departs from IEEE 1800 simulation.

## Values

- A run-time value is 0, 1 or x on two rails: a value rail and an x rail per bit. There is no z rail.
- x on the right side of an assignment is a don't care [@ieee1364-1-2002, p. 13]. An unknown bit of a condition or selector is treated as a 0 or a 1 that the design does not fix; this is the rule of the checker, not text of either standard.
- A z may only come from a three-state driver, whose net carries a drive instead of a z rail (see [Tristates](/design/equivalence-check/tristates/)). A z that reaches any other logic is refused with `EQV0311`. This includes the data and every control of a register, the data of a latch, the enables of a clock gate, a constant reset value and an initial value.
- `===` and `!==` are `==` and `!=`, because a run-time value is never a real x.
- A wildcard is a constant per-label mask: the labels of `casez`, `casex` and `case inside`, and the constants in the right operand of `==?` and `!=?`. 1364.1 clause 5.5 allows x only in the case items of `casex`, and z or `?` in the case items of `casex` and `casez` [@ieee1364-1-2002, p. 13]; the constant pattern of `==?` is the checker's rule. A constant x or z in a label bit that no wildcard covers is refused with `EQV0311`. A label bit is constant when it is wired to a constant (through concatenation, replication, slices and extension); a label that a conditional, a select or a dynamic slice chooses at run time is a label signal, and an x in it is an unknown 0 or 1 like any x of a label signal (the x of a `unique` violation reaches labels this way). An x bit of the selector is never a wildcard.

The gold side keeps the x rail (the `Dual` encoding, the four-state tables of IEEE 1800 on 0, 1 and x). The implementation side is two-valued (the `Two` encoding): every x source is a free value, so an implementation may choose any value where gold has x. Equivalence therefore is refinement: the implementation equals gold wherever gold is defined.

The frontend converts an x or z constant that is assigned to a two-state type as IEEE 1800-2023 6.11.2 says (the unknown bits become 0, [@ieee1800-2023, p. 110]) and warns with `RTL0423`; the model sees the converted value. The frontend, not the model, decides what is constant at elaboration time. An `if` whose condition reads an x or z constant is evaluated three-valued and takes its branch only on a known 1; a plain `case` on a constant x or z selector uses case equality. The model sees the result of that choice and states no rule for it.

A conversion to a two-state type of a run-time value (assignment to a two-state variable, continuous assignment, cast, argument, return value, function result, port connection, a two-state result of `inside`, a two-state select) passes the x on: the conversion is the identity on both rails, so a two-state variable can be x in the model. IEEE 1800-2023 6.11.2 reads such an x as 0 [@ieee1800-2023, p. 110]; this is a stated deviation (see the table of deviations). The implementation may take either value where gold is x, as synthesis and equivalence practice treat an RTL x, and the check accepts a netlist that resolves one RTL x differently over time or across fanout: x is not tracked as a variable, so a stored x is decorrelated over time and over fanout, as it already is for a four-state value.

These places have no x source and keep 0 for a two-state value, with x rail 0: a top input, an output of a library cell or black box (two-valued by rule, free 0 or 1 like a top input), a two-state register before its first store, the Table 6-7 default of a two-state variable that is read before any write (a fresh automatic local, a function result, a variable nothing drives), an x constant that slang converted to 0 at elaboration (`RTL0423`), an index with x bits that is a constant, and a defined index outside the value.

## Rules

Propagation is exact per the rule: a rule gives x in exactly the bits and cases it names, never more and never less. The rule is applied to the values of the operands of each operator, and x is not tracked as a variable: `r ^ r` of a register `r` whose initial value is an x constant is x in the first step, not 0, because the table gives x for x ^ x (11.4.8, Table 11-13 [@ieee1800-2023, p. 282]). Each row below is checked by a rule check that also runs under mutation (see the last section).

| Rule | Reading | Clause |
|---|---|---|
| Bitwise `~ & \| ^ ~^` | The tables of IEEE 1800 on 0, 1, x: a definite 0 makes `&` 0, a definite 1 makes `\|` 1. | 11.4.8, Tables 11-11 to 11-15 [@ieee1800-2023, p. 281] |
| Reductions | The same tables folded over the bits. | 11.4.9 [@ieee1800-2023, p. 283] |
| Logical `! && \|\|` | The operand is true if any bit is 1, false if all bits are 0, else x. A two-valued constant operand that is false for `&&` (every bit 0), or true for `\|\|` (some bit 1), decides the result whatever the other operand is, x included; the node is that constant and reads nothing, so a z in the other operand is not refused (`EQV0311`). A constant with an x bit decides nothing. | 11.4.7 [@ieee1800-2023, p. 280] |
| Equality `== !=` | x if the operands differ in no defined bit and some bit is x; 0 or 1 when a defined bit decides. | 11.4.5 [@ieee1800-2023, p. 279] |
| `===` `!==` | As `==` and `!=`. | Synthesis reading: a run-time value is never a real x |
| `==?` `!=?` | The x and z bits of the constants in the right operand are wildcards; a signal in it is compared by value and may not be x. | 11.4.6 [@ieee1800-2023, p. 280]; that wildcards come from constants only is the checker's rule |
| `+ - * / %`, unary `-` | Any x operand bit gives x in every result bit. A division or modulus by zero gives x in every bit. | 11.4.3 [@ieee1800-2023, p. 275] |
| `< <= > >=` | x when any operand bit is x. Signed operators read two's complement. | 11.4.4 [@ieee1800-2023, p. 278], 11.8.1 |
| Shifts | A shift amount with an x bit gives x in every bit. | 11.4.10 [@ieee1800-2023, p. 284] |
| `?:` | An x condition merges the two arms: a bit is defined only where both agree. Over an unpacked struct, an x condition gives the arm when the arms are logically equivalent (`==` is 1) and x otherwise. Over an unpacked array it combines the elements, down to elements that are no arrays: an element that matches (the same in every bit, an x matching an x) is kept, any other is x. Both hold for a 0 and for a 1 of the condition. The same holds for an aggregate whose members have defined defaults (a two-state member, a member initial value): an element where the arms differ is x, not that default (a deviation from 11.4.11 with Table 7-1). | 11.4.11, Table 11-20 [@ieee1800-2023, p. 285]; aggregates p. 286, Table 7-1 (pp. 156 and 157) |
| Concatenation, replication, extension | Bits keep their value and their x. | 11.4.12 [@ieee1800-2023, p. 286], 11.6 |
| Streaming concatenation | Bits keep their value and their x, in a new order; the zeros of a wider target are defined. | 11.4.14 [@ieee1800-2023, p. 290] |
| Bit and part select | A constant select keeps the bits. An x index reads x in every bit, for a two-state value too. A bit outside the value reads x for a four-state value and 0 for a two-state value (rule "Two-state select" below). | 11.5.1 [@ieee1800-2023, p. 295] |
| `TwoState` | Every x or z bit of the operand reads 0 and the other bits are kept, so no bit of the result is x. On the implementation side the operand has no x and it is the identity. The mapping uses it only inside the `?:` rule over unpacked aggregates (the condition is 1, is 0, two elements match); it is not a language conversion (a conversion passes the x on). | 6.11.2 [@ieee1800-2023, p. 110] |
| `if` | An x condition merges the two branches like `?:`. | Checker rule; simulation is 12.4 [@ieee1800-2023, p. 315] |
| `break`, `continue` under a signal | The statements after the jump run under a guard flag that is state of the unrolled body: `if (!stop)`. An x condition makes the flag x, and the guarded statements merge like an `if` on x. The flags themselves join at a guard by `or` (on the paths the guard skips `stop` is 1), which is exact for each path: a later jump of every path that runs makes `stop` 1 even where the earlier flag is x. | Checker rule; the jump is 12.8 [@ieee1800-2023, p. 334], simulation of the x condition is 12.4 |
| Loop condition that reads a signal | `if (!condition) break;` in front of the iteration, with the rule of `break` above: an x condition merges the paths that go on and those that leave. The loop ends for sure when the condition is 1 for no value of the signals it reads. | Checker rule; in simulation an x condition is false and ends the loop, 12.7.1 [@ieee1800-2023, p. 330] |
| `case`, `casez`, `casex`, `case inside` | One n-way select. With a defined selector and labels the first matching item wins. An x bit of the selector, or of a label bit no wildcard covers, is an unknown 0 or 1. The result merges the items that some value of the unknown bits takes, and the default only if some value matches no label. An item hidden by an earlier label that surely matches is never taken. | Label wildcards: 1364.1 clause 5.5 [@ieee1364-1-2002, p. 13]. Simulation: 12.5 [@ieee1800-2023, p. 320], 12.5.1 (p. 322), 12.5.4 for `case inside` (p. 324) |
| `unique`, `unique0`, `priority` | Without a `default` or `else` the construct is a full case: when no item matches, every variable it assigns is x on the assigned bits. For `unique` and `unique0`, with or without a `default` or `else`, two or more matching items give the same x (rule "unique overlap" below); the `default` or `else` covers only the case of no match. `priority` takes the first matching item. This deviates from 12.4.2 and 12.5.3, which report the violation and let the simulation go on. | Checker rule; 12.4.2 and 12.5.3 [@ieee1800-2023, pp. 317, 323] |

- Two-state merge: an `if`, `case`, `?:`, `break` or `continue` guard, or `unique`, `unique0` or `priority` construct whose condition may be x stores the merge into a two-state variable as it is: a bit the branches agree on keeps its value, the others are x. The no-match and overlap x of `unique`, `unique0` and `priority` is x for a two-state variable too. A write at an index that may be x merges like a four-state one, and a `return` under a condition that may be x merges the values of the paths.
- Bit counts: `$countones`, `$onehot0` and `$onehot` of a two-state operand that may be x give x in every result bit. Of a four-state operand that may be x they are `EQV0120`, because the standard ignores the x bits and the model has no operator that does.
- Division: a division or remainder whose result type is two-state, with a divisor that is not a nonzero constant, is x for a zero divisor, as for a four-state one.
- Two-state select: a bit or part select of a two-state value (also a read of an array of two-state elements) with an index that may be x reads x in every bit. A defined index outside the value reads 0 [@ieee1800-2023, clause 11.5.1, p. 295], through zero padding and a guard (bit and part selects) or a 0 fill (tables); a constant index with x bits reads 0, as slang fixes it at elaboration. Where the index may be x and every row of a table could agree, the result is marked x by the index first, so that the merge of equal rows does not hide the x.
- Unique overlap: a `unique` or `unique0` construct (`case` or `if`) in which two or more items match gives x on every bit it assigns (also for a two-state variable, as the other violations), whether or not it has a `default` or `else`. The keyword states that at most one item matches, and synthesis may build a parallel select that relies on it, so gold does not pick the first match for those inputs. Constant labels give the overlap cubes as leading items of the select; other labels a test that two match signals are 1. This is an owner decision. What would change it: a design flow whose synthesis keeps the priority of overlapping `unique` items, which would make the first match the reference again.

A select with wildcard labels decides labels that cannot overlap without enumeration. A group of labels that may overlap enumerates the possibly-x selector bits it tests, at most 12; a larger group is refused with `EQV0313`.

### The value of an x bit

The value rail of a bit whose x rail is 1 has no meaning: no verdict depends on it, so the model is free to choose it. There are two choices (`rules::ValueRail`), and one encoder with one x rail for both.

- `TwoValued`, the rule of the engine `cones` ([One check for each cone](/design/equivalence-check/cones/)): the value rail of a result is the two-valued operator on the value rails of the operands, and a bit that an operator makes x itself is 0. So gold computes, behind an x, what the RTL computes when the x is a 0. Where synthesis resolves an x to 0 too, an inner signal of the netlist has an equal value rail in gold, which the search needs to merge the two ([Search](/design/equivalence-check/search/)). Our measurement on one lane of `cvfpu.full` (sky130 netlist of our flow, whose format registers can hold values that no table has): 515 of the 659 XOR signals at level 40 or more have an equal gold signal; with a value rail that leaves x bits out of `==`, `!`, `&&` and `||` and takes the first arm of an unknown condition it is 1.

- `KnownBits`, the rule of the engines that search for an induction: the logical operators, equality, the wildcard equality and the select leave x bits out, so the two rails share gates. Every other operator is as in the first rule.

Two properties of the x rules make both sound:

- (a) No x rail depends on the value rail of an operand bit that is x. So the choice of a value rail changes no x rail anywhere.
- (b) Where the x rail of a result bit is 0, the two-valued operator gives the same bit for every value of the operand bits that are x. So the value rail of a defined bit is the value of the rules above, whatever the value rails under an x hold.

`TwoState` is the exception to (b): its two-valued operator is the identity, but an x bit gives a defined 0. Its value rail therefore reads the x rail (`v & !x`).

The value rail of `TwoValued`:

| Place | Value rail |
|---|---|
| Operators, fused sums | The two-valued operator. |
| x or z bit of a constant, part of a dynamic slice outside the value, net without a driver | 0. |
| Division or modulus by zero | The output of the divider circuit for a zero divisor (all bits x). |
| Controls of a register | `s ? a : b` on the value rails, as a conditional. |
| Enables of a clock gate | The and and or of the value rails. |
| x bit of an initial or a reset value | 0, as a constant. |
| Three-state driver | The data, also where the enable is x. |
| Net with several drivers | The or of the value rails of the drivers that may drive. |
| Drive of a three-state net | No value rail: its first literal means "driven for sure" and is 0 for an x enable, because the comparison and the resolution read it so. |

The checks give every x bit both values of its value rail and compare both rails of the result with the clauses: every operator on every value of small operands, random graphs of all kinds of operators, a register with every control behind two clock gates, and a net with two drivers.

Why there are two. With `TwoValued` the two rails share fewer gates. An x rail tests its operands behind their x rails (`v & !x`), the value rail does not, so a comparison or a select whose operands may be x has the logic twice. Our measurement (sky130 netlists of our flow, default budgets, engine `induct`):

| | `TwoValued` | `KnownBits` |
|---|---|---|
| `ibex.minimal`, outputs proved, of 394 | 134 (260 undecided) | 394 |
| `ibex.minimal`, simulation seeds 1 to 8: runs whose first induction loop proves every output | 0 | 3 |
| `ibex.minimal`, sweep calls of the first round that run out of conflicts | 8,086 | 5,082 |
| `cv32e40p.default`, outputs proved, of 232 | 232 | 232 |
| `cv32e40p.default`, CPU | 549 s | 417 s |

So the engines of the induction keep `KnownBits`. The open outputs of `ibex.minimal` follow from the register pairs behind its multiplier, whose step calls run out of conflicts. On random patterns with every register defined, both rules give the same number of gold signal bits with an equal netlist signal there (366,409 of 382,379), so the choice of 0 is not the reason.

The engine `cones` reads registers without an x rail and asks no question about pairs of registers, so it does not pay this cost, and it needs a gold value that is a function of the values of the registers.

What would change it: one rule for all engines once the engine `cones` is the default, or a synthesis flow that resolves x by another choice (for example the first arm of an unknown select), which would need another value in place of the 0.

### State

The model has one clock and one edge, or none. One step is one cycle.

- The controls of a register act in this order, highest first: asynchronous reset, the edge of a clock gate, synchronous reset, enable.
- The output of a register with an asynchronous reset is the reset value in the step where the reset is active, and the stored value is the reset value. An x reset merges the reset value with the next value (the value after data, enable, synchronous reset and gate edge are applied), not with the held value; the output is a conditional on the reset.
- A synchronous reset loads at the next step, whatever the enable.
- An x control merges the two values it chooses between, bit by bit (11.4.11, Table 11-20). It does not make every bit x.
- Free start: a register without an initial value starts at its own arbitrary 0 or 1 per bit, not x, on both sides; this is also the value of a register before its first reset acts. Gold and implementation start independently: the start of a gold register is never tied to the start of an implementation flop. The x rail of such a register is 0 in step 0. x comes only from the other sources: an x constant, an out-of-range or x index read, an undriven net, and the merge of an x condition whose x comes from those. The result: an output that reads a register before its reset or its first write, after the reset phase, is `different`, unless the paired start below gives the gold register a start with equal outputs. This is an owner decision. Evidence: on ibex-small (the gold RTL of `ibex_top` against itself, the cover x rate with 4 rounds, seed 7), an x start leaves 386314 of 1643520 sampled target steps x (23.5%), the free start none; an output that is x is not compared, so the proof says nothing there. What would change it: a design flow that relies on simulation x pessimism for unreset state (for example a reset-less pipeline whose outputs are read before their first write by intent), which would need a per-register x start.
- Reset phase: the run holds every reset port at its active level for the first `N` steps (the knob `equiv.reset_steps`, default 1, stated by the note `APP1003` when it has its default value) and compares the outputs from step `N` on: the output bads and cover targets are masked while the phase lasts. An asynchronous reset acts in step 0; a synchronous reset loads at the edge of step 0 and is seen from step 1, so one step covers both. A reset synchroniser of `k` flops without reset needs $N = k + 1$. With `N = 0` no reset is forced and step 0 is compared. The inputs of library cells are compared in every step, the phase included: the shared cell outputs are sound only while both sides feed the cells the same values. This is an owner decision: a reset sequence is part of the interface of a design, and the free start makes every state before it arbitrary. What would change it: a design whose reset needs more than a held level (a reset sequence on other inputs), which would need a reset stimulus instead of a length.
- Paired start: the claim is that for every start of the implementation there is some start of gold with equal outputs. A gold register bit that is paired with an implementation flop bit starts at that flop's start (or its complement, for a flop read through an inverted output): both read one shared input in step 0 instead of their latch. This is the witness of "there is some start of gold"; an unpaired gold bit keeps its free start. The pairs come from the register pairing by name of the search (`regpair::register_pairs`, on a first miter), in both run modes, and only for bits whose latches both have a free start (a register with an initial value, such as a two-state register, is left unpaired); the model only checks them: a gold bit is in at most one pair (`EQV0339`; two gold bits may share one flop), and both registers have a free start (`EQV0340`). Soundness: a pair only chooses which gold start the proof uses, and every choice is a start gold may have, so `equivalent` with any pairs proves the claim, and a wrong pair can only make the proof fail, never fake one. Refutation: a trace holds one gold start (the paired one, or a free one), so it refutes the claim only after a check. The check fixes the impl starts and the inputs of the trace, leaves every free gold start free (paired ones included), and asks a SAT solver whether some gold start keeps the bit of the trace equal in every step of the trace, (the side-condition bads of the model, none now, count here too: a start that fires one leaves the bit undecided). No such start: the bit is `different`, which refutes the claim, and the replayed trace stays the evidence. A difference that needs two bits at once (each bit alone matches some gold start, no start matches both) is not looked for and leaves the bits undecided. The free values that the blasters add on the gold side (`free<n>`, only for an `Op::Free` node, which the RTL mapping does not make) stand for any value gold may take, so the check leaves them free in every step. The free values of the implementation (an x constant or a don't care of the two-valued encoding, the undriven case of a three-state cell input) and the shared inputs (top inputs, cell outputs) are what the trace fixes. Such a start: the trace refutes its gold start (the pairing, or a free start), not the claim; the bit stays undecided with the note `EQV0016`. The result of the check is written next to the trace (`cex/b<i>.confirm`). A cover trace needs no check: it shows that gold reaches a defined value. A miter without a free gold start needs no check. The engine `cones` has no such pairs: a gold bit without an initial value starts at the value of its entry in the register map, the start of a flop or a constant ([The base](/design/equivalence-check/cones/#the-base)). This is an owner decision. What would change it: registers that no name pairs, which would need pairs from another source (simulation or structure), or a difference that shows only over more steps than the trace, which the check does not look for.
- Relations that synthesis proves between registers (`synth.scorr`, [Register correspondence](/design/frontend-and-synthesis/register-correspondence/)) are claimed from the end of the reset phase on: the base of their induction is the state after `N` steps (`equiv.reset_steps`) from any start with the listed resets active. A register without a reset that only holds its start is therefore no constant, and with `N = 0` no relation is kept. `dce` stage and `synth.check` declare `equiv.reset_steps` with the other `equiv` ports for this.
- A clock gate is a latch transparent while the clock is low, whose data is the enable, read only by `and` nodes with that clock; or the `clock_gate` operation. The latch may come from the RTL or from a library latch cell; the rule is the same. Both are open when `en | te` is 1. The gated clock has an edge in a step exactly when the gate is open in that step; nested gates need all enables. A latch in any other form is refused with `EQV0314`.
- A clock or gated clock read as data is refused with `EQV0316`; a register on another clock or edge with `EQV0317`; a clock through logic with `EQV0318`. A clock pin of a library cell that is not modelled (a memory view) is no value: it must be bound (`EQV0345`) and on the clock of the run itself, `EQV0348` on a gated clock and `EQV0344` on another net; with the clock `none` it is `EQV0346`.
- Black boxes: a module that a `black_boxes` entry of `equiv.netlist` names is its library cell on both sides, with shared outputs and every input bit a property ([netlist check](/design/equivalence-check/netlist/#memory-black-boxes)).
- The z analysis is exact for the nets of three-state drivers. When a constant with a z bit reaches logic, the top inputs and the outputs of library cells may be z (an over-approximation); the stored value of a register never is.

## Initial values and ignored constructs

The rules follow the frontend this check compares against; where they differ from IEEE 1800-2023 they are named deviations.

- The initial value of a variable that becomes a register is ignored (a deviation from 6.8 and 10.5). A four-state register has the free start of the State section, a two-state register starts at 0 (Table 6-7, p. 107) with x rail 0.
- A variable that nothing drives reads its initial value (6.8). A bit of a variable that no driver covers reads the same bit of the initial value. Without an initial value, a four-state variable reads x and a two-state variable 0 (Table 6-7).
- The members of an unpacked struct that have initial values (7.2.2) give the variable its value where nothing drives it; a member without one reads the default of its type. An unpacked struct is mapped as a variable whose members are all two-state or all four-state (`EQV0172` for a mix); an input or output port of an unpacked struct type is one port for each leaf of the type (see Hierarchy on the [RTL mapping](/design/equivalence-check/rtl-mapping/) page), and a register of an unpacked struct type is `EQV0111`.
- A module-scope variable whose initial value is not a constant is evaluated once at time zero (6.8), which hardware does not have. If nothing in the module reads the variable, it is dropped with the note `EQV0190`; if anything reads it, it is refused (`EQV0191`). A variable whose drivers cover every bit ignores the initial value, as a register does; a partly driven one is decided as an undriven one.
- A net that nothing drives reads x, as an undriven net (not z): it has no drive, and the comparison sees the missing drive.
- A static variable of a function or task with an initial value is refused (`EQV0137`); the value at the first call and the order of calls are not part of the model.
- `initial` and `final` blocks are ignored with the note `EQV0128`, and so are assertions with `EQV0129`. The body of an ignored block is not mapped, so a construct in it is never refused. The pass and fail branches of an assertion may hold only calls of ignored system tasks; any other statement there is `EQV0173`, because ignoring an assignment would leave its target undriven.
- Delays are ignored with the note `EQV0130`: on a continuous assignment, on a net declaration, in front of a statement and inside an assignment (`q <= #1 d`). IEEE 1364.1-2002 ignores delays but not event controls, so an event control inside an assignment (`q = @(posedge c) d`) is `EQV0174`.
- A system task call as a statement of mapped code is ignored with the note `EQV0136` when the task is one the frontend ignores: display, write, strobe and monitor with their base variants, the file output forms, finish, stop, exit, info, warning, error, fatal, assertion control, waveform dumping and the simulator control tasks. Its arguments are not mapped, so an argument that holds an assignment, an increment or decrement, or a call of a user subroutine is `EQV0171`. Any other system task (`$cast`, `$sscanf`, `$readmemh`, `$swrite`) is `EQV0170`. A system function whose value is used is no task: it is mapped as an expression or refused.

## Deviations from IEEE 1800 simulation

| Construct | IEEE 1800 simulation | The model | Reason |
|---|---|---|---|
| `if` on an x condition | Takes the else branch (12.4). | Merges both branches. | Hardware has no x: the condition is a 0 or a 1 that the design does not fix, so the result must hold for both. The simulation rule is a pessimism about the unknown that synthesis does not share. |
| Write at an index that may be x | The index is invalid and the write does nothing (7.4.5 [@ieee1800-2023, p. 156]; 11.5.1 for a part select). | Each element or bit the index can name merges its old value with the written one: a bit is defined only where both agree. | The `if` rule: the index is an unknown 0 or 1 in each bit, so the hardware writes one of the elements it can name. The merge holds for every such choice and gives more x than the no-op. |
| x reaches a two-state conversion | x and z bits read 0 (6.11.2), and an x index or an x condition of a two-state store gives 0 [@ieee1800-2023, p. 110]. | The x stays: either value is allowed, propagated by the four-state tables. | Synthesis does not fix the value; synthesis tools and equivalence practice treat an RTL x as a don't care (owner decision 2026-11-09). |
| `break` or `continue` under an x condition | Not taken (12.4). | The guard of the later statements is x, and they merge with the values before them. | The `if` rule applied to the guard of the jump; the flags join by `or`, exact for each path. |
| `case` and `casez` on an x selector bit | The x bit is matched as a value (`===`): it matches only a label bit that is x, so with 0 and 1 labels no item matches and the default is taken (12.5, p. 321). | Merges the items some value of the bit can take. | The same reading as `if`; the default is merged only when some value matches no label. |
| `case inside` on an x selector bit | The inside operator gives x for the item, which is no match unless a wildcard of the label covers the bit (12.5.4, p. 324). | Merges the items some value of the bit can take. | The same reading as `if`. |
| `casex` on an x or z selector bit, `casez` on a z selector bit | The bit is a don't care and matches every item (12.5.1, p. 322). | An x bit of the selector is an unknown value that merges the items it can take; a z bit is refused with `EQV0311`. | The synthesised select tests the label masks only; a wildcard in the selector is a source of simulation and synthesis mismatch (1364.1 annex B.8 and B.9 [@ieee1364-1-2002, p. 98]). |
| `casez` and `casex` wildcards in a label | A z (`casez`) or x and z (`casex`) in a label is a wildcard (12.5.1, p. 322). | The same, as a constant per-label mask. | 1364.1 clause 5.5 allows x only in the case items of `casex`, and z or `?` in those of `casex` and `casez`. |
| x or z in a constant label bit of a plain `case` | Matches by case equality. | Refused with `EQV0311`. | A synthesis tool cannot realise a match against x or z. |
| z | A fourth value that operators propagate. | A drive on the nets of three-state drivers; `EQV0311` for any operator that can read it. | No z rail: a z in logic is not a synthesisable meaning. |
| `always @(a or b)` whose body reads a signal the list does not name | The body runs only when a listed signal changes, so the block holds its value when another one changes. | The block is combinational logic of the values it reads, the list is not compared with them. | The event list does not affect the synthesized netlist [@ieee1364-1-2002, clause 5.1, p. 6]; the frontend lowers it so and warns `RTL0208`, and the equivalence check warns `EQV0164`. |
| `===` and `!==` | Compare x and z as values: x matches x, z matches z. | `==` and `!=`. | A run-time value is never a real x. |
| x on a clock | A possible edge. | Not representable: the clock is not data, and one clock with one edge steps the model. | One-clock mode. |
| Register not reset | Starts at x. | Free start: each side starts at its own arbitrary 0 or 1. | Hardware has no x: a flop powers up at some 0 or 1, and the two designs need not agree on it. |
| Initial value of a register | The register starts at the initial value (6.8). | Ignored: a four-state register has the free start, a two-state register starts at 0. | The frontend drops it; a netlist has no initial value. |
| Implementation x | A four-state value. | A free value. | The implementation side is two-valued. |
| x in an asynchronous reset | The output follows the simulated if. | The output is a conditional on the reset; the stored value merges the reset value with the next value. | The if rule above. |
| Several continuous assignments of one constant to a variable | Not legal: a variable may have only one continuous assignment (6.5 [@ieee1800-2023, p. 90]). | When every continuous assignment writes the same range of the variable with the same defined constant, they are one driver of that constant, with the warning `EQV0193` naming every driver. Any other second driver is `EQV0112`. | Every driver gives the same value, so any one of them is the value. Synthesis merges them by the same rule (`RTL0265`); a generate loop that ties a vector in every iteration (`assign v = '{default: 'b0};`) is the common case. |

## Mutation controls

With the feature `mutation-controls`, `Rules::mutated(m)` makes the exact rules with one seeded fault. The feature is enabled only through dev-dependency edges; `cargo xtask layers` fails for a normal or build edge, or a feature that forwards it. Each rule check of `sc-equiv-model` runs with `Rules::exact()` in its named test and with every mutated rule set in `tests/it/mutations.rs`; every mutation must make at least one check fail, and the table says which.

Every mutation is in exactly one of two lists. A model-level mutation is a fault of the blasters or the sequential encoder, caught by the check named below. A mapping-level mutation is a fault of the RTL mapping; the model checks do not run it.

| Mutation | Fault | Check that fails |
|---|---|---|
| `IfOnXTakesElse` | `if` on x takes the else branch. | `check_if_form_merges_like_cond` |
| `CaseOnXNoMatch` | `case` on an x selector matches no item. | `check_select_x_selector_merges_matching_items` |
| `CondOnXTakesFalse` | `?:` on x takes the false value. | `check_cond_x_condition_merges_arms` |
| `CaseOnXDefaultAlwaysReachable` | The default is merged even when the labels cover every value. | `check_select_default_reachable_only_if_uncovered` |
| `AndIgnoresDefinite0` | `0 & x` gives x. | `check_and` |
| `ReconvergentXCancels` | `r ^ r` of an x signal gives 0. | `check_reconvergent_x_stays_x` |
| `ArithXOnlyLowBits` | An x operand gives x in the low bits only. | `check_add_any_x_all_x_11_4_3` |
| `RelationalEqualIsX` | An ordering of equal operands gives x. | `check_relational_unsigned_11_4_4` |
| `ShiftXAmountIsZero` | An x shift amount shifts by 0. | `check_shift_x_amount` |
| `DynSliceXIndexIsZero` | An x index reads at 0. | `check_select_x_index` |
| `TwoStateKeepsX` | The two-state conversion keeps an x bit. | `check_two_state` |
| `TwoStateReadsValueRail` | The two-state conversion passes the value rail of an x bit on as a defined bit (the exception to property (b) is left out). | `check_two_state` |
| `EqMismatchReadsX` | The x rail of `==` reads the value rail of an x bit (against property (a)). | `check_eq` |
| `EqValueSkipsX` | The value rail of `==` leaves the x bits out: a defined result is right, the value under an x is not the two-valued comparison. | `check_eq` |
| `CondOnXIgnoresArms` | An x condition or an x register control gives a defined bit where the two defined values differ (against property (b)). | `check_registers` |
| `FuseDropsBorrow` | A fused sum builds a subtracted bit without the borrow in the constant. | `check_fused_sums_values` |
| `FuseReversesTerms` | A fused sum places its addends in reverse order. | `check_fused_sums_structure_is_pinned` |
| `FuseDropsProductRow` | A fused sum leaves out the first row of each product. | `check_fused_sums_values` |
| `FuseSignBitPositive` | A fused sum weighs the sign bit of a sign extension positive. | `check_fused_sums_values` |
| `FuseProductXDropped` | A fused sum leaves the x of the factors of a product out of its x rail. | `check_fused_sums_x_rails_match_the_chain` |
| `FuseShiftedOutBitsMakeX` | A fused sum counts the x of a bit that a constant shift pushes out of the width. | `check_fused_sums_x_rails_match_the_chain` |
| `FuseTwoSharesFree` | A fused sum in the two-valued encoding shares one free input among its result bits. | `check_fused_sums_two_valued_free_bits` |
| `FuseNoLookThrough` | A fused sum does not look through wiring that changes nothing. | `check_fused_sums_look_through_wiring` |
| `FuseIgnoresExternal` | A fused sum ignores the signals that the caller reads outside the nodes. | `check_fused_sums_external_readers_end_a_tree` |
| `AsyncResetOnXIgnored` | An x reset is ignored by the stored value. | `check_async_reset_x_merges` |
| `UnresetGoldStartsZero` | An unreset gold register starts at 0. | `check_unreset_gold_starts_free` |
| `UnresetGoldStartsX` | An unreset gold register starts at x. | `check_unreset_gold_starts_free` |
| `ClockGateLatchIgnored` | A gate without a latch is accepted. | `check_and_without_latch_is_refused` |
| `ResetXMakesAllX` | An x control makes every stored bit x. | `check_enable_holds` |
| `LabelXzTaintDropped` | A constant x or z label bit no wildcard covers is not refused. | `check_x_label_on_async_reset_output_is_eqv0311` |
| `UniqueViolationKeepsOld` (mapping) | A `unique` violation keeps the old value. | mapping-level: `mutation_unique_violation_keeps_old_is_caught` in `sc-equiv-rtl` |
| `JumpOnXNotTaken` (mapping) | The statements after a jump under an x condition run as if no jump ran. | mapping-level: `mutation_jump_on_x_not_taken_is_caught` in `sc-equiv-rtl` |
| `ConversionReadsZero` (mapping) | A conversion to a two-state type reads an x bit as 0. | mapping-level: `mutation_conversion_reads_zero_is_caught` in `sc-equiv-rtl` |
| `ConversionMakesX` (mapping) | A conversion to a two-state type makes every bit x, also a defined one. | mapping-level: `mutation_conversion_makes_x_is_caught` in `sc-equiv-rtl` |
| `ViolationReadsZero` (mapping) | A `unique` or `priority` violation of a two-state variable reads 0 instead of x. | mapping-level: `mutation_violation_reads_zero_is_caught` in `sc-equiv-rtl` |
| `XIndexReadsZero` (mapping) | A select by an index that may be x reads 0 for a two-state value instead of x. | mapping-level: `mutation_x_index_reads_zero_is_caught` in `sc-equiv-rtl` |
| `FreshReadsX` (mapping) | A two-state automatic local or function result read before any write is x, not 0. | mapping-level: `mutation_fresh_reads_x_is_caught` in `sc-equiv-rtl` |
| `InitFillX` (mapping) | The default of a two-state variable without an initial value is x, not 0. | mapping-level: `mutation_init_fill_x_is_caught` in `sc-equiv-rtl` |
| `ArrayFillX` (mapping) | A two-state array read through an index outside the array is x, not 0. | mapping-level: `mutation_array_fill_x_is_caught` in `sc-equiv-rtl` |
| `ElemSelectFillX` (mapping) | A two-state element select by a constant index outside the value or with x bits is x, not 0. | mapping-level: `mutation_elem_select_fill_x_is_caught` in `sc-equiv-rtl` |
| `RegisterStartsX` (mapping) | A two-state register starts at x, not 0. | mapping-level: `mutation_register_starts_x_is_caught` in `sc-equiv-rtl` |
| `UndrivenFillX` (mapping) | An undriven bit of a two-state variable is x, not 0. | mapping-level: `mutation_undriven_fill_x_is_caught` in `sc-equiv-rtl` |
| `TwoStateDefinedByType` (mapping) | A two-state variable written on a violation path counts as defined. | mapping-level: `mutation_two_state_defined_by_type_is_caught` in `sc-equiv-rtl` |
| `CarryReadsType` (mapping) | A function with a two-state selector that may be x does not carry the statements after its case into the arms. | mapping-level: `mutation_carry_reads_type_is_caught` in `sc-equiv-rtl` |
| `StreamKeepsOrder` (mapping) | `<<` of a streaming concatenation keeps the order of its blocks. | mapping-level: `mutation_stream_keeps_order_is_caught` in `sc-equiv-rtl` |
| `StreamCutsFromLeft` (mapping) | The blocks of `<<` are cut from the left end, so the rightmost block holds the bits that remain. | mapping-level: `mutation_stream_cuts_from_left_is_caught` in `sc-equiv-rtl` |
| `StreamFillsLeft` (mapping) | A target wider than the stream takes the zeros on the left. | mapping-level: `mutation_stream_fills_left_is_caught` in `sc-equiv-rtl` |
| `IfaceArrayFromRight` (mapping) | The elements of an array of interfaces are matched with those of the port, or with the instances of an array, from the right. | mapping-level: `mutation_iface_array_from_right_is_caught` in `sc-equiv-rtl` |
