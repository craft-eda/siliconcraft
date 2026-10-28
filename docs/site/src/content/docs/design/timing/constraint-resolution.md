---
title: Constraint resolution
---

## Decision

`sc_timing::cons::resolve(constraints, source objects, graph, packed library, library set)` turns the stored commands of `sc_db::constraints` into `Resolved`: clocks (generated clocks among them), clock source vertices, clock groups, I/O delays, port slews, port drives, output loads, clock uncertainty and latency, and the timing exceptions with their index for the propagation. Every value is in ps and fF. The commands are walked in file order, so a clock must be defined before a command that names it, and clock IDs follow command order. All diagnostics of a run come back together: `Ok` with the notes, or `Err` with every diagnostic when one is an error.

A form that is not resolved yet is `TIM0203` and names the form and the issue that adds it: `all_registers` with a clock filter. It is never ignored.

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
| `-from` and `-to` of an exception | port, pin or cell, then clock |
| `-through` of an exception | port, pin or cell, then net |

`all_inputs` and `all_outputs` are the ports by direction (a bidirectional port is in both). `all_registers` is the flops and latches of the source. With `-cells`, `-data_pins`, `-clock_pins` or `-output_pins` the pins come from the `Sequential` record of the library cell: the pins of `clocked_on`, of `next_state`, and the output pins. A pin query without a library set is `TIM0221`, and a register cell that the source has no library cell for is `TIM0222`. A clock filter (`-clock`, `-rise_clock`, `-fall_clock`) needs the clock network, which is traced after resolution, and is `TIM0203`.

### Clocks

`create_clock` makes a `Clock` with the period and the edges (rise, fall, and so on) in ps and the source vertices; a clock with no source is virtual and has none. A clock without `-waveform` rises at 0 and falls at half the period, with the note `TIM0215`. This default is an owner decision: the SDC application note gives only the syntax `[-waveform edge_list]` [@sdc22, p. 17] and no default. A name used twice, or a second clock on pins or ports that have one, without `-add`, is `TIM0214`: the timer does not replace clocks. The same holds for generated clocks.

### Generated clocks

`create_generated_clock` makes a `Clock` on its pins (the objects of the command, its sources in `Resolved::clock_sources`) with a `GenSpec`: the `-source` pins, the clocks of `-master_clock`, the factor of `-divide_by` or `-multiply_by`, the `-edges` list and `-invert`. Its period and edges are made by the clock network pass (see "Clock network" on [Timing graph](/design/timing/timing-graph/)), which reads the master at the source pin [@bc09, section 7.3, p. 190]: the clocks are traced in clock order, and a generated clock takes as master the one clock defined before it (of its `-master_clock`, when it has one) that reaches all its source pins through the clock network (as a member of the network; a pin where a clock only starts as data does not count). No such clock is `TIM0271`, more than one `TIM0270`; both carry the span of the command. The reader refuses `-edge_shift`, `-duty_cycle`, `-combinational` and `-preinvert`.

The edges are counted on the master as the source pin sees it: edge 1 is the first rising edge at the pin, edge 2 the first falling edge and so on [@bc09, p. 196], over the waveform repeated with its period. Through an inverting path the first edge at the pin is the falling edge of the master, so a divider clocked by the inverted master rises at the falling edge of the master. A master that reaches a source pin with both polarities (through a non-unate arc) leaves the edges unknown: `TIM0279`; one that reaches two source pins with opposite polarities, each through unate arcs, is `TIM0281`, naming the two pins. Then:

- `-edges {e1 ... en}`: the waveform is the times of edges `e1` to `e(n-1)` and the period is the time from `e1` to `en` [@bc09, pp. 196 to 197, Figures 7-15 and 7-16]. The edges may lie beyond the first period of the master: Figure 7-16 builds `{5 7 10}` on a master of 2 ns, a clock that rises at 4 ns, falls at 6 ns and has a period of 5 ns, so in each period its falling edge (at 1 ns) comes before its rising edge;
- `-divide_by N`: the edges `{1, N+1, 2N+1}`. The source gives this for `N = 2` (`-edges {1 3 5}` "Create a divide-by-2 clock" [@bc09, p. 198]); for other `N` it is the timer's reading;
- `-multiply_by N`: the period and every edge time of the master divided by `N` [@bc09, p. 193, Figure 7-13], shown at `N = 2`;
- `-invert` applies after the others [@bc09, p. 199]: the waveform starts at its second edge and its first edge moves one period on.

The period and the edges of a generated clock are held exactly (`Exact`): as counts of a fraction of a femtosecond, the femtosecond divided by the `-multiply_by` factors of the chain of masters, so 1000 ps multiplied by 3 is exactly a third of 1000 ps and the setup and hold relations with the master are exact. A chain that would need a fraction finer than 2^-40 fs, or a time that does not fit 128 bits, is `TIM0280`. Two clocks whose times on their common fraction do not fit 128 bits have no exact relation: `TIM0282`, naming the pair; the relation is never rounded or saturated. A derivation that the SDC reader refuses (a factor of 0, an `-edges` list of an even length or with edge 0, none or more than one of the three options), which only constraints built in memory can hold, is `TIM0001`.

The latency of a generated clock follows Bhasker and Chadha [@bc09, section 7.3, p. 200, Figure 7-19]: at a register it is the source latency of the master, the source latency of the generated clock and the network latency of the generated clock. The network latency of the master is not part of it. The timing spec speaks of adding "the master's ideal latency"; the publication is followed where the two read differently. The source latency of the master is that of the master edge behind each edge of the generated clock, and a generated clock of a generated clock adds the source latency of every master up the chain [@bc09, p. 200].

### Clock groups

`set_clock_groups` gives `Resolved::groups`: per command its groups of clocks. Clocks in different groups of one command have no paths between them, for every kind (`-asynchronous`, `-logically_exclusive`, `-physically_exclusive`): that is the timing spec; the held sources give the syntax only [@sdc22, p. 19; @bc09, p. 455] and describe asynchronous and mutually exclusive clocks as clocks with no real paths between them [@bc09, section 2.9, pp. 36 to 38]. A clock in two groups of one command is not exclusive with itself. A single `-group` is `TIM0272`: no held source gives its meaning, so the timer does not guess one. `-allow_paths` is `TIM0273`, not in the spec subset. A group that names no clock is `TIM0201`.

### Exceptions

`set_false_path`, `set_multicycle_path` and `set_max_delay` give `Resolved::exceptions`, one `Exception` per check the command applies to, in command order: a false path with neither or both of `-setup` and `-hold` gives a setup and a hold record, `-setup` or `-hold` one; a maximum delay gives a setup record only (it bounds the late side); a multicycle with `-setup` or `-hold` one record, with both two. A multicycle with neither is a setup multicycle with the note `TIM0252`: the SDC application note lists both options [@sdc22, Table 5, p. 23] and gives no default, and Bhasker and Chadha write one without either and state that "-setup is assumed", with a hold multiplier of 0 [@bc09, section 8.3, pp. 266 and 268]. A setup multicycle counts capture clock periods unless it has `-start`, a hold multicycle launch clock periods unless it has `-end` [@bc09, section 8.8, p. 288]. Each record keeps the edge of `-rise_to` or `-fall_to` (both for `-to`), the value of a maximum delay in ps and the position of its command among the exception commands, which breaks ties of precedence (see "Timing exceptions" on [Timing graph](/design/timing/timing-graph/)).

The `-from`, `-to` and each `-through` list resolve to a `PointSet`: pins and ports as vertices, cells with the pins they stand for, and clocks (generated clocks among them). A net in a `-through` stands for its driver and sinks. A pin that is not in the graph (not connected) is on no path and is left out. A `-from` pin must start a path: an input port, the clock pin of a register or latch (the start of a clock-to-output arc), or the output of one [@bc09, pp. 260 and 266]. A `-to` pin must end one: an output port or a pin that a check arc ends at. A `-from` cell stands for its startpoint pins and a `-to` cell for its endpoint pins, and must have one; a `-through` cell stands for all its pins. Another pin or cell would match no path: for a maximum delay it is the error `TIM0251`, since the pin would have to become a start or end of the paths through it (path segmentation [@bc09, section 7.11, p. 223]), which the timer does not do; for a false path or a multicycle it is the warning `TIM0253`, the pin or cell is left out, and the message advises `-through` for a pin inside a path and `-from` the clock for a pin where a clock starts as data. A pin not in the graph (not connected), or a cell or net with no pin in it, is on no path: the warning `TIM0254`, and it is left out. A list whose objects were all left out matches nothing, so the exception is dropped; it is never read as an empty list, which would match every path. Matching nothing never widens a check. A `-from` port that a clock is defined on starts no data path (the clock network is ideal): the warning `TIM0256` advises `-from` the clock. A `-rise_to` or `-fall_to` with a clock is the error `TIM0257`: the edge could be that of the capture clock or of the data, and no held source says which. All carry the span of the command and name the object. The SDC reader refuses an exception with no list.

`ExcIndex` is built from the records at the end of the resolution: the tracked exceptions (with a `-from` or a `-through`) by the clocks and pins of their `-from` and the vertices of their `-through` lists, the others by the pins and clocks of their `-to`.

A maximum delay `-from` an input port without an input delay (and not a clock source) names paths that no clock launches; the index records those ports, and the pins of the `-to` lists of maximum delays (or that one has none). The ports launch paths with no launch clock, and an output port without an output delay that a maximum delay may end at is an endpoint with a check (see "No clock at an end" on [Timing engine crate](/design/timing/timing-engine/)). No clock is added to the clock list for them.

### I/O delays

Without `-add_delay`, a new delay replaces the earlier ones of the same port, direction, minimum or maximum, and rise or fall, whatever their clock. With it, delays of another clock or clock edge stay next to it, and one of the same clock and edge is replaced. `-clock_fall` refers the delay to the falling clock edge. A delay on a port of the wrong direction is `TIM0220`.

### Loads and drives

Port drive is a driving cell, else an input transition, else slew 0. A driving cell gives the arc `-from_pin` to `-pin` of a library cell; without `-pin` the cell must have one output and without `-from_pin` one input pin with an arc to it, else `TIM0218`. A cell, library, pin or arc that the libraries lack is `TIM0205`. The input slew of the driving cell comes from `-input_transition_rise` and `-input_transition_fall`, else 0 with `TIM0208`. An input port with neither a driving cell nor an input transition has slew 0 and is counted in one `TIM0209` note. A later command of the same kind on the same port, edge and analysis kind replaces the earlier. When a port has both a driving cell and an input transition for an edge and analysis kind, the driving cell wins, whatever the order of the commands, and `port_slew` has no entry for that key.

`Resolved::out_load` has the `[min, max]` load of every output port, which the wire model adds to the pin capacitance of the net. A later `set_load` replaces the value. A port without a load for the minimum or the maximum has 0 for it and is counted in one `TIM0210` note. A `set_load` on a net, or `-wire_load` on a port, is `TIM0211`: the wire model owns the capacitance of wires.

## Evidence

Sources: the SDC application note [@sdc22, pp. 9 and 15] (`set_units`), [@sdc22, p. 12] (wildcards, hierarchy, default pattern), [@sdc22, Table 4, pp. 16 and 17] (the query flags), [@sdc22, Table 5, pp. 18 and 19] (the arguments of `create_generated_clock` and `set_clock_groups`), [@sdc22, pp. 21 and 23] (`-add_delay` in the I/O delay commands), [@sdc22, Table 5, pp. 20, 22 and 23] (the arguments of the exceptions). Bhasker and Chadha [@bc09], section 7.3 (generated clocks: edges, divide and multiply, invert, latency) and section 2.9 (clock domains).

Own tests (`cons/tests.rs`):

- A query that finds nothing, a bare name that finds nothing and one pattern of a list that finds nothing are `TIM0201` with the exact span (`query_resolving_to_nothing_is_tim0201`, `bare_name_that_is_nothing_is_tim0201`, `every_pattern_of_a_query_must_match`).
- A port and a clock of one name give `TIM0204` as a bare name and resolve through `get_ports` and `get_clocks` (`bare_name_port_and_clock_is_tim0204`).
- `u1*` matches `u1/g/A` and `u1/g/Y` as text (`star_matches_across_levels_as_text`); `-hierarchical A` finds `u1/g/A` and a pattern that is no last level finds nothing (`hierarchical_flag_matches_any_level`).
- A joined net is found by every member name and listed once, in the netlist source and through the resolver (`a_joined_net_is_found_by_every_member_name_and_listed_once`, `a_joined_net_is_found_by_any_member_name_and_reported_once`).
- Units from `set_units`, from the libraries, per file, and the disagreement and missing-record errors (`set_units_ns_converts_to_ps`, `units_apply_to_the_file_they_are_in`, `missing_units_take_library_units_tim0207`, `libraries_disagree_on_units_is_tim0212`, `no_library_with_units_is_tim0212`).
- Replacing and added I/O delays, the arc of a driving cell, the notes for missing slew and load, and `TIM0211` (`input_delay_without_add_replaces`, `add_delay_keeps_both`, `driving_cell_resolves_the_arc_and_notes_the_missing_slew`, `no_input_transition_is_zero_with_tim0209`, `output_without_load_is_zero_with_tim0210`, `set_load_on_net_is_tim0211`).
- Generated clocks and groups resolve to their pins, sources, master candidates and clock lists (`generated_clock_resolves_its_pins_source_and_master`, `clock_groups_resolve_to_clock_lists`); a generated clock on a pin with a clock and no `-add`, or with a name in use, is `TIM0214` (`generated_clock_twice_is_tim0214`); `-allow_paths` and a single group are `TIM0273` and `TIM0272` with the span (`allow_paths_is_tim0273_and_one_group_is_tim0272`); the three exception commands resolve to one record per check with their lists, edges, values, multicycle references and order, and no `TIM0203` (`exceptions_resolve_to_records`); a list of only a pin that a source names and the graph lacks is `TIM0254` and drops the exception, in `-from`, `-to` and `-through` (`a_list_of_pins_off_the_graph_matches_nothing`, with a source that names such a pin); a `-through` with a clock and a `-from` with a net are `TIM0216` (`exception_lists_take_their_kinds`). The rules of start and end pins, `TIM0251`, `TIM0252` and `TIM0253` are tested through the timer (`timer::exc_tests`, see [Timing graph](/design/timing/timing-graph/)). The derivations, the exact periods, the polarity at the source pin, the latency, `TIM0270`, `TIM0271`, `TIM0279`, `TIM0280`, `TIM0281` and `TIM0282` are tested through the timer (`timer::clock_tests`, see [Timing engine crate](/design/timing/timing-engine/)).
- Mutations: dropping the replacement in `io_delay` fails `input_delay_without_add_replaces`, and dropping the last-level filter fails `hierarchical_flag_matches_any_level`.

The step budget of one run (`1 << 30` steps) limits hostile patterns; it is not a model default.

## Revisit when

- The `all_registers` clock filter is resolved (#201): `TIM0203` for it then goes.
- A held source gives the meaning of a single `-group`, of `-divide_by N` for `N` other than 2, or says that the network latency of the master is part of the latency of a generated clock.
- Path segmentation lets a maximum delay start or end at an internal pin (`TIM0251` then goes), or a reference timer reads a multicycle without `-setup` or `-hold` otherwise.
- SDC 2.2 or a later version publishes the search of `-hierarchical`, a default waveform or default units: the rules above then follow it.
- Real constraint files need `create_clock` to replace a clock (`TIM0214`) or a latency on a pin to be an error.
