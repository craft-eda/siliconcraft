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
- A wildcard is a constant per-label mask: the labels of `casez`, `casex` and `case inside`, and the constant right operand of `==?` and `!=?`. 1364.1 clause 5.5 allows x only in the case items of `casex`, and z or `?` in the case items of `casex` and `casez` [@ieee1364-1-2002, p. 13]; the constant pattern of `==?` is the checker's rule. A constant x or z in a label bit that no wildcard covers is refused with `EQV0311`. A label bit is constant when it is wired to a constant (through concatenation, replication, slices and extension); a label that a conditional, a select or a dynamic slice chooses at run time is a label signal, and an x in it is an unknown 0 or 1 like any x of a label signal (the x of a `unique` violation reaches labels this way). An x bit of the selector is never a wildcard.

The gold side keeps the x rail (the `Dual` encoding, the four-state tables of IEEE 1800 on 0, 1 and x). The implementation side is two-valued (the `Two` encoding): every x source is a free value, so an implementation may choose any value where gold has x. Equivalence therefore is refinement: the implementation equals gold wherever gold is defined.

The frontend converts an x or z constant that is assigned to a two-state type as IEEE 1800-2023 6.11.2 says (the unknown bits become 0, [@ieee1800-2023, p. 110]) and warns with `RTL0423`; the model sees the converted value. The frontend, not the model, decides what is constant at elaboration time. An `if` whose condition reads an x or z constant is evaluated three-valued and takes its branch only on a known 1; a plain `case` on a constant x or z selector uses case equality. The model sees the result of that choice and states no rule for it.

## Rules

Propagation is exact per the rule: a rule gives x in exactly the bits and cases it names, never more and never less. The rule is applied to the values of the operands of each operator, and x is not tracked as a variable: `r ^ r` of a register `r` whose initial value is an x constant is x in the first step, not 0, because the table gives x for x ^ x (11.4.8, Table 11-13 [@ieee1800-2023, p. 282]). Each row below is checked by a rule check that also runs under mutation (see the last section).

| Rule | Reading | Clause |
|---|---|---|
| Bitwise `~ & \| ^ ~^` | The tables of IEEE 1800 on 0, 1, x: a definite 0 makes `&` 0, a definite 1 makes `\|` 1. | 11.4.8, Tables 11-11 to 11-15 [@ieee1800-2023, p. 281] |
| Reductions | The same tables folded over the bits. | 11.4.9 [@ieee1800-2023, p. 283] |
| Logical `! && \|\|` | The operand is true if any bit is 1, false if all bits are 0, else x. | 11.4.7 [@ieee1800-2023, p. 280] |
| Equality `== !=` | x if the operands differ in no defined bit and some bit is x; 0 or 1 when a defined bit decides. | 11.4.5 [@ieee1800-2023, p. 279] |
| `===` `!==` | As `==` and `!=`. | Synthesis reading: a run-time value is never a real x |
| `==?` `!=?` | The constant pattern bits x and z are wildcards. | 11.4.6 [@ieee1800-2023, p. 280]; the constant pattern is the checker's rule |
| `+ - * / %`, unary `-` | Any x operand bit gives x in every result bit. A division or modulus by zero gives x in every bit. | 11.4.3 [@ieee1800-2023, p. 275] |
| `< <= > >=` | x when any operand bit is x. Signed operators read two's complement. | 11.4.4 [@ieee1800-2023, p. 278], 11.8.1 |
| Shifts | A shift amount with an x bit gives x in every bit. | 11.4.10 [@ieee1800-2023, p. 284] |
| `?:` | An x condition merges the two arms: a bit is defined only where both agree. | 11.4.11, Table 11-20 [@ieee1800-2023, p. 285] |
| Concatenation, replication, extension | Bits keep their value and their x. | 11.4.12 [@ieee1800-2023, p. 286], 11.6 |
| Bit and part select | A constant select keeps the bits. An x index, and every bit outside the value, read x for a four-state value and 0 for a two-state value (rule "two-state" below). | 11.5.1 [@ieee1800-2023, p. 295] |
| Two-state conversion `TwoState` | Every x or z bit of the operand reads 0 and the other bits are kept, so no bit of the result is x. On the implementation side the operand has no x and it is the identity. | 6.11.2 [@ieee1800-2023, p. 110] |
| `if` | An x condition merges the two branches like `?:`. | Checker rule; simulation is 12.4 [@ieee1800-2023, p. 315] |
| `case`, `casez`, `casex`, `case inside` | One n-way select. With a defined selector and labels the first matching item wins. An x bit of the selector, or of a label bit no wildcard covers, is an unknown 0 or 1. The result merges the items that some value of the unknown bits takes, and the default only if some value matches no label. An item hidden by an earlier label that surely matches is never taken. | Label wildcards: 1364.1 clause 5.5 [@ieee1364-1-2002, p. 13]. Simulation: 12.5 [@ieee1800-2023, p. 320], 12.5.1 (p. 322), 12.5.4 for `case inside` (p. 324) |
| `unique`, `unique0`, `priority` | Without a `default` or `else` the construct is a full case: when no item matches, every variable it assigns is x on the assigned bits. For `unique` and `unique0`, with or without a `default` or `else`, two or more matching items give the same x (rule "unique overlap" below); the `default` or `else` covers only the case of no match. `priority` takes the first matching item. A two-state variable gets 0 instead of x. This deviates from 12.4.2 and 12.5.3, which report the violation and let the simulation go on. | Checker rule; 12.4.2 and 12.5.3 [@ieee1800-2023, pp. 317, 323] |

- Two-state select: a bit or part select of a two-state value (also a read of an array of two-state elements) with an index that is x, z or outside the value reads 0 [@ieee1800-2023, clause 11.5.1, p. 295]. The mapping builds the select as for a four-state value, where such an index reads x in every bit it cannot place, and applies `TwoState` to the result, so the result is exactly 0 and never x. Where the index may be x and every row of a table could agree, the result is marked x by the index first, so that the merge of equal rows does not hide the x. The x rail of `TwoState` is the constant 0, so every x rail it feeds is 0 when the x rails it reads are.
- Unique overlap: a `unique` or `unique0` construct (`case` or `if`) in which two or more items match gives x on every bit it assigns (0 for a two-state variable, the value of the other violations), whether or not it has a `default` or `else`. The keyword states that at most one item matches, and synthesis may build a parallel select that relies on it, so gold does not pick the first match for those inputs. Constant labels give the overlap cubes as leading items of the select; other labels a test that two match signals are 1. This is an owner decision. What would change it: a design flow whose synthesis keeps the priority of overlapping `unique` items, which would make the first match the reference again.

A select with wildcard labels decides labels that cannot overlap without enumeration. A group of labels that may overlap enumerates the possibly-x selector bits it tests, at most 12; a larger group is refused with `EQV0313`.

### State

The model has one clock and one edge, or none. One step is one cycle.

- The controls of a register act in this order, highest first: asynchronous reset, the edge of a clock gate, synchronous reset, enable.
- The output of a register with an asynchronous reset is the reset value in the step where the reset is active, and the stored value is the reset value. An x reset merges the reset value with the next value (the value after data, enable, synchronous reset and gate edge are applied), not with the held value; the output is a conditional on the reset.
- A synchronous reset loads at the next step, whatever the enable.
- An x control merges the two values it chooses between, bit by bit (11.4.11, Table 11-20). It does not make every bit x.
- Free start: a register without an initial value starts at its own arbitrary 0 or 1 per bit, not x, on both sides; this is also the value of a register before its first reset acts. Gold and implementation start independently: the start of a gold register is never tied to the start of an implementation flop. The x rail of such a register is 0 in step 0. x comes only from the other sources: an x constant, an out-of-range or x index read, an undriven net, and the merge of an x condition whose x comes from those. The result: an output that reads a register before its reset or its first write, after the reset phase, is `different`, unless the paired start below gives the gold register the start of its implementation flop. This is an owner decision. Evidence: on ibex-small (the gold RTL of `ibex_top` against itself, the cover x rate with 4 rounds, seed 7), an x start leaves 386314 of 1643520 sampled target steps x (23.5%), the free start none; an output that is x is not compared, so the proof says nothing there. What would change it: a design flow that relies on simulation x pessimism for unreset state (for example a reset-less pipeline whose outputs are read before their first write by intent), which would need a per-register x start.
- Reset phase: the run holds every reset port at its active level for the first `N` steps (the knob `equiv.reset_steps`, default 1, stated by the note `APP1003` when it has its default value) and compares the outputs from step `N` on: the output bads and cover targets are masked while the phase lasts. An asynchronous reset acts in step 0; a synchronous reset loads at the edge of step 0 and is seen from step 1, so one step covers both. A reset synchroniser of `k` flops without reset needs `N = k + 1`. With `N = 0` no reset is forced and step 0 is compared. The inputs of library cells are compared in every step, the phase included: the shared cell outputs are sound only while both sides feed the cells the same values. This is an owner decision: a reset sequence is part of the interface of a design, and the free start makes every state before it arbitrary. What would change it: a design whose reset needs more than a held level (a reset sequence on other inputs), which would need a reset stimulus instead of a length.
- Paired start: the claim is that for every start of the implementation there is some start of gold with equal outputs. A gold register bit that is paired with an implementation flop bit starts at that flop's start (or its complement, for a flop read through an inverted output): both read one shared input in step 0 instead of their latch. This is the witness of "there is some start of gold"; an unpaired gold bit keeps its free start. The pairs come from the register pairing by name of the search (`regpair::register_pairs`, on a first miter), in both run modes, and only for bits whose latches both have a free start (a register with an initial value, such as a two-state register, is left unpaired); the model only checks them: a gold bit is in at most one pair (`EQV0339`; two gold bits may share one flop), and both registers have a free start (`EQV0340`). Soundness: a pair only chooses which gold start the proof uses, and every choice is a start gold may have, so `equivalent` with any pairs proves the claim, and a wrong pair can only make the proof fail, never fake one. Refutation: a trace holds one gold start (the paired one, or a free one), so it refutes the claim only after a check. The check fixes the impl starts and the inputs of the trace, leaves every free gold start free (paired ones included), and asks a SAT solver whether some gold start keeps the bit of the trace equal in every step of the trace. No such start: the bit is `different`, which refutes the claim, and the replayed trace stays the evidence. A difference that needs two bits at once (each bit alone matches some gold start, no start matches both) is not looked for and leaves the bits undecided. The free values that the blasters add on the gold side (`free<n>`, only for an `Op::Free` node, which the RTL mapping does not make) stand for any value gold may take, so the check leaves them free in every step. The free values of the implementation (an x constant or a don't care of the two-valued encoding, the undriven case of a three-state cell input) and the shared inputs (top inputs, cell outputs) are what the trace fixes. Such a start: the trace refutes its gold start (the pairing, or a free start), not the claim; the bit stays undecided with the note `EQV0016`. The result of the check is written next to the trace (`cex/b<i>.confirm`). A cover trace needs no check: it shows that gold reaches a defined value. A miter without a free gold start needs no check. This is an owner decision. What would change it: registers that no name pairs, which would need pairs from another source (simulation or structure), or a difference that shows only over more steps than the trace, which the check does not look for.
- A clock gate is a latch transparent while the clock is low, whose data is the enable, read only by `and` nodes with that clock; or the `clock_gate` operation. The latch may come from the RTL or from a library latch cell; the rule is the same. Both are open when `en | te` is 1. The gated clock has an edge in a step exactly when the gate is open in that step; nested gates need all enables. A latch in any other form is refused with `EQV0314`.
- A clock or gated clock read as data is refused with `EQV0316`; a register on another clock or edge with `EQV0317`; a clock through logic with `EQV0318`.
- The z analysis is exact for the nets of three-state drivers. When a constant with a z bit reaches logic, the top inputs and the outputs of library cells may be z (an over-approximation); the stored value of a register never is.

## Initial values and ignored constructs

The rules follow the frontend this check compares against; where they differ from IEEE 1800-2023 they are named deviations.

- The initial value of a variable that becomes a register is ignored (a deviation from 6.8 and 10.5). A four-state register has the free start of the State section, a two-state register starts at 0 (Table 6-7, p. 107); a two-state value never carries a gold x.
- A variable that nothing drives reads its initial value (6.8). A bit of a variable that no driver covers reads the same bit of the initial value. Without an initial value, a four-state variable reads x and a two-state variable 0 (Table 6-7).
- The members of an unpacked struct that have initial values (7.2.2) give the variable its value where nothing drives it; a member without one reads the default of its type. An unpacked struct is mapped only as an internal variable whose members are all two-state or all four-state (`EQV0172` for a mix); a port or a register of an unpacked struct type is `EQV0111`.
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
| `case` and `casez` on an x selector bit | The x bit is matched as a value (`===`): it matches only a label bit that is x, so with 0 and 1 labels no item matches and the default is taken (12.5, p. 321). | Merges the items some value of the bit can take. | The same reading as `if`; the default is merged only when some value matches no label. |
| `case inside` on an x selector bit | The inside operator gives x for the item, which is no match unless a wildcard of the label covers the bit (12.5.4, p. 324). | Merges the items some value of the bit can take. | The same reading as `if`. |
| `casex` on an x or z selector bit, `casez` on a z selector bit | The bit is a don't care and matches every item (12.5.1, p. 322). | An x bit of the selector is an unknown value that merges the items it can take; a z bit is refused with `EQV0311`. | The synthesised select tests the label masks only; a wildcard in the selector is a source of simulation and synthesis mismatch (1364.1 annex B.8 and B.9 [@ieee1364-1-2002, p. 98]). |
| `casez` and `casex` wildcards in a label | A z (`casez`) or x and z (`casex`) in a label is a wildcard (12.5.1, p. 322). | The same, as a constant per-label mask. | 1364.1 clause 5.5 allows x only in the case items of `casex`, and z or `?` in those of `casex` and `casez`. |
| x or z in a constant label bit of a plain `case` | Matches by case equality. | Refused with `EQV0311`. | A synthesis tool cannot realise a match against x or z. |
| z | A fourth value that operators propagate. | A drive on the nets of three-state drivers; `EQV0311` for any operator that can read it. | No z rail: a z in logic is not a synthesisable meaning. |
| `===` and `!==` | Compare x and z as values: x matches x, z matches z. | `==` and `!=`. | A run-time value is never a real x. |
| x on a clock | A possible edge. | Not representable: the clock is not data, and one clock with one edge steps the model. | One-clock mode. |
| Register not reset | Starts at x. | Free start: each side starts at its own arbitrary 0 or 1. | Hardware has no x: a flop powers up at some 0 or 1, and the two designs need not agree on it. |
| Initial value of a register | The register starts at the initial value (6.8). | Ignored: a four-state register has the free start, a two-state register starts at 0. | The frontend drops it; a netlist has no initial value. |
| Implementation x | A four-state value. | A free value. | The implementation side is two-valued. |
| x in an asynchronous reset | The output follows the simulated if. | The output is a conditional on the reset; the stored value merges the reset value with the next value. | The if rule above. |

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
| `AsyncResetOnXIgnored` | An x reset is ignored by the stored value. | `check_async_reset_x_merges` |
| `UnresetGoldStartsZero` | An unreset gold register starts at 0. | `check_unreset_gold_starts_free` |
| `UnresetGoldStartsX` | An unreset gold register starts at x. | `check_unreset_gold_starts_free` |
| `ClockGateLatchIgnored` | A gate without a latch is accepted. | `check_and_without_latch_is_refused` |
| `ResetXMakesAllX` | An x control makes every stored bit x. | `check_enable_holds` |
| `LabelXzTaintDropped` | A constant x or z label bit no wildcard covers is not refused. | `check_x_label_on_async_reset_output_is_eqv0311` |
| `UniqueViolationKeepsOld` (mapping) | A `unique` violation keeps the old value. | mapping-level: `mutation_unique_violation_keeps_old_is_caught` in `sc-equiv-rtl` |
