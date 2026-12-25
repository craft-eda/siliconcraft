---
title: RTL mapping of loops
description: How the equivalence check unrolls loops of procedural code on the gold side, and what it refuses.
---

`map::proc_loop` lowers `for`, `while`, `do ... while`, `repeat`, `foreach` over a packed or unpacked array, `break` and `continue`, and the statements `i++`, `++i`, `i--` and `--i`. The loops belong to the statement lowering of `proc_comb` (`lower_stmts`): an iteration is the body lowered once more, in program order, through the same current-value view as the statements around it.

## Rules

- `for` runs its initial assignments, tests the condition, runs the body and the steps, and tests again. A condition that is x or z counts as false [@ieee1800-2023, clause 12.7.1, p. 330]. `while` tests first and `do ... while` after the body [@ieee1800-2023, clauses 12.7.4 and 12.7.5, p. 333]. `repeat` evaluates its count once; a count that is negative, x or z runs nothing [@ieee1800-2023, clause 12.7.2, p. 331].
- `for (int i = 0; ...)`: the loop variable is a block-local automatic variable that the loop initialises. The mapping writes it as `i = 0` right before the loop. An initial value on any other block-local variable is still refused.
- `foreach` over a packed array runs one nested loop for each named loop variable, the first outermost, each from the left bound of its dimension to the right bound, so `[5:1]` counts 5 down to 1. A variable that is left out is not iterated [@ieee1800-2023, clause 12.7.3, pp. 331 and 332]. `foreach` over a fixed-size unpacked array is the same loop, with the ranges of its dimensions.
- `break` leaves the whole loop (all dimensions of a `foreach`) and `continue` goes to the steps [@ieee1800-2023, clause 12.8, p. 334].
- `i++` and its relatives are the blocking assignments `i = i + 1` and `i = i - 1` in the width of the operand [@ieee1800-2023, clause 11.4.2, p. 275]. Compound assignments (`+=`) are the assignment rules of `proc_comb`. In a block of nonblocking assignments they are `EQV0101`, as every blocking assignment is there.

## Constant control

The most iterations a loop can run must be a constant at mapping time. The condition itself may read a signal (next section).

- A variable is *known* when the loop starts if the loop reads it (condition, steps or body), every bit of it has a value on every path and that value folds to a constant. `ExprCtx::consts` then holds its value, a read of it is that value, and an index or bound that depends only on known variables and parameters is a constant. So `y[i]` and `a[i+4]` of an unrolled loop are static selects.
- The fold copies the cone of the signal into a module of its own, bit-blasts it with the rules of the checker and evaluates it, so the value is the one the model defines for the operators. A cone over 16384 nodes, a leaf that is not a constant (an input, a signal with another driver, a tristate, an undriven net) or a z gives no constant.
- An automatic variable declared in a loop body without an initial value starts fresh in each iteration [@ieee1800-2023, clause 6.21, p. 133]: nothing is written, and a read before a write sees the default of its type (Table 6-7).
- In a block of nonblocking assignments no variable is known, because the block's own writes are next-state values that no read sees. The iterator of a `foreach` is still a constant.
- A write to a known variable keeps it known when the write is in straight-line code of the loop and the new value folds. The current value is then replaced by that constant, so the cone stays one operator deep. A write under an `if` or `case` that is not a constant makes the variable unknown, also for the other branches.
- An `if` or `case` whose condition folds takes its path, so a `break` or `continue` behind it is known at mapping time. A `repeat` count that does not fold is `EQV0123`.

## Conditions that read a signal

A condition that does not fold ends the loop on the paths where it is false [@ieee1800-2023, clause 12.7.1, p. 330]. It is mapped as `if (!condition) break;` in front of the iteration, with the flags of the next section. An x condition merges the paths, as an `if` on x does; a simulator counts it as false and leaves the loop.

- The bound is the first iteration whose condition is true for no value of what it reads. The nodes of the condition are evaluated on three values (0, 1, any value): a signal is "any value", its width and the constants count. So `i <= n` with an `n` of 3 bits ends at `i = 8`, and `i >= 0 && done == 0` at `i = -1`. "Never true" agrees with both readings of an x in a signal: the condition is 0 for each 0 or 1 the x may stand for, and a simulator leaves the loop. A condition that only an x of a constant makes x ends the loop as in a simulator.
- The condition must read a variable that is known, or no iteration differs from the one before: any other condition is `EQV0123` (a loop that starts at a signal, a control variable that a condition writes).
- A loop whose bound does not show within 4096 iterations is `EQV0127` (`i < n` with an `n` of 32 bits). 4096 is far above the vectors and tables that such loops walk in the corpus (at most 64 elements).
- An iteration past the end of a vector is mapped too. Its write is outside the vector and writes nothing [@ieee1800-2023, clause 11.5.1, p. 296], also when the condition is x.
- The body and the steps of an iteration run on the paths that have neither left the loop nor returned from the subroutine.

## Jumps under a signal

`break` jumps out of the loop and `continue` "jumps to the end of the loop and executes the loop control if present" [@ieee1800-2023, clause 12.8, p. 334]. A jump under an `if` or `case` arm whose condition is not a constant is a guarded unroll within the same bound: the trip count is the one of the path on which no such jump ran.

- Each loop has two one-bit four-state flags, state of the unrolled body like a variable: `stop` (a jump ran in this iteration) and `brk` (a break ran in this loop). A jump sets them to 1 on its path, and the joins of `if` and `case` join them like any variable (a `unique` or `priority` construct without a match writes them x, as it writes every variable it assigns: an unknown 0 or 1 of the flag).
- While `stop` is not the constant 0, the rest of the statement list, the body of each later iteration and the steps of a `for` run as `if (!stop) ...`: every variable they change joins with its value before by the `if` rule of the [semantics page](/design/equivalence-check/semantics/), a two-state variable through the conversion to two-state when the guard may be x. On the paths the guard skips `stop` is 1 and `brk` keeps its value, so the flags join by `or` (with the guard for `brk` once a `continue`, or a `unique` or `priority` construct without a match, may have stopped a path without a break): exact for each path, so a later jump of every path that runs makes `stop` 1 even where the earlier flag is x.
- At the end of the body `stop = brk`: the paths of a `continue` go on at the steps. The loop ends at its bound, or when every path broke: a break with no condition between it and the body while no path has stopped without a break, or `brk` 1 on every arm of its joins.
- A break under an x condition makes the guard x: the later statements and iterations merge with the values before them, and a variable after the loop is x where the paths disagree. This is the `if` rule applied to the guard, with the flags joined by `or`; the merge is per guarded unit, not of the final values of each path, so it can hold more x than the paths do (`y = 01` at the break of `i = 0` and `11` at `i = 1` gives `xx`, not `x1`).
- The known variables keep the value of the paths that have not jumped (the unroll follows them), while the current value holds the merge of all paths, which reads after the loop see: `for (i = 0; i < 4; i++) if (m[i]) break;` leaves `i` a select of the constants 0 to 4. A write to a known variable inside a guard makes it unknown when a stopped path comes back to read it: after a `continue` of its loop, inside a loop nested in its loop, or when no loop made it known. A bound that then reads it is `EQV0123`.
- A guard of the later statements of a subroutine after a `return` (rtl-subprograms) is a frame of its own: a loop variable written after it is unknown, and a return under an x condition after a jump under a signal is `EQV0182` when its form needs the fallback.

## The cap

A block unrolls at most 65536 iterations in total, the iterations of nested loops included (`MapOptions::unroll_cap`, passed through `map::map_with`; `map::map` uses the default). One more iteration is `EQV0127`, and the message names the cap and the line. A `repeat` whose count is above the room that is left is refused before its first iteration, with the count in the message.

| Setting | Value | Evidence |
|---|---|---|
| `RUNTIME_CAP` | 4096 | Iterations of one loop that start while its condition is a signal. Each costs one multiplexer for each variable of the body, so the cap bounds the model of a loop that is refused in the end. |
| `MapOptions::unroll_cap` | 65536 | The same quantity as `frontend.unroll_limit` (default 65536, proposed): loop iterations of one procedure. The corpus peak is 61 iterations (Ibex) and 4 (sv-tests `foreach-synth`). The cap only stops a loop that does not end (`while (1)`) or a count that does not fit memory. |

## Cost

For `n` iterations of a body that writes variables of `W` bits:

- An iteration costs its body plus one fold of each known variable it writes: $O(w)$ AIG nodes for an increment of `w` bits, $O(w^2)$ for a multiplier. A known value is replaced by a constant after each write, so the cone of a fold is one operator deep.
- A partial write to a `W`-bit variable costs $O(W)$, so a loop that writes one bit per iteration costs $O(n \cdot W)$ for that variable, $O(W^2)$ when `n` is close to `W`. That is the cost of the mapping only: the finished model keeps the bits that the writes make ([Combinational procedural blocks](/design/equivalence-check/rtl-mapping/#combinational-procedural-blocks), `map::compact`).
- When a loop starts, the mapping tries to fold every variable the loop reads that the block has assigned, data variables included. A fold stops at the first leaf that is not a constant or after 16384 nodes. The attempt repeats at each entry of an inner loop, so an inner loop in `m` outer iterations costs up to `m` attempts of that size for each such variable.
- A call that slang evaluated (`$clog2(N)` of a parameter) is a constant in such an expression. The control variable of a `for` header is known by its own init, condition and step (IEEE 1800-2023 12.7.1), at any depth of branches around the loop. `EQV0123` names file, line and column of the condition.
- A `const_of` on an expression of known variables maps it and folds the cone. When the fold fails, the mapped nodes stay in the module unread: dead nodes, at most one copy of the expression for each call.
- The statement nesting limit (`EQV0152`) counts nesting, not iterations.
- A condition that reads a signal costs its cone once more for each iteration, for the three-valued evaluation, and the guard of a jump under a signal.
- A jump under a signal costs one `LogNot` for each guard and one multiplexer for each variable a guarded unit changes, as an `if` does. Guards nest by the jumps of one statement list (they count against `EQV0152`), not by the iterations. A loop without such a jump pays one compare of the flag for each statement.

## Codes

| Code | Raised when |
|---|---|
| `EQV0123` | a loop condition is not a constant and reads no known variable, or a `repeat` count is not a constant |
| `EQV0127` | the block unrolls more iterations than the cap, or a loop on a signal shows no bound within 4096 iterations |
| `EQV0101` | a jump outside a loop, an increment in a nonblocking block |

## Tests

`crates/sc-equiv-rtl/tests/it/map_loop.rs` maps the recorded `tests/ast/loop_*.json` (from `tests/rtl/loop_*.sv`) and evaluates the model on test vectors. The negative control `off_by_one_bound_differs` shows that a loop with one iteration less gives a different output. The jumps under a signal are checked on every input of `loop_dyn_*` (break, continue, nested arms with the loop variable read after the loop, `while`, `do ... while`, `repeat`, a `foreach` of two dimensions, nested and sequential loops, `case` arms, a clocked block) and on x inputs (`loop_dyn_x`); the mapping mutation `JumpOnXNotTaken` (the guarded statements run as if no jump ran) must fail `mutation_jump_on_x_not_taken_is_caught`. The conditions that read a signal (`loop_rt`) are compared with a table on which two simulators, Verilator 5.048 and Icarus Verilog 13.0, agree. The writes past the end of a vector (`loop_rt_past`) are checked by hand, because Verilator writes a wrapped position there.
