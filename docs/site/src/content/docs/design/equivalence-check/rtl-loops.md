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

The trip count must be a constant at mapping time.

- A variable is *known* when the loop starts if the loop reads it (condition, steps or body), the block has assigned every bit of it and its current value folds to a constant. `ExprCtx::consts` then holds its value, a read of it is that value, and an index or bound that depends only on known variables and parameters is a constant. So `y[i]` and `a[i+4]` of an unrolled loop are static selects.
- The fold copies the cone of the signal into a module of its own, bit-blasts it with the rules of the checker and evaluates it, so the value is the one the model defines for the operators. A cone over 16384 nodes, a leaf that is not a constant (an input, a signal with another driver, a tristate, an undriven net) or a z gives no constant.
- An automatic variable declared in a loop body without an initial value starts fresh in each iteration [@ieee1800-2023, clause 6.21, p. 133]: nothing is written, and a read before a write is `EQV0147`.
- In a block of nonblocking assignments no variable is known, because the block's own writes are next-state values that no read sees. The iterator of a `foreach` is still a constant.
- A write to a known variable keeps it known when the write is in straight-line code of the loop and the new value folds. The current value is then replaced by that constant, so the cone stays one operator deep. A write under an `if` or `case` that is not a constant makes the variable unknown, also for the other branches.
- An `if` whose condition folds takes its path, so a `break` or `continue` behind it is known at mapping time. A jump under a condition that is not a constant, and any jump inside a `case`, is `EQV0153`. A loop condition or `repeat` count that does not fold is `EQV0123`.

## The cap

A block unrolls at most 65536 iterations in total, the iterations of nested loops included (`MapOptions::unroll_cap`, passed through `map::map_with`; `map::map` uses the default). One more iteration is `EQV0127`, and the message names the cap and the line. A `repeat` whose count is above the room that is left is refused before its first iteration, with the count in the message.

| Setting | Value | Evidence |
|---|---|---|
| `MapOptions::unroll_cap` | 65536 | The same quantity as `frontend.unroll_limit` (default 65536, proposed): loop iterations of one procedure. The corpus peak is 61 iterations (Ibex) and 4 (sv-tests `foreach-synth`). The cap only stops a loop that does not end (`while (1)`) or a count that does not fit memory. |

## Cost

For `n` iterations of a body that writes variables of `W` bits:

- An iteration costs its body plus one fold of each known variable it writes: $O(w)$ AIG nodes for an increment of `w` bits, $O(w^2)$ for a multiplier. A known value is replaced by a constant after each write, so the cone of a fold is one operator deep.
- A partial write to a `W`-bit variable costs $O(W)$, so a loop that writes one bit per iteration costs $O(n \cdot W)$ for that variable, $O(W^2)$ when `n` is close to `W`.
- When a loop starts, the mapping tries to fold every variable the loop reads that the block has assigned, data variables included. A fold stops at the first leaf that is not a constant or after 16384 nodes. The attempt repeats at each entry of an inner loop, so an inner loop in `m` outer iterations costs up to `m` attempts of that size for each such variable.
- A call that slang evaluated (`$clog2(N)` of a parameter) is a constant in such an expression. The control variable of a `for` header is known by its own init, condition and step (IEEE 1800-2023 12.7.1), at any depth of branches around the loop. `EQV0123` names file, line and column of the condition.
- A `const_of` on an expression of known variables maps it and folds the cone. When the fold fails, the mapped nodes stay in the module unread: dead nodes, at most one copy of the expression for each call.
- The statement nesting limit (`EQV0152`) counts nesting, not iterations.

## Codes

| Code | Raised when |
|---|---|
| `EQV0123` | a loop condition or `repeat` count is not a constant |
| `EQV0153` | a `break` or `continue` is under a condition that is not a constant |
| `EQV0127` | the block unrolls more iterations than the cap |
| `EQV0101` | a jump outside a loop, an increment in a nonblocking block |

## Tests

`crates/sc-equiv-rtl/tests/it/map_loop.rs` maps the recorded `tests/ast/loop_*.json` (from `tests/rtl/loop_*.sv`) and evaluates the model on test vectors. The negative control `off_by_one_bound_differs` shows that a loop with one iteration less gives a different output.
