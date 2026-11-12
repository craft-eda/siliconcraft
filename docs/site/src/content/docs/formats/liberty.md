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

The reader reads the `wire_load` groups (`area`, `capacitance`, `resistance`, `slope` and the `fanout_length` pairs [@liberty-rm, p. 94]), `default_wire_load`, `default_wire_load_mode` and the `wire_load_selection` groups with their `wire_load_from_area` entries [@liberty-rm, p. 96]. The three statistics a `fanout_length` may carry after the length are read and dropped. The `pulling_resistance_unit` is read too (`1ohm`, `10ohm`, `100ohm` or `1kohm`; another value is `LB0087` in the library build), because the reference gives the `resistance` of a group no unit. A `default_wire_load_mode` other than `top`, `segmented` or `enclosed` is `LIB0014`. The fanouts of a group must increase (`LIB0013`); the lengths are kept as written and need not. The library build keeps the groups in the compiled library with the capacitance in fF; lengths, resistance and area stay as written. A `default_wire_load` that names no group is `LB0086` and gives no default. `wire_load_table`, `interconnect_delay` and the wire scale factors (`k_*_wire_cap`, `k_temp_rise_wire_resistance`) are ignored with a note each (`LIB0005`).

See the [Liberty coverage](/coverage/liberty/) and the codes with prefix `LIB` in the [code reference](/reference/codes/). Code: `crates/sc-io/src/liberty/`.
