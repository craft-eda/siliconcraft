---
title: SDC reader
---

## Decision

The SDC reader has no Tcl interpreter. A scanner finds the commands, words and brackets; an evaluator turns each command into a name and a list of evaluated words. The subset is: words in braces (literal), quotes and bare words (with `$name`, `${name}` and bracket substitution), `set name value`, and brackets that hold one object query (`get_ports`, `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, `all_outputs`, `all_registers`) or one numeric `expr`. Anything else is an error with a span, and evaluation goes on at the next command, so one run reports every problem. After a scanner error the reader resumes at the next newline or `;`.

A query is kept as one unresolved `Query`, also when a variable holds it: each use of the variable copies that one query, never the objects it names. `expr` reads numbers, `$name` numbers, unary and binary `+ - * /` and parentheses. Every intermediate and final value must be finite; `-0` is written `0`. The result is the shortest text that reads back as the same `f64`, with an exponent when that is shorter.

Limits:

- Brackets, braces, parentheses and unary signs nest at most 64 deep (`MAX_DEPTH`).
- A list has at most 1048576 elements.
- A file copies at most 64 MiB (`1 << 26` bytes) out of variables in total. Each use of a variable counts its text (a query counts its patterns and a fixed price). Literal text is not counted, because the file size already bounds it. Without this limit, `set a "$a$a"` repeated 40 times would need terabytes. When the budget is spent the run stops with `SDC0009`.
- A variable read by `expr` as a number is at most 64 bytes long, and is counted at each use.
- The input is at most `u32::MAX` bytes and valid UTF-8.

## Evidence

- Platform spec 5: "SDC is parsed as data, with no Tcl interpreter"; bracket substitution only for object queries.
- The budget is a cap on memory per file, chosen far above real constraint files (they hold kilobytes to a few megabytes of text) and far below what a hostile file could force; the tests run a doubling file and a repeated large variable against it, and a 70 MiB file of literal text with no variable against the other side.

## Revisit when

- Issue #141 widens the grammar (`foreach`, `if`, filters, environment access, `source`): the budget and nesting limits then need a limit on loop work too.
- Real constraint files need more than 64 MiB of variable text.
