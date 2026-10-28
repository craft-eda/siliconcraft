---
title: SDC reader
---

## Decision

SDC is Tcl syntax [@sdc22, p. 7], not full Tcl. The SDC reader has no Tcl interpreter. A scanner finds the commands, words and brackets; an evaluator turns each command into a name and a list of evaluated words. The subset is: words in braces (literal), quotes and bare words (with `$name`, `${name}` and bracket substitution), `set name value`, and brackets that hold one object query (`get_ports`, `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, `all_outputs`, `all_registers`), one `list` or one numeric `expr`. Anything else is an error with a span, and evaluation goes on at the next command, so one run reports every problem. After a scanner error the reader resumes at the next newline or `;`.

`list a b ...` gives the same value as the braced list with those elements: an element with white space, a leading brace or quote, or no text is written in braces, and an element with an unbalanced brace or a backslash is `SDC0002`, because Tcl escapes it and the list splitter reads no escapes. Queries in a `list` stay queries in order; text and queries cannot be mixed. A `list` as a command is `SDC0002`, like `expr`.

A query is kept as one unresolved `Query`, also when a variable holds it: each use of the variable copies that one query, never the objects it names. `expr` reads numbers, `$name` numbers, unary and binary `+ - * /` and parentheses. Every intermediate and final value must be finite; `-0` is written `0`. The result is the shortest text that reads back as the same `f64`, with an exponent when that is shorter.

Tcl that looks like the subset must not give a different value from Tcl. `/` on two integer words (digits only, no `.` and no exponent) whose quotient is not whole is `SDC0008`, because Tcl would truncate and a float result would be silent; `10.0/4` is the way to write it. A variable with a namespace (`$::x`, `$ns::x`, `${::x}`) is `SDC0002` (#141). The escapes `\a`, `\b`, `\f`, `\v`, `\x`, `\u`, `\U` and octal digits are `SDC0001`, because Tcl turns them into other characters; `\n`, `\t`, `\r` and a backslash before another character are read.

Hierarchy. SDC makes the current instance the reference point of every object name and lets a file change the separator of hierarchy levels ([@sdc22, p. 12]; the commands are in [@sdc22, Table 3, p. 15]). The constraint model holds neither: it keeps names as text in which `/` splits levels. The reader therefore rewrites each name to that form when it reads it, with the instance and separator in force at that place, and rejects what it cannot rewrite. It never reads such a name as a top level one.

- `current_instance [instance]` sets the instance. A name is relative to the instance in force, a `get_cells` query with one name and no flags is already relative and so is absolute afterwards, and no argument returns to the top. A name with a wildcard, an empty level, `.` or `..` is `SDC0005`, and a list of more than one element is `SDC0014`.
- Below the top, a `get_cells`, `get_pins` or `get_nets` query without `-regexp`, `-nocase` and `-hierarchical` gets the instance path in front of each pattern. Everything else is `SDC0016`: `get_ports`, `get_clocks`, `all_inputs`, `all_outputs`, `all_registers`, `current_design`, the three flags, a pattern that begins with the separator, and a bare name, because a bare name has no kind until a command reads it (clock names count as bare names). A query that a variable holds keeps the instance it was made in; the text of a variable is a plain string and resolves where it is used.
- `set_hierarchy_separator separator` takes one of `/ @ ^ # . |` [@sdc22, p. 12], anything else is `SDC0005`. `-hsc separator` on `get_pins`, `get_nets` and `all_registers` ([@sdc22, Table 4, pp. 16 and 17]) sets it for one query. The patterns of `get_cells`, `get_pins` and `get_nets` written with another separator are rewritten to `/`. Everything that could be misread is `SDC0017`, because the reader cannot tell a level boundary from part of a name: a pattern with a `/` or a backslash, a `-regexp` pattern, a port or clock name with `/`, a backslash or the separator, and any bare name with one of them (a bare name may be a port or a clock, so it is never rewritten).
- The instance path counts against the copy budget at each change and each use, with a fixed cost per level, so a long path repeated in many queries stops with `SDC0009`; messages show at most 60 bytes of it. `-hsc` twice is `SDC0014`.

Coverage. The construct table has a row for every command and argument of the SDC application note [@sdc22]: the commands of Tables 1 to 3 ([@sdc22, pp. 9 to 12 and 15]) and the arguments the SDC Syntax appendix lists ([@sdc22, Tables 4 to 7, pp. 16 to 28]). `data/sdc-inventory.tsv` lists them with their page and the test `keywords` and `cargo xtask coverage` check it against the table both ways. A few rows are not in the note and are `extra` entries with a reason: `-comment` on commands that do not list it, `-hierarchical` on `get_ports` and `get_clocks`, `-quiet` on queries, the design name of `current_design`, and the Tcl commands `foreach`, `proc` and `source`.

Unsupported commands follow one rule, by what skipping them does to the results. A gap that can make timing optimistic or let a timing violation go unreported is an error: `set_clock_gating_check`, `set_min_delay`, `set_timing_derate`, `set_max_time_borrow`, `set_disable_timing` (the timer could break a loop in another place and lose a path), the wire load, drive and fanout commands, and Tcl control flow. A gap that the timing spec accepts, that an issue tracks and that can leave timing optimistic or a check undone is skipped with a warning (`SDC0015`) that names the issue: `set_clock_transition` (#150), `set_propagated_clock` (#121), `set_ideal_network`, `set_ideal_latency` and `set_ideal_transition` (#130), `set_min_pulse_width` and `set_data_check` (#124). A gap that changes no timing result, only adds pessimism, or concerns a limit that is not a timing check (design rule limits, area, power, power intent, path groups, case analysis, comments) is ignored with a note (`SDC0003`). In the construct table the warning rows are `Support::Warned`, and the coverage page counts them in their own column. The options of a skipped or refused command carry its class and note.

Limits:

- Brackets, braces, parentheses and unary signs nest at most 64 deep (`MAX_DEPTH`).
- A list has at most 1048576 elements.
- A file copies at most 64 MiB (`1 << 26` bytes) out of variables in total. Each use of a variable counts its text (a query counts its patterns and a fixed price). Literal text is not counted, because the file size already bounds it. Without this limit, `set a "$a$a"` repeated 40 times would need terabytes. When the budget is spent the run stops with `SDC0009`.
- A variable read by `expr` as a number is at most 64 bytes long, and is counted at each use.
- The input is at most `u32::MAX` bytes and valid UTF-8.

## Evidence

- Platform spec 5: "SDC is parsed as data, with no Tcl interpreter"; bracket substitution only for object queries.
- SDC application note [@sdc22]: the Tcl syntax rule (p. 7), the current instance and separators (p. 12), Table 3 with `list`, `current_instance` and `set_hierarchy_separator` (p. 15), `-hsc` (Table 4, pp. 16 and 17).
- The budget is a cap on memory per file, chosen far above real constraint files (they hold kilobytes to a few megabytes of text) and far below what a hostile file could force; the tests run a doubling file and a repeated large variable against it, and a 70 MiB file of literal text with no variable against the other side.

## Revisit when

- A command with a `Warned` row gets support: its row becomes `Supported`.
- Issue #141 widens the grammar (`foreach`, `if`, filters, environment access, `source`): the budget and nesting limits then need a limit on loop work too.
- Real constraint files need more than 64 MiB of variable text.
