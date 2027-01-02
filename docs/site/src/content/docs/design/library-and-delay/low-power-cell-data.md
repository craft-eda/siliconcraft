---
title: Low-power cell data
---

## Decision

Every compiled cell carries its low-power data, read from Liberty on the one path every library fact takes: Liberty text, the parse model (`craft-liberty`), the checks and mapping (`sc-libbuild`), the compiled library (`craft-db`, the `.sclib`). A consumer asks the master and never the parse model.

- Supply pins: each Liberty `pg_pin` is `supply` on the master pin of the same name, for every cell. It holds the `pg_type` (the ten values of the reference [@liberty-rm, p. 210]), the `voltage_name`, the voltage from the `voltage_map` of the same file [@liberty-rm, p. 39], the `pg_function` and `switch_function` as functions of the pins of the master [@liberty-ug1, p. 469], the related bias pin and `std_cell_main_rail`.
- Related pins: `related_power_pin`, `related_ground_pin` and `related_bias_pin` [@liberty-rm, p. 209, p. 269, p. 270] are pin indices of supply pins. A supply pin of the wrong kind is an error (`LB0132`); a name that is no `pg_pin` of the cell or no pin of the macro is a warning (`LB0145`), because real I/O files relate pins to names the cell does not have. Either way the pin keeps no related pin and says so.
- Default conditions: a `default_operating_conditions` name that no `operating_conditions` group of the build has is a warning (`LB0146`) and no default is stored [@liberty-rm, p. 72].
- Power-down functions: `power_down_function` [@liberty-rm, p. 267] is a function of the pins of the master, supply pins included.
- Pin roles: the enable and data pins of isolation and level shifter cells [@liberty-rm, p. 259, p. 260], retention and power gating pins [@liberty-rm, p. 281, p. 282], the `isolation_enable_condition`, the save and restore actions, the always-on flag, the voltage ranges and `input_signal_level`. An isolation cell has one enable pin and at least one data pin (`LB0133`); a level shifter has a data pin (`LB0134`); a pin has one role (`LB0140`).
- Ranges: a pin range overrides the cell range for that pin [@liberty-rm, p. 122; @liberty-ug1, p. 410] and the note `LB0136` says so.
- Cell data: the retention condition, the power cell types and the macro, decap, tap and antenna diode flags. A flag that disagrees with the LEF class is a warning (`LB0137`) and the LEF class stays the class of the master.
- Operating conditions: the groups with their voltages in volts, the process label, the calculation mode, and the default name [@liberty-rm, p. 72].

The supply pins of a cell are also the implicit supply ports that the UPF reader sees for that cell (see [power intent](/design/power-intent/)). `Master::special` stays the list of cell roles that synthesis reads. The I/O cells read their supply data from these fields (`PinPad` keeps the pad marker, the drive current, the levels and the Liberty file).

A `pg_pin` without `pg_type` (`LB0138`) or with a value the reference does not list (`LB0139`) is an error, because the reference gives no default [@liberty-rm, p. 210].

## Evidence

- sky130 high-density cells: 435 `primary_power`, 428 `primary_ground`, 428 `nwell`, 422 `pwell` and 16 `backup_power` supply pins, 11 isolation cells with one enable and one data pin each, 7 level shifters with cell ranges and one data pin each, 454 power-down functions.
- ASAP7: 404 primary supply pins, 113 pins with `input_signal_level`, 202 pin power-down functions.
- The pad ring tests of the sky130 and IHP I/O kits and the pinned reference pad test pass.
- The `.sclib` round trip keeps every field (`sclib_round_trips_the_low_power_data`).

## Parser check

The crate `liberty-parser` (0.3.0, MIT) gives a generic tree without spans, codes or a construct table, and depends on `nom` 5 and `indexmap` 1.9. We keep our reader: it needs spans for diagnostics, a classification of every construct and the units of the file.

## Revisit when

A maintained crate gives spans and a classification of constructs. A timer or a power flow needs the CCS, ECSM or OCV data in the compiled library: its compiled form is then decided with that consumer.
