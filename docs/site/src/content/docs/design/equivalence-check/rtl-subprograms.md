---
title: RTL mapping of functions and tasks
description: How the equivalence check inlines functions and tasks on the gold side, and what it refuses.
---

`map::subprog` inlines each call of a function or task, from a module or a package, into the statement lowering of `proc_comb` (`lower_stmts`). A subroutine declaration maps to nothing; the call maps its body once more, on state of its own [@ieee1800-2023, clause 13].

## Rules

- Arguments are variables of the call. An `input` argument starts with the value of its actual, an `inout` argument too, and an `output` argument starts unassigned. `output` and `inout` arguments are copied to their actuals when the call returns, through the conversion slang wrote around the empty argument [@ieee1800-2023, clause 13.5]. A task call is a statement; a function call is an expression and may have `input` arguments only.
- The value of a function is the value of its result variable at the end. `return expr` and an assignment to the name of the function both write it [@ieee1800-2023, clause 13.4.1].
- An automatic variable and its initial value belong to one call [@ieee1800-2023, clause 6.21, p. 133]. A static variable is one variable of the subroutine that keeps its value between calls [@ieee1800-2023, clause 13.3.1, p. 339]; the result of a static function is static. A call is inlined with fresh variables when that is the same: on every path each static variable is written before it is read, the result and the `output` arguments are assigned on every path, and no static variable has an initial value. A recursive call of a static subroutine is `EQV0124`, because the calls would share the variables. Calls from `assign`, `always_comb` and `always_ff` are then the same, and a static variable written in a call from `always_ff` is a temporary of the block, not a register. Any other static variable is state and the call is `EQV0124`.
- `return` leaves the subroutine. Under constant conditions it is a jump known at mapping time and a loop ends at it. In an `if` chain where the arms that return are all but one, the statements after the chain are lowered inside the arm that goes on (a frame that stays open to the end of the enclosing scope); when the scope ends, that frame joins with the arms that returned, once. The value for an x condition is therefore the merge of the paths, as for a statement list written with `else`. The merge holds also for a two-state result or `output`/`inout` argument: the condition that may be x merges the values of the paths, and the x stays (rule "Two-state merge" of the model semantics). This holds in loops: `for (...) if (v[i]) return i; return 0;` is a chain of such `if`s. A `case` whose selector or a label may be x takes the statements after it into each arm that can go on: every item, the `default`, and the case that no item matches when there is no `default` and no `unique`, `unique0` or `priority` (IEEE 1800-2023 12.5, 13.4.1). A block that holds a `return` is opened in place so that a `case` at its end takes them as well, which covers nested cases whose items return. The arms join by the rules of the selector, so the value for an x selector is the merge of the paths, also for a two-state result. The statements are lowered once more for each arm that goes on, up to 4096 statements for a body. Other forms (a return in several arms of an `if` that go on, a nested block that goes on only partly under an `if`, or a `case` past that budget) lower the later statements under the condition that no `return` has run; that is exact for conditions that are provably free of x and `EQV0182` for the others. A `break` or `continue` under a condition that is not a constant runs the later statements under the guard of its loop ([loops](/design/equivalence-check/rtl-loops/)).
- `output` arguments of a task are copied out as blocking writes, also in a clocked block.
- A call that is a statement may write variables of the module [@ieee1800-2023, clauses 13.3 and 13.4.1]. The statements of the body act on them in order, as if they stood at the call: the body starts from the state that the block has given the variables (values, bits written, bits assigned on every path) and the block goes on from the state after it. So a bit that the call assigns on some paths only is a latch (`EQV0122`) unless the block has assigned it before, and a read in front of the first assignment is `EQV0147`. A call in an expression, where the order of the operands would decide, may not write them, and neither may a call in a block with nonblocking assignments, where the kind of the write is not followed into the body: both are `EQV0124`. An `output` argument whose index reads a variable that the call writes is `EQV0101`.
- A `ref` argument, an `output` argument of a function inside an expression, a static initial value and a task that waits for an event or time are `EQV0124`.
- Reads of module variables inside a function see the value the calling block has given them at the call, like any read of the block.
- A recursive subroutine is inlined as far as constants decide the condition that ends the recursion: the arguments of a call that are constants are known values in the callee, so an `if` on them folds. At most 32 calls are open at a time. One more is `EQV0180` when the callee is one of the open calls and `EQV0181` otherwise. One outermost call, with the calls in its body, inlines at most 65536 bodies, the calls in its arguments included (`EQV0183`); `fib(30)` stays under the depth cap and is refused by this budget.
- `$clog2` of an argument of a function is computed at a call whose actual is a constant (a literal, a parameter, a known variable of an unrolled loop); otherwise it is `EQV0157`.

## Cost

A call costs its body, like any block, plus one signal for each variable of the subroutine. The recursion depth of the mapping is the call depth (at most 32) times the statement nesting (at most 256), independent of the design size; a test maps 30 nested calls on a stack of 2 MiB. A `return` in an `if` chain costs one multiplexer for each variable the arms and the rest of the body change, once at the join; the rest of the body is lowered once, not once per arm. The fallback for the other forms adds one multiplexer for each variable the guarded statements change and one test of the flag for each statement.

## Codes

| Code | Raised when |
|---|---|
| `EQV0124` | a call in an expression or beside nonblocking assignments writes a variable outside its own, a call has a `ref` argument, an output argument in an expression, keeps static state, or waits |
| `EQV0180` | a recursion is deeper than 32 nested calls |
| `EQV0181` | different subroutines call each other more than 32 deep |
| `EQV0182` | statements follow a return under a condition that may be x, in a form that cannot be lowered inside the arm that goes on (the message names file, line and column) |
| `EQV0183` | one call inlines more than 65536 subroutine bodies |
| `EQV0157` | `$clog2` of a function argument that is not a constant at the call |

## Tests

`crates/sc-equiv-rtl/tests/it/map_subprog.rs` maps the recorded `tests/ast/subprog_*.json` (from `tests/rtl/subprog_*.sv`) and evaluates the model on test vectors, for functions, tasks, static and automatic variables, package functions, `return`, `inside` and string literals.
