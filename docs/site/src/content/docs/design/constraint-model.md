---
title: Constraint model
---

## Decision

A design holds its timing constraints as typed data: `Design::constraints: Arc<Constraints>`. `Constraints` has the list of constraint file names and the list of `Constraint` values. Each `Constraint` has the file index, a byte span in that file and one `Cmd`. Commands stay in file order, files in the order they were added.

`Cmd` has one variant per supported command (clocks, generated clocks, clock latency, uncertainty and groups, I/O delays, load, driving cell, input transition, false and multicycle paths, max delay, units, current design). Object arguments are not resolved: an `ObjSpec` is either a `Query` (`get_ports`, `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, `all_outputs`, `all_registers` with their flags) or a bare name. The timing step resolves them against the design with the rules of the command.

Numbers are stored in the units of the file. A `SetUnits` command records what the file declared, and the timing step converts. Every `f64` must be finite: `Txn::add_constraints` returns `DB0014` otherwise, and the checkpoint reader reports a non-finite number as `DB0106`.

`Txn::add_constraints(file, cmds)` appends the file name, sets `Constraint::file` of each command to its index, returns the index and logs `Op::AddConstraints`. Undo removes both. The call sets `Dirty::constraints`. Compaction keeps the constraints unchanged: they hold no object IDs. `Design::content_eq` compares them with `==`.

The checkpoint has one section, `constraints.bytes`: the postcard encoding of `Constraints`. The reader decodes it, rejects bytes after the value, rejects a non-finite number and rejects a file index outside `files` (`DB0106`, naming the section). A golden test pins the bytes of a sample, so a dependency update cannot change checkpoints unnoticed.

## Evidence

- Order matters in SDC: a `create_clock -add` or `set_input_delay -add_delay` adds to the earlier commands, and without the flag it replaces them. A set of commands in file order keeps that meaning; a table keyed by object would lose it.
- Queries cannot be resolved when the file is read: a clock may be defined by a later command, and a name may mean a port, a pin or a net by the command (timing specs 2 and 6).
- postcard is the encoding of the compiled library body, with a pinned version and golden tests, so the checkpoint uses the same tool for a nested structure of enums.

## Revisit when

- Multi-mode constraints land (M5): a design then holds one `Constraints` per mode.
- A constraint set grows to millions of commands: one section chunks by row, and a single byte section is read whole.
