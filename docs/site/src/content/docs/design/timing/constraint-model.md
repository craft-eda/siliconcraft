---
title: Constraint model
---

## Decision

A design holds its timing constraints as typed data: `Design::constraints: Arc<Constraints>`. `Constraints` has the list of constraint file names and the list of `Constraint` values. Each `Constraint` has the file index, a byte span in that file and one `Cmd`. Commands stay in file order, files in the order they were added.

`Cmd` has one variant per supported command (clocks, generated clocks, clock latency, uncertainty and groups, I/O delays, load, driving cell, input transition, false and multicycle paths, max delay, units, current design). Object arguments are not resolved: an `ObjSpec` is either a `Query` (`get_ports`, `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, `all_outputs`, `all_registers` with their flags) or a bare name. The timing step resolves them against the design with the rules of the command.

Numbers are stored in the units of the file. A `SetUnits` command records what the file declared, and the timing step converts. Every `f64` must be finite and is stored with positive zero: `Txn::add_constraints` turns `-0.0` into `0.0`. `SetMulticyclePath::sh` is `None` when the command had neither `-setup` nor `-hold`; the timing step applies the default of the command and reports it. A clock reference such as `-master_clock` is an `ObjSpec`, so a clock query fits.

`Txn::add_constraints(file, cmds)` appends the file name, sets `Constraint::file` of each command to its index, returns the index and logs `Op::AddConstraints`. Undo removes both. The call sets `Dirty::constraints`. It gives `DB0014` ("constraint not allowed", `DbError::BadConstraint`, message names the rule) for a number that is not finite, a source span (the command's or a nested one) that ends before it starts, and for more files or commands than a 32-bit index counts. The first two carry a span location. Compaction keeps the constraints unchanged: they hold no object IDs. `Design::content_eq` compares them with `==`.

The checkpoint has one section, `constraints.bytes`: a format byte (1), then the postcard encoding of `Constraints`. The reader (all `DB0106`, naming the section) rejects an unknown format byte, bytes that do not decode, bytes that are not canonical (encoding the decoded value must give the same bytes, as the `.sclib` reader does), a non-finite number, negative zero, a span that ends before it starts and a file index outside `files`. Golden tests pin the bytes of a two-command sample and of one command of every kind, so a dependency update cannot change checkpoints unnoticed, and the format byte lets a later layout change be told from old data. Decoded memory can be up to about 40 times the input when it holds many empty lists (`size_of::<Constraint>()` is 208 bytes, measured with a test build, against about 5 encoded bytes for a command with empty lists); it is bounded by the section size, and no count read from the bytes sizes an allocation.

## Evidence

- Order matters in SDC: a `create_clock -add` or `set_input_delay -add_delay` adds to the earlier commands, and without the flag it replaces them. A set of commands in file order keeps that meaning; a table keyed by object would lose it.
- Queries cannot be resolved when the file is read: a clock may be defined by a later command, and a name may mean a port, a pin or a net by the command (timing specs 2 and 6).
- postcard is the encoding of the compiled library body, with a pinned version and golden tests, so the checkpoint uses the same tool for a nested structure of enums.

## Revisit when

- Multi-mode constraints land (M5): a design then holds one `Constraints` per mode.
- A constraint set grows to millions of commands: one section chunks by row, and a single byte section is read whole.
- The timer defines I/O delays without a clock: the SDC reader gives `SDC0010` for `set_input_delay` and `set_output_delay` without `-clock`, so `SetIoDelay::clock` is always set by the reader until then.
