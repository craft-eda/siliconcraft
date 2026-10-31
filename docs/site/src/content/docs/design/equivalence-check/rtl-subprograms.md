---
title: RTL mapping of functions and tasks
description: How the equivalence check inlines functions and tasks on the gold side, and what it refuses.
---

`map::subprog` inlines each call of a function or task, from a module or a package, into the statement lowering of `proc_comb` (`lower_stmts`). A subroutine declaration maps to nothing; the call maps its body once more, on state of its own [@ieee1800-2023, clause 13].

## Rules

- Arguments are variables of the call. An `input` argument starts with the value of its actual, an `inout` argument too, and an `output` argument starts unassigned. `output` and `inout` arguments are copied to their actuals when the call returns, through the conversion slang wrote around the empty argument [@ieee1800-2023, clause 13.5]. A task call is a statement; a function call is an expression and may have `input` arguments only.
- The value of a function is the value of its result variable at the end. `return expr` and an assignment to the name of the function both write it [@ieee1800-2023, clause 13.4.1].
- An automatic variable and its initial value belong to one call [@ieee1800-2023, clause 6.21, p. 133]. A static variable is one variable of the subroutine that keeps its value between calls [@ieee1800-2023, clause 13.3.1, p. 339]. A call is inlined with fresh variables when that is the same: on every path each static variable is written before it is read, the result and the `output` arguments are assigned on every path, and no static variable has an initial value. Calls from `assign`, `always_comb` and `always_ff` are then the same, and a static variable written in a call from `always_ff` is a temporary of the block, not a register. Any other static variable is state and the call is `EQV0124`.
- `return` leaves the subroutine. Under constant conditions it is a jump known at mapping time and a loop ends at it. Under a condition that is not a constant, the statements after it run under the condition that no `return` has run on the path, and a variable they change joins with its value before. A `break` or `continue` inside such a region is `EQV0153`. With an x condition the result of a function with an early return and no `else` is x.
- A call writes its own variables only. A write to a variable of the module, a `ref` argument, an `output` argument of a function inside an expression, a static initial value and a task that waits for an event or time are `EQV0124`.
- Reads of module variables inside a function see the value the calling block has given them at the call, like any read of the block.
- A recursive subroutine is inlined as far as constants decide the condition that ends the recursion: the arguments of a call that are constants are known values in the callee, so an `if` on them folds. At most 32 calls are open at a time. One more is `EQV0180` when the callee is one of the open calls and `EQV0181` otherwise.
- `$clog2` of an argument of a function is computed at a call whose actual is a constant (a literal, a parameter, a known variable of an unrolled loop); otherwise it is `EQV0157`.

## Cost

A call costs its body, like any block, plus one signal for each variable of the subroutine. The recursion depth of the mapping is the call depth (at most 32) times the statement nesting (at most 256), independent of the design size. A `return` under a condition that is not a constant adds one multiplexer for each variable the guarded statements change, and one test of the flag for each statement. A test maps 30 nested calls on a stack of 2 MiB.

## Codes

| Code | Raised when |
|---|---|
| `EQV0124` | a call writes a variable outside its own, has a `ref` argument, an output argument in an expression, keeps static state, or waits |
| `EQV0180` | a recursion is not ended by constants within 32 nested calls |
| `EQV0181` | different subroutines call each other more than 32 deep |
| `EQV0157` | `$clog2` of a function argument that is not a constant at the call |

## Tests

`crates/sc-equiv-rtl/tests/map_subprog.rs` maps the recorded `tests/ast/subprog_*.json` (from `tests/rtl/subprog_*.sv`) and evaluates the model on test vectors, for functions, tasks, static and automatic variables, package functions, `return`, `inside` and string literals.
