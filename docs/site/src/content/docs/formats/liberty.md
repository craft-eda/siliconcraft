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

See the [Liberty coverage](/coverage/liberty/) and the codes with prefix `LIB` in the [code reference](/reference/codes/). Code: `crates/sc-liberty/src/`.
