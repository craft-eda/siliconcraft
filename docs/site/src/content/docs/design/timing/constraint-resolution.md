---
title: Constraint resolution
---

## Decision

`sc_timing::cons::resolve(constraints, source objects, graph, packed library, library set)` turns the stored commands of `sc_db::constraints` into `Resolved`: clocks, clock source vertices, I/O delays, port slews, port drives, output loads, clock uncertainty and latency. Every value is in ps and fF. The commands are walked in file order, so a clock must be defined before a command that names it, and clock IDs follow command order. All diagnostics of a run come back together: `Ok` with the notes, or `Err` with every diagnostic when one is an error.

A command or form that is not resolved yet is `TIM0203` and names the command and the issue that adds it: generated clocks and clock groups (#201), false paths, multicycle paths and maximum delays (#200). It is never ignored. `Resolved::groups` and `Resolved::exceptions` stay empty until then.

### Units

A `set_units` applies to the file it is in. A file that has values in time or capacitance and no `set_units` for them takes the unit of the Liberty source recorded in the libraries (`Library::source_units`), with the note `TIM0207` naming the file and the unit. The SDC application note [@sdc22, pp. 9 and 15] names `set_units` and publishes no default. Libraries without a record are left out; if the rest disagree, or none has a record, the file cannot be read and it is `TIM0212`, naming the libraries and their units. A second `set_units` in a file that names another unit for the same quantity is `TIM0223` (the same unit again is fine), because values before it would change meaning. A unit name the timer does not know is `TIM0213`. Time units are s, ms, us, ns, ps and fs; capacitance units are F, mF, uF, nF, pF and fF.

### Queries

Wildcards are `*` and `?` ([@sdc22, p. 12]), matched by `sc_io::glob`. Without `-hierarchical` a pattern is matched as text against the full flat name, so `u1*` matches the pin `u1/g/A`. With `-hierarchical`, a pattern without `/` is matched against the last level of the name, at any level; a pattern with a `/` matches the end of the name. The note lists `-hierarchical` [@sdc22, Table 4, pp. 16 and 17] and does not say how it searches, so this rule is the timer's own. A net is found by the flat name of every net that joined into it and is reported once. Hierarchical pins and cells are not objects. `-regexp` and `-nocase` are `TIM0202`.

A query with no pattern is the pattern `*` (SDC 2.2 p12). Every pattern must match: a pattern or a bare name that finds nothing is `TIM0201` with the span of the query or the name, not an empty set. A query that gives objects of a kind the command does not take is `TIM0216`. A source that names no objects of the kind is `TIM0217`. The steps of all matching in one run come out of one budget; when it is spent the run stops with `TIM0107` at the query.

A bare name is read by the kinds the command takes, in tiers. The kinds of one tier have the same priority, and a name that matches two of them is `TIM0204` naming both. A later tier is read only when the earlier tiers find nothing.

| Argument | Tiers |
|---|---|
| clock reference (`-clock`, `-from` of an inter-clock uncertainty) | clock |
| ports of I/O delays, input transitions and driving cells | port |
| objects of `set_load` | port, then net |
| clock sources | port or pin |
| objects of a latency or an uncertainty | clock, port or pin |

`all_inputs` and `all_outputs` are the ports by direction (a bidirectional port is in both). `all_registers` is the flops and latches of the source. With `-cells`, `-data_pins`, `-clock_pins` or `-output_pins` the pins come from the `Sequential` record of the library cell: the pins of `clocked_on`, of `next_state`, and the output pins. A pin query without a library set is `TIM0221`, and a register cell that the source has no library cell for is `TIM0222`. A clock filter (`-clock`, `-rise_clock`, `-fall_clock`) needs the clock network and is `TIM0203` until #201 lands.

### Clocks

`create_clock` makes a `Clock` with the period and the edges (rise, fall, and so on) in ps and the source vertices; a clock with no source is virtual and has none. A clock without `-waveform` rises at 0 and falls at half the period, with the note `TIM0215`. This default is an owner decision: the SDC application note gives only the syntax `[-waveform edge_list]` [@sdc22, p. 17] and no default. A name used twice, or a second clock on a source without `-add`, is `TIM0214`: the timer does not replace clocks.

### I/O delays

Without `-add_delay`, a new delay replaces the earlier ones of the same port, direction, minimum or maximum, and rise or fall, whatever their clock. With it, delays of another clock or clock edge stay next to it, and one of the same clock and edge is replaced. `-clock_fall` refers the delay to the falling clock edge. A delay on a port of the wrong direction is `TIM0220`.

### Loads and drives

Port drive is a driving cell, else an input transition, else slew 0. A driving cell gives the arc `-from_pin` to `-pin` of a library cell; without `-pin` the cell must have one output and without `-from_pin` one input pin with an arc to it, else `TIM0218`. A cell, library, pin or arc that the libraries lack is `TIM0205`. The input slew of the driving cell comes from `-input_transition_rise` and `-input_transition_fall`, else 0 with `TIM0208`. An input port with neither a driving cell nor an input transition has slew 0 and is counted in one `TIM0209` note. A later command of the same kind on the same port, edge and analysis kind replaces the earlier. When a port has both a driving cell and an input transition for an edge and analysis kind, the driving cell wins, whatever the order of the commands, and `port_slew` has no entry for that key.

`Resolved::out_load` has the `[min, max]` load of every output port, which the wire model adds to the pin capacitance of the net. A later `set_load` replaces the value. A port without a load for the minimum or the maximum has 0 for it and is counted in one `TIM0210` note. A `set_load` on a net, or `-wire_load` on a port, is `TIM0211`: the wire model owns the capacitance of wires.

## Evidence

Sources: the SDC application note [@sdc22, pp. 9 and 15] (`set_units`), [@sdc22, p. 12] (wildcards, hierarchy, default pattern), [@sdc22, Table 4, pp. 16 and 17] (the query flags), [@sdc22, pp. 21 and 23] (`-add_delay` in the I/O delay commands).

Own tests (`cons/tests.rs`):

- A query that finds nothing, a bare name that finds nothing and one pattern of a list that finds nothing are `TIM0201` with the exact span (`query_resolving_to_nothing_is_tim0201`, `bare_name_that_is_nothing_is_tim0201`, `every_pattern_of_a_query_must_match`).
- A port and a clock of one name give `TIM0204` as a bare name and resolve through `get_ports` and `get_clocks` (`bare_name_port_and_clock_is_tim0204`).
- `u1*` matches `u1/g/A` and `u1/g/Y` as text (`star_matches_across_levels_as_text`); `-hierarchical A` finds `u1/g/A` and a pattern that is no last level finds nothing (`hierarchical_flag_matches_any_level`).
- A joined net is found by every member name and listed once, in the netlist source and through the resolver (`a_joined_net_is_found_by_every_member_name_and_listed_once`, `a_joined_net_is_found_by_any_member_name_and_reported_once`).
- Units from `set_units`, from the libraries, per file, and the disagreement and missing-record errors (`set_units_ns_converts_to_ps`, `units_apply_to_the_file_they_are_in`, `missing_units_take_library_units_tim0207`, `libraries_disagree_on_units_is_tim0212`, `no_library_with_units_is_tim0212`).
- Replacing and added I/O delays, the arc of a driving cell, the notes for missing slew and load, and `TIM0211` (`input_delay_without_add_replaces`, `add_delay_keeps_both`, `driving_cell_resolves_the_arc_and_notes_the_missing_slew`, `no_input_transition_is_zero_with_tim0209`, `output_without_load_is_zero_with_tim0210`, `set_load_on_net_is_tim0211`).
- Mutations: dropping the replacement in `io_delay` fails `input_delay_without_add_replaces`, and dropping the last-level filter fails `hierarchical_flag_matches_any_level`.

The step budget of one run (`1 << 30` steps) limits hostile patterns; it is not a model default.

## Revisit when

- Issue #201 adds generated clocks, clock groups and the clock network: `TIM0203` for those commands and for the `all_registers` clock filter then goes.
- Issue #200 adds the exceptions.
- SDC 2.2 or a later version publishes the search of `-hierarchical`, a default waveform or default units: the rules above then follow it.
- Real constraint files need `create_clock` to replace a clock (`TIM0214`) or a latency on a pin to be an error.
