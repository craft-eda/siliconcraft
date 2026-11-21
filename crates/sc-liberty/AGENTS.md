# sc-liberty

## Purpose

Layer 1, see `xtask/layers.toml`. The Liberty reader: a statement scanner (`scan.rs`), the parse model (`model.rs`), the typed reader (`read.rs`), function expressions (`expr.rs`), the construct table (`constructs.rs`), the inventory of the published references (`data/liberty-inventory.tsv`) and the codes `LIB0001` to `LIB0017` (`codes.rs`). It has no database: `sc-libbuild` maps the parse model into library data.

- Depends on `sc-api`, `sc-format` (spans, `ReadResult`, `check_len`, `MAX_DEPTH`, the construct table helpers) and `sc-text` (`Num`), and on `winnow`. It does not depend on `sc-io`, not even as a dev-dependency (layer 2): the tests take the kit paths from `sc-testdata` (dev-dependency). The checker crates (`sc-equiv-*`) may use this crate.
- Codes use the prefix `LIB`, in `CODES`.
- The `testing` feature exposes `fuzz` (the entry points and seeds for the `fuzz/` crate and `sc-libbuild`).
- Design page: `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the inventory is in the construct table (`constructs.rs`) as supported, ignored with a note, or error, and every row has an inventory entry. The inventory cites suite R-2020.09 (Reference Manual and User Guide Volume 1) and the three CCS characterization guides by printed page and section heading; a physical library file (User Guide Volume 2, `phys_library`) is rejected with `LIB0010` and not inventoried, apart from the two `top` rows that name its first group. Rows the references do not list are `extra` entries with a reason.
- `tests/it/keywords.rs` and `cargo xtask coverage` check that inventory entries and construct rows match in both directions. When local copies of the Liberty references exist (`SC_LIBERTY_REFS`, or `.scratch/refs/liberty` of a parent directory), `tests/it/keywords.rs` also checks that every UG1, UG2 (`top`), CCST, CCSN and CCSP row cites a page that holds its name and a heading of the document.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`LIB0005`, `LIB0006`).
- Nesting is capped at `MAX_DEPTH`; deeper input gives `LIB0002`. Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets.
- Liberty I/O data is read: cell `pad_cell`, `is_filler_cell`, `dont_touch`, `bond_pads`; pin `is_pad`, `drive_current`, `related_power_pin`, `related_ground_pin`, `input_voltage`, `output_voltage` (the names of groups); `pg_pin` `voltage_name` and `is_pad`; library `voltage_unit`, `current_unit`, `voltage_map` and the `input_voltage` and `output_voltage` groups (`Library.voltage_maps`, `input_voltages`, `output_voltages`; values in the file's own units, converted by `sc-libbuild`). Tests on the sky130 and IHP I/O files are in `sc-libbuild` (`tests/it/io_cells.rs`); the reader reads them unmodified.
- Liberty `type`, `bus` and `bundle` groups are read (`Library.types`, `Cell.buses`, `bus_naming_style` at library and cell level); the reader does not expand them, `sc-libbuild` does. A `bus` or `bundle` takes the rows of `pin` for every name it has no row of its own for (`constructs::find`; Reference Manual p129-130 and p136-138). Tests on the efabless sky130 SRAM macros read their files unmodified (`tests/it/sram_macros.rs`, needs `SC_SKY130_SRAM`).
- Liberty `wire_load` groups, `default_wire_load`, `default_wire_load_mode` and `wire_load_selection` groups are read (`Library.wire_loads`, `default_wire_load`, `default_wire_load_mode`, `wire_load_selections`); `fanout_length` takes two to five numbers and keeps the fanout and the length, and its fanouts must increase (`LIB0013`); `default_wire_load_mode` is `top`, `segmented` or `enclosed` (`LIB0014`); `pulling_resistance_unit` is read. `wire_load_table`, `interconnect_delay` and the `k_*` wire factors are ignored (`LIB0005`).
- Library design rules: `default_max_transition`, `default_max_capacitance`, `default_max_fanout`, `default_fanout_load` and the pin attributes `max_fanout` and `fanout_load` are read (they reach `Library::design_rules` and `MasterPin` through `sc-libbuild`).
- `test_cell` (its `ff` and `pin` groups with `function`, `signal_type`, `test_output_only`, `direction`) and `signal_type` and `test_output_only` of a cell pin are read (`Cell.test_cell`, `Pin.signal_type`); a `signal_type` word outside Reference Manual R-2020.09 p274 is `LIB0017`. The other groups of a `test_cell` are ignored with a note. `sc-libbuild` (`scan.rs`) turns them into scan roles.

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite. A value not given is stored as `None`, or as a published default with a note.
- If the published reference is not available locally, write nothing from memory. Open an issue for the gap.
- Diagnostics carry codes and spans, and notes are folded.
- Do not add a dependency on `sc-db` or `sc-io` here: the equivalence checker reads this crate.
- The tests of `keywords.rs` repeat three helpers of `sc-io` (`cites_page`, `squeeze`, `has_name`) because a format crate has no shared test crate.
