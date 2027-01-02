---
title: UPF
description: The UPF reader for IEEE Std 1801-2018.
---

## Read and written

`io.read_upf` reads UPF files for a design that is already in the database. The reader is `sc-upf`; it runs the files in the Tcl sandbox of `craft-tclcore` and builds a model of the commands, with the file, the line and the scope of each. See the [design page](/design/power-intent/) for the decisions behind it.

`io.read_upf` takes `files`, a list of UPF files, and needs the library and the netlist of the design. It keeps the result as the power intent record of the design and prints the counts of the record (power domains, supply ports, nets and sets, strategies by kind, power states and switches) and the notes of the read by code. A design takes one read: a second `io.read_upf` on a design that has a record is an error (`PWI0001`), so all files go in one call. A failed read leaves the design as it was.

`io.write_upf` writes the record to a file. It writes the current forms of the standard, with rooted names and the commands in the order of the files they came from, except for the legacy power state table, which it writes as `create_pst` and `add_pst_state`, and a supply state with a minimum or maximum voltage, which it writes as `add_port_state`. A design without a record is `PWI0015`, and a record that no UPF command can express is `PWI0016` with nothing written.

## Round trip

The file that `io.write_upf` writes reads back to the same record, and a second write gives the same text. The file and line of each command and what comes from the design and its library are not in the file; the reader makes them again.

## Files and resolution

- One read takes a list of files and runs them in order, in one interpreter. Each file starts at the design top instance.
- `load_upf` opens its file through a resolver that the caller gives. The name is relative to the folder of the loading file, and the caller decides which folders may be read. A name outside them is `UPF0013`, a missing file is `UPF0014` and a file that cannot be read is `UPF0015`.
- `load_upf` nests at most 32 files deep (`UPF0016`). `-scope` runs the file once in the scope of each instance it names and restores the scope afterwards, also after an error. `-parameters` sets variables before the file runs.
- The design reaches the reader through a view: scopes, objects, instance modules, port directions, the supply pins of library cells and object attributes. The objects that the file made are looked up before the design [@ieee1801-2018, p. 222].
- A read fails on any error, also on one that a file caught (`UPF0004`), and gives no model.

## Versions

The reference is IEEE Std 1801-2018 [@ieee1801-2018]. `upf_version` gives `3.1`; an argument other than `3.1` is a note (`UPF0003`) [@ieee1801-2018, p. 202]. Four commands of earlier versions that the 2018 text does not define are an error (`UPF0002`): `set_isolation_control`, `set_retention_control`, `map_isolation_cell` and `map_level_shifter_cell`. Every other command of the file is classified by the 2018 text.

## The Tcl subset

A UPF file runs as Tcl [@ieee1801-2018, p. 58] in the sandbox of `craft-tclcore`:

- Supported: `append`, `apply`, `array`, `break`, `catch`, `concat`, `continue`, `dict`, `error`, `eval`, `expr`, `foreach`, `global`, `if`, `incr`, `info` (without `level`, `frame` and `script`), `join`, `lappend`, `lassign`, `lindex`, `linsert`, `list`, `llength`, `lmap`, `lrange`, `lrepeat`, `lreplace`, `lreverse`, `proc`, `rename`, `return`, `set`, `split`, `string`, `subst`, `switch`, `throw`, `try`, `unset`, `uplevel`, `upvar`, `for` and `while`.
- Not in the interpreter, so an error (`UPF0006`): `format`, `lsearch`, `lsort`, `lset`, `regexp`, `regsub`, `scan`, `namespace`, `variable`, `trace`, `tailcall`, `yield`, `binary`, `encoding`, `zlib` and the object system of Tcl.
- Host services, an error (`UPF0006`): files and channels, processes, the clock, the event loop, loading code and packages, child interpreters and `source`. `env` starts empty.
- A procedure with the name of a UPF command is `UPF0008`. A limit of the interpreter (nesting, size of a value, stack) is `UPF0007`.
- `load_upf -hide_globals` is an error (`UPF0073`): the interpreter has no namespaces, so it cannot hide the procedures of the caller [@ieee1801-2018, p. 145].

The table of Tcl commands is the [Tcl coverage](/coverage/tcl/) page.

## Commands

Every command of Clauses 6, 7 and 11.1 and of Annex D has a row, and every option has a row under its command. A row is supported, ignored with a note, or an error with its code.

The per-construct list is the [UPF coverage](/coverage/upf/) page, generated from the construct table.

| Family | Commands | State |
|---|---|---|
| Scope and files | `upf_version`, `set_design_top`, `set_scope`, `load_upf` | Supported. `set_design_top` with another module than the design top module is a warning (`UPF0023`). |
| Supplies | `create_supply_port`, `create_supply_net`, `create_supply_set`, `associate_supply_set`, `connect_supply_net`, `connect_supply_set`, `set_equivalent`, `set_correlated`, `set_variation`, `add_supply_state` | Supported. Kept as written, with the checks of the command. |
| Legacy supplies | `add_port_state`, `set_domain_supply_net` | Read in the current form, with a note (`UPF0038`). |
| Domains and logic | `create_power_domain`, `create_composite_domain`, `create_logic_port`, `create_logic_net`, `connect_logic_net` | Supported. |
| Queries | `find_objects` | Supported. It searches the objects the file made and the design, and is not recorded. |
| Power states | `add_power_state`, `add_state_transition`, `create_power_state_group` | Supported. Expressions are parsed into trees. |
| Legacy states | `describe_state_transition`; `create_pst`, `add_pst_state` | The first is read in the current form with `UPF0038`. The power state table is kept as its own legacy record, with a note (`UPF0079`). |
| Strategies | `set_isolation`, `set_level_shifter`, `set_repeater`, `set_retention`, `set_retention_elements`, `set_partial_on_translation` | Supported. Kept as candidates with the granularity class of each element. |
| Mappings | `name_format`, `map_repeater_cell`, `map_retention_cell`, `use_interface_cell` | Supported. |
| Cell definitions (Clause 7) | `define_always_on_cell`, `define_diode_clamp`, `define_isolation_cell`, `define_level_shifter_cell`, `define_power_switch_cell`, `define_retention_cell` | Supported. The cells and pins are not checked against the library. |
| Switches | `create_power_switch`, `map_power_switch` | Supported. The rules of 6.22 on the switch type and the states are checked; `-update` adds `-instances` only. |
| Attributes | `set_design_attributes`, `set_port_attributes` | Supported. Kept with the rank of precedence of 5.7.7. |
| Power models | `define_power_model`, `apply_power_model`, `add_parameter`; `begin_power_model`, `end_power_model` | Supported. The commands of a model are kept as text and run by `apply_power_model` in the scope of each instance. `begin_power_model` and `end_power_model` are read as `define_power_model` with a note (`UPF0038`). |
| Queries (11.1) | `upf_query_object_properties`, `upf_query_object_type`, `upf_object_in_class`, `upf_query_object_pathname`, `query_upf` | Supported over the model built so far. The first query starts the phase in which only the commands of 11.1.1 run (`UPF0144`). |
| Protected files | `load_upf_protected` | Deprecated; read as `load_upf` with a note (`UPF0038`). |
| Simulation | `bind_checker`, `create_hdl2upf_vct`, `create_upf2hdl_vct`, `load_simstate_behavior`, `set_simstate_behavior`, `sim_assertion_control`, `sim_corruption_control`, `sim_replay_control` | Ignored with a note (`UPF0139`); the options are not read. |
| Files written | `save_upf` | Ignored with a note (`UPF0140`): the reader never writes a file. |
| Earlier versions | `set_isolation_control`, `set_retention_control`, `map_isolation_cell`, `map_level_shifter_cell` | Error (`UPF0002`). |
| Any other command | | Error (`UPF0001`): not a command of the standard. A tool-specific command is the same case. |

Other refusals: `-model`, `-models` and `-lib` on a command where they select elements are `UPF0045`; a legacy or deprecated option is read in its current form with a note (`UPF0100`), and `-update_any` is kept as written (`UPF0104`).

## Names, expressions and lists

- A name is a simple name or a hierarchical name with `/` as the separator, rooted or relative to the scope [@ieee1801-2018, p. 61]. A name that is not a hierarchical name is `UPF0020`.
- A scope is an instance. In a flattened design one instance name may have several segments (`u_core/alu`, read from an escaped identifier): the name is written as any path, and the parent of that scope is the scope that holds the instance, not `u_core`. The longest instance name is tried first, and a shorter one when the rest of the path is not found below it. Before `design.flatten` such an instance name is refused (`PWI0006`), as are a leaf cell and an instance below a kept instance with such a name in a flattened design.
- Expressions of power states and of strategies use the grammar of 5.4 and 6.5.2: `||`, `&&`, `|`, `^`, `&`, `==` and `!=`, the relations, `!` and `~`, parentheses, names, literals and interval functions. A malformed expression is `UPF0056` with the column; nesting over 64 levels is `UPF0057`.
- An element list is kept as written: include and exclude roots, not leaves. An absent list and an empty list differ [@ieee1801-2018, p. 76].
- `-update` follows 5.10 [@ieee1801-2018, p. 79]: `UPF0029` (the first command has it), `UPF0030` (a later command lacks it), `UPF0031` (a value conflicts) and `UPF0072` (from another scope).

## Codes

The codes have the prefix `UPF`. The [code reference](/reference/codes/) lists each one with its explanation and severity. The ranges:

| Range | Subject |
|---|---|
| `UPF0001` to `UPF0026` | The reader: commands, Tcl errors, limits, arguments, files, `load_upf`, scopes and names. One number of the range is retired. |
| `UPF0027` to `UPF0043` | Supply commands. |
| `UPF0044` to `UPF0055` | Domains, logic ports and nets, `find_objects`. One number of the range is retired. |
| `UPF0056` to `UPF0079` | Expressions, power states, transitions, groups and the legacy table; also `UPF0072` (`-update` in another scope), `UPF0073` (`load_upf -hide_globals`) and `UPF0074` (a power domain without elements). |
| `UPF0100` to `UPF0118` | Strategies, mappings and cell definitions, and legacy options. |
| `UPF0119` to `UPF0122`, `UPF0147` to `UPF0149`, `UPF0152` | Design and port attributes. |
| `UPF0123` to `UPF0127`, `UPF0150`, `UPF0151` | Power switches and their port maps. |
| `UPF0128` to `UPF0138`, `UPF0145`, `UPF0146` | Power models, applying them, and the maps of strategies and models. |
| `UPF0139` to `UPF0144` | Ignored commands and the queries of 11.1. |

The record of the database has its own codes, `PWI0001` to `PWI0016`: the second read (`PWI0001`), a design without a top module or without a library (`PWI0002`, `PWI0003`), a name that cannot be followed after a change of the hierarchy (`PWI0004`, `PWI0013`), a hierarchy that cannot be read as scopes (`PWI0005`, `PWI0006`, `PWI0009`) and the limits of the hierarchy and of the files (`PWI0008`, `PWI0010` to `PWI0012`), the copies of a module (`PWI0007`), the guard (`PWI0014`) and the writer (`PWI0015`, `PWI0016`). The check of the power grid and the pad rules against the record has `FLP0155` to `FLP0157`.

A retired number is never used again. The Verilog reader raises `VLG0007` for a `UPF_` attribute in a netlist [@ieee1801-2018, p. 67].

## The record

The model that the reader builds holds, for each command that ran, the file, the line, the scope and the typed command. It has:

- the files read, in order, with `load_upf` and its scopes and parameters;
- supply ports, nets and sets with their functions, connections, equivalences, correlations, variations and supply states;
- power domains and composite domains with their element roots, primary supply set, supply set handles and the available and boundary supplies;
- logic ports and nets and their connections;
- power states, transitions and groups with their expressions as trees;
- the legacy power state tables;
- isolation, level shifter, repeater and retention strategies as candidates, with options, controls, supplies, `-instance` pairs (the empty string kept) and the retention elements;
- the cell mappings and the cell definitions of Clause 7;
- name formats.

The record lives in the database as the extension `power_intent`. Its section `power_intent.record` has a format byte (`1`) and the canonical encoding of the resolved intent, and a checkpoint with another byte, trailing data, a name that is not a path or an encoding that does not give the same bytes is `DB0106`. `uniquify` stage and `design.flatten` check before they commit that every name of the record still resolves; a change that would lose one is refused (`PWI0013`). The attributes of instances, models and ports come from three places, with the rank of 5.7.7 [@ieee1801-2018, p. 69]: the design, the library cells and the UPF file, and a UPF value wins at equal rank.

Values stay as written; defaults are accessors. Names are paths, never text joined with `/`.
