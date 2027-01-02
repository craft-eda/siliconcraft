---
title: Liberty
description: The Liberty reader.
---

## Read and written

`lib.build` reads one Liberty file, or several of one corner with the same units (`extra_liberty`, see [library sets](/design/library-and-delay/library-sets/)), together with the LEF files, and compiles them into a library (`.sclib`). Nothing writes Liberty. See [sc-libbuild](/crates/sc-libbuild/) and the [`.sclib` format](/reference/sclib/).

## Round trip

None: there is no writer. The compiled library is identified by its body digest, which does not depend on the input paths or the tool build. See [library identity](/design/library-and-delay/library-identity/).

## Coverage

The inventory is the Liberty Reference Manual [@liberty-rm] and User Guide Volume 1 [@liberty-ug1] (suite R-2020.09) and the three CCS characterization guides. Every construct is supported, ignored with a note, or an error. Ignored and unknown constructs give one folded diagnostic per construct with a count (`LIB0005`, `LIB0006`). A physical library file is rejected with `LIB0010`. A library without `delay_model` takes the published default `table_lookup` with a note (`LIB0011`).

## Wire load

The reader reads the I/O cell data: the cell attributes `pad_cell`, `is_filler_cell`, `dont_touch` and `bond_pads`, the pin attributes `is_pad`, `drive_current`, `related_power_pin`, `related_ground_pin`, `input_voltage` and `output_voltage`, the `pg_pin` attributes `voltage_name` and `is_pad`, and, at library level, `voltage_unit`, `current_unit`, `voltage_map` and the `input_voltage` and `output_voltage` groups [@liberty-rm, p. 111; @liberty-rm, p. 238]. The library build keeps them for I/O cells (design page [I/O cell roles](/design/library-and-delay/io-cell-roles/)): voltages in volts and `drive_current` in mA. A `drive_current` in a library without `current_unit` is `LB0095`, a unit that is not published `LB0094`, a pad cell and its LEF class that disagree `LB0090` to `LB0092`.

The reader reads the `wire_load` groups (`area`, `capacitance`, `resistance`, `slope` and the `fanout_length` pairs [@liberty-rm, p. 94]), `default_wire_load`, `default_wire_load_mode` and the `wire_load_selection` groups with their `wire_load_from_area` entries [@liberty-rm, p. 96]. The three statistics a `fanout_length` may carry after the length are read and dropped. The `pulling_resistance_unit` is read too (`1ohm`, `10ohm`, `100ohm` or `1kohm`; another value is `LB0087` in the library build), because the reference gives the `resistance` of a group no unit. A `default_wire_load_mode` other than `top`, `segmented` or `enclosed` is `LIB0014`. The fanouts of a group must increase (`LIB0013`); the lengths are kept as written and need not. The library build keeps the groups in the compiled library with the capacitance in fF; lengths, resistance and area stay as written. A `default_wire_load` that names no group is `LB0086` and gives no default. `wire_load_table`, `interconnect_delay` and the wire scale factors (`k_*_wire_cap`, `k_temp_rise_wire_resistance`) are ignored with a note each (`LIB0005`).

The reader reads the power data of a library: `nom_voltage`, `leakage_power_unit`, `power_lut_template` groups, the cell attribute `cell_leakage_power`, the `leakage_power` groups of a cell (`value`, `when`, `related_pg_pin`) and the `internal_power` groups of a pin (`related_pin`, `when`, `related_pg_pin` and the `rise_power`, `fall_power` and `power` tables) [@liberty-rm]. A power table keeps up to three indices, as the template gives them. A `leakage_power` group without `value` is `LIB0015`, and an `internal_power` group that gives one kind of table twice is `LIB0016`. A group without `related_pin` is kept with an empty list. `power_level` and `mode` of a leakage group are ignored with a note (`LIB0005`).

## Low-power and supply constructs

The reader reads the supply and low-power data of cells into its parse model, and the library build compiles it into every master (design page [low-power cell data](/design/library-and-delay/low-power-cell-data/)):

- Library: `operating_conditions` and `default_operating_conditions`, `power_supply` with its rails, `voltage_state_range_list` and `pg_current_template`.
- Cell: `input_voltage_range` and `output_voltage_range`, `retention_condition`, `power_cell_type`, `power_gating_cell`, `is_macro_cell`, `is_decap_cell`, `is_tap_cell`, `antenna_diode_type` and the `dc_current` groups.
- `pg_pin`: `pg_type`, `voltage_name`, `direction`, `pg_function`, `switch_function`, `related_bias_pin`, `std_cell_main_rail` and `permit_power_down`.
- Pin: the related power, ground and bias pins, `power_down_function`, and the isolation, level shifter, always-on, retention and power gating attributes. A bus takes `related_power_pin`, `related_ground_pin` and `isolation_enable_condition`. The `ff` and `latch` groups take `power_down_function`; `ff_bank`, `latch_bank` and `statetable` ignore it with a note (`LIB0005`).

A table or attribute of the wrong type, arity or repeat is `LIB0007`; the shape of a `dc_current` table is `LIB0009`. The constructs of this area that the build does not store are still ignored with a note: `pg_setting_definition`, the ground voltage ranges, `switch_pin`, the save and restore conditions, `user_pg_type`, `physical_connection`, `is_insulated`, `tied_to` and the power rail of an operating condition (`LIB0005`).

## CCS timing, noise and power

The reader reads the groups of the three CCS characterization guides into the parse model: the output current templates and vectors, the compact CCS tables, the receiver capacitance tables, the noise stages (`ccsn_first_stage`, `ccsn_last_stage`), the dynamic current and switching groups, the `pg_current` tables, the intrinsic parasitics and capacitances, the leakage currents and the gate leakage. A vector group takes its `index_1` and `index_2` as one number each; compact rows must match the length of their `index_3`, and the `curve_y` of a curve must match its `curve_x` (`LIB0009`). A duplicate curve identifier is `LIB0007`. The multisegment receiver capacitances, the `ccs_retain_*` groups, `active_input_ccb`, `input_ccb`, `output_ccb`, the cell memory groups and the `event` group are ignored with a note (`LIB0005`) [@liberty-ug1, p. 547; @liberty-ug1, p. 553; @liberty-ug1, p. 661; @liberty-rm, p. 147]. No timer or library build uses the CCS data.

## OCV and statistical tables

The reader reads the `ocv_table_template`, `ocv_derate` and `ocv_derate_factors` groups, the 40 variation tables of a timing group (each name gives its statistic, its arc and its rise or fall) and the `sigma_type` of a table. A required part that is missing is `LIB0018`. A template with `variable_2` equal to `variable_1` is `LIB0024`. A `sigma_type` in a constraint table is an error (`LIB0004`) [@liberty-ug1, p. 704; @liberty-rm, p. 360]. The `timing_based_variation` groups with their `va_parameters` and the third variable of an `lu_table_template` are ignored with a note (`LIB0005`); a variation table that takes its axes from a template with three variables is not shape-checked.

## User-defined attributes

An attribute that the file declares with `define (name, group, type)` is ignored with a note (`LIB0005`) in that group and unknown (`LIB0006`) in any other. One such name is ours: `sc_comb_inputs` of an output `pin` or `bus`, a string with the names of the input pins and buses that the output reads in the same step, separated by white space. The stub views of the corpus have it. The equivalence check reads it ([memory black boxes](/design/equivalence-check/netlist/#memory-black-boxes)); the library build does not store it.

## include_file

An `include_file (name);` statement in a `library` or `cell` group is read as if the statements of the file stood at that place [@liberty-ug1, p. 31]. The reader opens no file: the caller gives a resolver (`read_with`). A read without a resolver that meets the statement is `LIB0022`. The statements of an included file must balance, so a file cannot close a group of the including file. The reference does not allow `include_file` inside an included file [@liberty-ug1, p. 31]; an `include_file` inside an included file is `LIB0026`. The limits of one read:

| Limit | Value | Code |
|---|---|---|
| `include_file` in an included file | none | `LIB0026`, naming both files |
| The main file, included again | none | `LIB0020`, naming the chain |
| Files opened | 4096, counting a file once per statement | `LIB0023` |
| Included text | 256 MiB, counted the same way | `LIB0025` |
| A file the resolver cannot open | none | `LIB0019`, naming the file and the reason |

The resolver for files on disk (`FolderIncludes`) takes a file name only, no path, looks it up in the folder of the including file and opens regular files that lie inside the folders of the Liberty files of the read, after links are resolved. The library build and the equivalence check use it. A diagnostic of an included file names that file with a span in it, and the folded notes are per path. The statement anywhere else is an unknown construct (`LIB0006`) and no file is opened.

## ECSM

ECSM groups are not read. None of the published references at hand describes them, so the inventory has no row for them, and a group of that kind is an unknown construct (`LIB0006`). A test fails when an ECSM row appears in the inventory, so the groups are implemented when a reference is added.

See the [Liberty coverage](/coverage/liberty/) and the codes with prefix `LIB` in the [code reference](/reference/codes/). Code: `crates/craft-liberty/src/`.
