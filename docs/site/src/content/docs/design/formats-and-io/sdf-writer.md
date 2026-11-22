---
title: SDF writer
description: How the delays and timing checks of the timer become an SDF file for a gate-level simulator.
---

## Decision

`io.write_sdf` writes the delays and timing checks of the timer as SDF 3.0 [@ieee1497-2001] for the back-annotation of a gate-level simulation of the netlist that `io.write_verilog` writes. The model and the writer are in `sc-sdf` (no database), the mapping from the timer is in `sc-timing` (`sdf.rs`), and the names and the file are in `sc-app` (`io/sdf.rs`).

```mermaid
flowchart LR
  t["Timer, scenarios"] -->|"cells of one chunk"| m["sc_timing::sdf::sdf_to"]
  n["Names of the written netlist"] --> m
  m -->|"cells in file order"| w["sc_sdf::Writer"]
  w --> f["SDF file"]
```

The sections below give each choice, why, and what would change it.

### Names are those of the written netlist

An instance is the path of its instance names from the top, each name as the netlist writer takes it (`sc_io::verilog::written_name`, which calls the same function that writes the identifier and refuses the same names), joined by the divider. A character that SDF gives a meaning, such as the divider or a bracket, is written after a backslash [@ieee1497-2001, p. 74]. A flat name such as `u/x` is one level, as in the netlist, where it is one escaped identifier. A pin of a bus cell and a bit of a top port keep their bit select unescaped. The cell type is the library cell name. The test `every_sdf_instance_is_an_instance_of_the_written_netlist` writes both files of a design with escaped and hierarchical names and walks every SDF path through the parsed netlist.

The command writes the stored hierarchy. A flat design that `design.flatten` recorded is written with its flat names, so the file matches `io.write_verilog` with `hierarchy = stored`. It does not match the `recorded` form. That needs a path split at the flat separator and its own test.

### Columns: which side fills min, typ and max

A value is `min:typ:max` [@ieee1497-2001, p. 24]. The command takes three corner names as parameters (a knob has no free-text kind). The first place is the early side of its corner, the second and third are the late side of theirs. The early side is the value a hold check needs and the late side the value a setup check needs, so a simulator that picks a column for a run reads the bound it asks for. The corners are the corners of the scenarios of one mode, because the timer times one mode at a time.

With none or one corner named, every value is a single value, the late side of that corner (the first scenario when none is named). A file holds triples or single values, not both [@ieee1497-2001, p. 24], so the choice is made once for the file. With two corners the place without a corner is empty. Each case is a note (`TIM0808`), never a silent default.

### Values are the timer's

A path delay is the delay the timer stored for the arc at the slew and the load it saw, rise and fall of the output. An arc that starts at a clock edge has the edge on its input, because an edge-qualified path annotates only a model path with that edge [@ieee1497-2001, p. 29]. Other arcs merge the delays of the two input edges the way the timer merges arcs: the late side takes the larger, the early side the smaller. A timing check limit is read from the constraint table at the data slew of the timer, late for setup and recovery and early for hold and removal, the rule of the timer's own checks. All times are written exactly in the unit of the header by moving the decimal point of the shortest exact text, never by a division.

### Conditions

A conditional arc is written with the condition a simulator matches to a conditional path of the cell model [@ieee1800-2023, p. 925]. The `sdf_cond` of the arc wins over its `when`; a `when` alone is converted from the Liberty function to the condition grammar [@ieee1497-2001, p. 30]. A path without a condition is written before the conditional paths of the same two pins, because it annotates all of them and a later entry wins [@ieee1497-2001, p. 29].

For a timing check the library names the two events. `sdf_cond_start` is the condition of the stamp event and `sdf_cond_end` the condition of the check event [@ieee1497-2001, p. 42]. In `SETUPHOLD` and `RECREM` they are `SCOND` and `CCOND`. In a single check they are the condition of the port of the event: the data port for the start of a setup, the clock port for the start of a hold. A check whose arc has a `when` or an `sdf_cond` but no start or end condition is not written and is counted (`TIM0815`). The reason: an unconditional check would annotate every conditional check of the cell model, so the file would give a limit for a case that the library did not state. The same holds for a `when` alone.

### Edges

The clock port of a check carries the edge of the arc. A data edge is written when `sdf_edges` asks for it (`start_edge` for setup and recovery, `end_edge` for hold and removal, `both_edges` for either) and for recovery and removal, where the release edge of the asynchronous pin matters; otherwise one limit covers both data edges, the larger for setup and the smaller for hold. For a clock-to-output path `sdf_edges` decides if the clock edge is written [@liberty-rm, p. 328]: `noedge` and `end_edge` leave it out (a path has no place for an edge on the output; the rise and fall values already say which output edge each is for), `start_edge` and `both_edges` write it, and a missing attribute keeps it.

The Liberty reference gives `noedge` as the default [@liberty-rm, p. 328]. The writer does not use it for a missing attribute. A path without an edge annotates every specify path between its two pins [@ieee1497-2001, p. 29] [@ieee1800-2023, p. 926], so a cell with a rising and a falling clock arc between the same pins would get the delay written last on both, and a simulator would apply the delay to the wrong clock edge. The kind of the arc says it is edge triggered, so the edge is kept, which is right for a cell with one clock edge and for a cell with two. Each such arc is counted in a note (`TIM0821`), so the departure from the default is never silent. An explicit `noedge` is written as asked. When it is on both the rising and the falling clock arc of one pin pair and one condition, the later path replaces the first in a simulator; the pair is counted (`TIM0822`) and both paths are written. An explicit `start_edge` or `both_edges` on an arc that has no clock edge (a combinational arc, a clear, a preset) has nothing to write and is counted (`TIM0823`). What would change this: a simulator that matches an edge-less path to the model path of the same edge only.

### What the file does not hold

Nothing is dropped silently. A library arc with no SDF form (a three-state enable or disable arc, whose six transitions the library states as two, and a non-sequential check), a condition the grammar cannot hold, a check without a start or end condition, limits SDF cannot hold (a negative limit, a setup and hold pair that adds up to zero or less) and pulse width groups that differ between corners are each counted with a code of their own (`TIM0812` to `TIM0816`, `TIM0818`) and named by cell and arc. A simulator keeps the value of its cell model for them. Arcs, checks and nets the timer has no value for are counted in a note (`TIM0817`), and a net arc from a pin to itself, which a bidirectional pin split into driver and sink has, in `TIM0819`.

### Interconnect

An `INTERCONNECT` is written for each net arc, in a cell of the design top. The delays are those of the timer: the stored parasitics of a net that has them, else the wire estimate. A note (`TIM0811`) says which and how many nets of each. With `timing.wire = none` they are zero, which the note says.

### Memory and threads

The cells of a chunk of 128 instances are made in parallel, in waves of four chunks for each thread, passed to the writer in instance order and dropped. The cells alive at once are at most `4 * threads * 128`, the file does not grow in memory, and the bytes are the same at any thread count (`the_sdf_is_streamed_in_bounded_memory`, `sdf_is_identical_at_1_and_8_threads`). The nets are cut the same way, one interconnect cell for each chunk of 512 nets, so the cells do not depend on the thread count. The serial part is the hand-over to the writer, which is ordered and costs the size of the file. A net chunk is bounded by its nets and their sinks. A run that fails removes the partial file.

## Evidence

- The format: IEEE Std 1497-2001 for each construct (the clause and page are in the doc comment of the model), IEEE Std 1800-2023 Clause 32 for what a simulator does with a path and a check, and the Liberty reference for `sdf_cond`, `sdf_cond_start`, `sdf_cond_end` and `sdf_edges` [@liberty-rm, p. 328].
- Tests: every value is the formula of a hand-made library at the slew and load of the timer; the conditions, the check edges, the net source, the counts and the names have a test each, and the written file is read back by the test parser of `sc-sdf`.
- No simulator was run on the files; the writer is checked against the standard and the read-back, not against a tool.

## What would change it

- A simulator that reads a file differently from the standard for the unconditional check, which would put the check back with a note.
- A measured need for the six-value path of a three-state arc.
- A request for the `recorded` hierarchy, which adds a split of the flat name.
