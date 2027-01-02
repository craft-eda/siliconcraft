Compiled library model and the `.sclib` file format.

A compiled library is the immutable result of a lib build. The model types live in
[`model`]; the file format lives in [`mod@format`].

# File layout

All integers are little-endian.

| Offset | Field | Size |
| --- | --- | --- |
| 0 | magic `SCLIB\0\0\0` | 8 |
| 8 | format version | 4 |
| 12 | input hash | 32 |
| 44 | body blake3 | 32 |
| 76 | body length | 8 |
| 84 | metadata length | 4 |
| 88 | metadata (postcard) | metadata length |
| after | body (postcard of `Library`, then that of `LibraryExtra` and of the wire model if it has one of them) | body length |

The body is the postcard encoding of `Library`. The metadata block holds the tool
version and the input paths. It is outside the body hash, so the same output built by another
tool version or from another path has the same body digest.

# Hashes

A library has two hashes with different jobs.

The input hash is the build cache key. It hashes the build inputs, not the output. It is the
blake3 of the tag `sclib-input\0`, the format version, each input file (role byte, length,
bytes), the lib-build knob bytes (length, bytes) and the tool build id (length, bytes). The
inputs are the Liberty file, the technology LEF and the cell LEF files; the cell LEF files are
sorted by their blake3 digest, so their order does not matter. Paths are never hashed. The
caller supplies the build id: the crate version, the git commit and a dirty flag. The format
version is 1 and the format is not stable, so there is no manual algorithm version; any
change to the tool gives a new input hash.

The identity of a library is its body digest: the blake3 of the body bytes, stored in the
header as `body blake3` and returned by `Library::digest`. Designs and checkpoint hashes name a
library by this digest. A new tool build changes the input hash, but if the output bytes do not
change, the digest does not, so nothing downstream is invalidated. The design page "Library
identity and caching" gives the reasons.

# Format version

The format version is 1; the format is not stable. `FORMAT_VERSION` stays at 1 and a
format change updates the golden files. A file written in another layout still passes the
version check; its body matches its hash but does not decode, which is `SCL0011` (rebuild it
with `siliconcraft lib build`).

# Reading

`decode` checks the magic, the version, all lengths and the body hash, decodes the body,
runs `Library::validate`, and checks that encoding the decoded value gives the same
bytes. `encode` runs `Library::validate` first, so it never writes a file that `decode`
rejects. `encode` serialises the body straight after the header and the metadata, then fills
the header, so it holds one copy of the file.

# Shared arc records

A `TimingArc` holds its tables and its fit behind an `Arc`. The file stores them inline, once
per arc, so sharing is not visible in the bytes: arcs with equal records give the same bytes
whether they share a record or not. `ArcInterner` makes equal arcs share the first record seen,
comparing records by their postcard bytes, so two records that differ in any bit (such as `0.0`
and `-0.0`) stay separate. `decode` and the lib build share records this way, and the synthetic
build creates one record for all its arcs. The interner lowers the resident size of a library after `decode`, not the peak during it:
`from_bytes` has already built every copy of every record when the sharing starts. The synthetic
build never builds the copies, so its peak drops too. The design page "Bookshelf masters" has
the measurements.

# Units

Time is `f64` ps, capacitance `f64` fF, resistance `f64` kOhm, voltage `f64` V, leakage power `f64` nW and
internal energy `f64` fJ. Per-length values are
`r_kohm_per_um` and `c_ff_per_um`. Coordinates are `i32` DBU. The routing data (`route`: vias, via rules
and the rules of each layer) keeps lengths in DBU and areas in `f64` square microns. Every stored `f64` is
finite and `-0.0` is stored as `0.0`.

# Sequential cells

A master with `seq` is a flop (`ff` group), a latch (`latch` group) or an integrated clock gate.
A flop or latch always has `clocked_on` and `next_state`. A clock gate has them only when its cell
has an `ff` or `latch` group; otherwise both are `None`.

`clear_preset_var1` and `clear_preset_var2` hold the Liberty values of the same names (Liberty RM
R-2020.09 p158, Table 10 for an `ff` group; p184, Table 14 for a `latch` group): the value the first and the second state variable take while `clear` and
`preset` are both active, one of `Low` (`L`), `High` (`H`), `NoChange` (`N`), `Toggle` (`T`) and
`Unknown` (`X`). A group that does not give one stores `None`, not a default. Another word is
`LB0127` and the group is not stored. The manual wants both controls when a value is given and a
value when both controls are given (p161, p184); the build stores the group as given and reports
`LB0128` when they do not go together.

The lib build reads Liberty `clock_gating_integrated_cell` into the kind `ClockGate` and a
`ClockGate` record (Liberty RM R-2020.09 p103 to p105 and p234 to p235):

- `latch_based`, `edge`, `test` and `observability` come from the strings of the value:
  `latch` or `none`, `posedge` or `negedge`, `precontrol`, `postcontrol` or `control`, and
  `obs`.
- `clock`, `enable`, `out`, `test_pin` and `obs_pin` are the pins that carry
  `clock_gate_clock_pin`, `clock_gate_enable_pin`, `clock_gate_out_pin`,
  `clock_gate_test_pin` and `clock_gate_obs_pin`. Clock, enable and out are required. The test
  and observability pins are the tagged pins; a tag that disagrees with the value is `LB0048`.

A cell whose declaration is not stored as a clock gate has no `seq`: the value `generic`
(`LB0046`), a malformed value (`LB0044`), a missing or repeated role (`LB0045`) or a role on a pin
of the wrong direction (`LB0049`). Clock-gating attributes without the value, the non-integrated
gates of the reference, are not stored and the cell keeps its ordinary logic (`LB0047`).

`validate` checks that `kind` is `ClockGate` exactly when `clock_gate` is present, that a flop or
latch has both functions, that the pin indices are in range, distinct and of the right direction
(inputs for clock, enable and test; outputs for out and observability), that `control` goes with
a latch-free cell and `precontrol` and `postcontrol` with a latch, and that observability logic
comes with test control.

A flop that is a scan flop has `scan` (`ScanRoles`): `scan_in`, `scan_enable` and `scan_out` are pin
indices (inputs, inputs, an output, all distinct), `enable_active_high` is the active level of scan
enable, `inverted` says that the scan out shows the complement of the scan in value, and
`functional_next_state` is the next state at the inactive level of scan enable. `source` is
`TestCell` (roles from `signal_type` on the pins, `test_cell` first) or `Function` (found by
simulating the next state; the lib build notes it with `LB0130`). `validate` checks that only a flop
has `scan`, the indices and directions, and the function.

# I/O cells

A master has `io` (`MasterIo`) when its LEF class has a kept subclass (`PAD INPUT`, `PAD OUTPUT`,
`PAD INOUT`, `PAD POWER`, `PAD SPACER`, `PAD AREAIO`, `COVER BUMP`, the four corner subclasses of
`ENDCAP`) or when it is a cell of class `PAD`, `COVER` or `ENDCAP` with a Liberty `pad_cell`,
`is_filler_cell`, `dont_touch` or `bond_pads`. The pins of such a cell have `pad` (`PinPad`) when
Liberty gives `is_pad`, `drive_current` or an `input_voltage` or `output_voltage` group, and
every supply pin of such a cell has it, with the index of its Liberty file (`source`). Voltages
are volts and the drive current is mA, resolved in the Liberty file of the cell. The supply data
of the pins is in the low-power data of every cell (next section). `validate` checks that every
number is finite and that a pin has pad data only in a cell with `io`. The roles of the cells are
not stored: `Library::io_cells` derives them (design page "I/O cell roles").

# Low-power data

Every cell has its low-power data, not only I/O cells. A Liberty `pg_pin` is `supply`
(`PinSupply`) on the master pin of the same name: `pg_type` (`PgType`, the ten values of the
reference), `voltage_name`, the voltage in volts from the `voltage_map` of the same Liberty file,
`pg_function` and `switch_function` as functions of the pins of the master, `related_bias`,
`std_cell_main_rail`, `direction` and `permit_power_down`. A pin has `related` (`RelatedPins`:
`power`, `ground` and `bias`), the pin indices of the supply pins its `related_power_pin`,
`related_ground_pin` and `related_bias_pin` name; each is a pin of the master with a supply of the
matching kind (a power, ground or well `pg_type`). A pin has `power_down` (`power_down_function`
over the pins of the master, supply pins included) and `low_power` (`PinLowPower`): its role
(`PinRole`: isolation enable or data, level shifter enable or data, retention, power gating), the
`always_on` flag, the voltage ranges in volts, `input_signal_level` and `output_signal_level`, the
`isolation_enable_condition`, the save and restore actions and the other pin attributes. A master
has `low_power` (`MasterLowPower`): the cell ranges (a range of the pin overrides that of the cell,
Reference Manual R-2020.09 p122), the retention condition, the power cell and power gating cell
types and the macro, decap, tap and antenna diode flags. `Master::special` stays the list of the
cell roles that synthesis reads. The library has `operating_conditions` (voltages in volts, in file
order, a name two files give with the same values once) and the first
`default_operating_conditions`. `validate` checks that every number is finite, that every function
and pin index is in range and that a related pin is a pin with a supply of the matching kind.

# Antenna data of pins and layers

`MasterPin.antenna` (`PinAntenna`) holds the antenna statements of the LEF pin (LEF/DEF 6.0 p64 to
p67), areas in square microns and layers as IDs. `diff_area`, `partial_metal_area`,
`partial_metal_side_area` and `partial_cut_area` are lists of (layer, area); a layer of `None` is
the statement without `LAYER`, which applies to all layers. They do not depend on the oxide model.
`models` has one entry per oxide model in order of first use: `gate_area` (like the lists above)
and the cumulative ratios `max_area_car`, `max_side_area_car` and `max_cut_car` (always with a
layer). A list has at most one value per layer; the later statement of the LEF wins, and a pin
given twice in the LEF joins its data.

`LayerRules.thickness_um` is the `THICKNESS` of a layer in microns (not DBU: a side wall area is
the perimeter times the thickness and stays in square microns). The ratios and tables of the
layer are in `LayerRules.antenna`, one entry per oxide model.

`validate` checks that the antenna layers are in range, every value is finite and not negative,
each list has one value per layer, the oxide models are 1 to 32 and distinct, and that the
thickness is not negative.

# Mask data

A mask number is the `MASK maskNum` of the LEF. `Layer.masks` is the number of masks of a layer,
at least 2, and `None` for a layer without the statement, which has one mask. `Shape.mask` is the
mask of a shape of a pin, an obstruction or a via, from 1 to the count of its layer; `None` is a
shape with no mask, which is not mask 1. `Library.fixed_mask` and `Master.fixed_mask` are
`FIXEDMASK` of the library and of the macro. `Library.mask_shift` holds the library
`LAYERMASKSHIFT` statements (layers and `MACROCLASS` classes) and `Master.mask_shift` the layers of
the macro property, ascending. `LayerRules.eol_keepout` holds the clauses of each keep-out rule
in `EolKeepOut.clauses`, and `LayerRules.line_end_gaps` the `LEF58_LINEENDGAP` conditions. The
mask clauses of rules are `EolKeepOut.mask`, `LineEndGap.mask`,
`CutSpacingTable.same_mask` and the fields of the routing spacing tables.

`validate` rejects a layer count below 2; a mask of a shape or of a rule that is 0 or above the
count of its layer; a fixed via with masks on some of its cuts only; a shift statement without a
layer or with a layer out of range; and a macro shift list out of range or not ascending. It
allocates nothing by a count of the file.

`Library.rcx_rules` holds the extraction pattern tables of the technology (`craft_rcx_rules::Rules`,
the `OpenRCX` rules file read by the build), or `None`. The tables are stored as read (header,
section counts, tables and rows; floats by their bits) and the lookup index is built again on
load. `Library::rcx_rules` returns them with no further parsing. `validate` rejects tables
whose metal count differs from the number of routing layers, a table of a metal outside
`1..=layer_count` and a row value that is not finite.

`Library.rc_model` is the model of the wires and vias, or `None`. It is no field of the encoding of
`Library`: a library with one has, behind it in the body, the choices of the build (corner,
temperature, track fill, the name of each routing layer in the file) and the bytes of the
interconnect model file. So a library without one has no byte for it. The file is read on load;
`validate` checks the choices and that the file has a layer for each name.

`Library.extra` has the parts that few technology files give: for a routing layer the width of a wire
against its direction where that is more than the default width, and for a cell which of its
obstructions are for the router only. It is stored like the wire model. `validate` checks that its
layers, cells and obstructions exist and ascend.

# Routing spacing tables

`LayerRules.routing_spacing_tables` holds the `LEF58_SPACINGTABLE` tables of a routing layer, in
file order, apart from the classic `spacing_tables`. A `RoutingSpacingTable` has
`wrong_direction`, `same_mask`, `except_eol` and `kind`: `ParallelRunLength` (`lengths`,
`widths`, `spacing` row by row, `except_within` for each row), `TwoWidths` (`mask`, `rows`) or
`DirectionalSpanLength` (`exact_span_lengths`, `prl`, `rows` of `SpanLengthRow`). Run lengths
may be negative. The meaning of each field is in the documentation of the types in
`craft_db::library`; the mask fields are stored and not interpreted.

`validate` rejects a table that is empty or of the wrong size, run lengths, widths or span
lengths that are not ascending, spacings that decrease along a row (and, for `TwoWidths`, down a
column), a negative value other than a run length, a reversed `EXCEPTWITHIN` range, and a mask of
0 or one given with `SAMEMASK`. The spacings of `ParallelRunLength` may decrease down a column: a
query must not assume an order there.

# Vt class

`Master.vt_class` is the Vt class label that the build input declares for the Liberty file the
cell comes from (`lib.build` `vt_classes`, one label for each Liberty file), `None` when the build
declares none. The label is a name only. It says nothing about speed or leakage, and a reader
orders classes by the data of the cells (leakage, delay), never by the text. Where the cell LEF
files have implant layers (`TYPE IMPLANT` obstructions), the classes they give and the declared
labels must name the same classes (`LB0159`); a library with neither has one class.

# Power data

`Library.nom_voltage_v` is the supply voltage of the library in volts (`nom_voltage` times the
`voltage_unit`), `None` when the library gives none. Nothing assumes a voltage. `Master.leakage_nw`
is the `cell_leakage_power` in nW. When the cell gives none, or a negative value, it is the
`default_cell_leakage_power` of the Liberty file (Liberty User Guide Volume 1, R-2020.09, p304 and
p307). It is `None` when neither is given (not zero).
`Master.leakage_states` has one `LeakageState` per `leakage_power` group, in file order: `when`, the
condition as a `Function` over the pins of the cell (inputs and outputs), `value_nw`, the value in
nW, and `pg_pin`, the supply pin the group names in `related_pg_pin` as a pin index of the master
(`None` when it names none). A group without `when` is the constant true function. The entries need
not cover every state; the reader of the library decides what the uncovered states take. The
conditions of the groups of one supply pin must be exclusive (User Guide p306); the build warns of
an overlap (`LB0124`) and keeps the groups as they are. A `leakage_power` group with a `mode` holds
for one mode of the cell and is not stored (`LB0122`). A group whose `related_pg_pin` is not a pin of
the master (a LEF without supply pins) is stored with `pg_pin` `None`, as a group of an unknown
rail, and the build warns (`LB0125`): power data is never dropped for a missing supply pin. A cell
that took the `default_cell_leakage_power` is counted in a note (`LB0126`).

`MasterPin.internal` has one `InternalPowerArc` per `internal_power` group, in file order: `related`
(the related pins of the group as a list of pin indices, in file order and without repeats; empty when
the group has no `related_pin`, as for an input pin or an output whose power is not tied to one
input), `when` as a `Function`, `pg_pin` (the `related_pg_pin` of the group as a pin index of the
master, `None` when it names none), and the energy per transition in fJ for a rising (`rise`) and a
falling (`fall`) transition of the pin. A group with only one of the two tables keeps the other as
`None`: the reference requires both (Liberty Reference Manual R-2020.09, p306, User Guide p330 and
p333), the build warns (`LB0123`) and the reader of the library takes the energy of the missing edge as 0. A group with several related pins is one entry with one table, never
one copy per pin. A `power` table, which holds for both edges, is stored as the same table in both. A
group with no table is not stored; a group whose related pins are all unknown is not stored either
(`LB0115`).

The rule for combining the entries of a pin: a group counts once per transition of the pin, whatever
the number of its related pins, and the groups of different supply pins add up (Reference Manual
p301 to p304: the power is given per power and ground pin). The energy of a transition is the table of the group (read at the input
slew and the output load) and the transitions of the pin are counted once for all the groups that
hold: the group is weighted by the share of the output transitions it causes, not once for each
related pin. The reader of the library decides how the shares and the `when` conditions are
resolved; the library only keeps the group.

Units are converted on read. The leakage unit is `leakage_power_unit`, a power of ten times pW, nW,
uW, mW or W; a file with leakage and no unit has none stored (`LB0108`, `LB0109`). The energy unit
of the internal power tables is the unit of switching energy, `C V^2`: the `capacitive_load_unit`
with its multiplier times the square of `voltage_unit`. The Liberty User Guide Volume 1, R-2020.09
(p331 to p332) requires the units of internal power to be the derived units of switching power
from the capacitance unit and the voltage unit; the multiplier is part of the capacitance unit, as
it is for the capacitance axes and pin capacitances of the same file. So 1 pF at `1V` is 1000 fJ and
`capacitive_load_unit (10, ff)` at `1V` is 10 fJ. A file without `voltage_unit` takes 1V, the
published default (`LB0110`); an unsupported `voltage_unit` is `LB0094` and the file keeps its
leakage but no internal power and no voltage.

A power table has one or two axes, `TableVar::InputSlewPs` (`input_transition_time`) and
`TableVar::LoadFf` (`total_output_net_capacitance`), in the order of the template. A table with
three axes (a `power_lut_template` of three variables) is not compiled yet: the whole group is not
stored and the build reports `LB0112`; no axis is ever dropped from a table. Tables that name no usable
power template are `LB0118`, indexes that do not fit the template `LB0119` and a wrong number of values
`LB0120`; a `power` table together with `rise_power` or `fall_power` is `LB0114`. A template variable
that is neither axis, such as `equal_or_opposite_output_net_capacitance`, is `LB0113` and the group
is not stored either. A power template and a timing template of one name are different templates.
`validate` checks that every number is finite, the pin indices are in range, the functions are
well formed, each arc has a rise or a fall table and the tables are well formed.

# SDF conditions and pulse groups

`TimingArc.sdf` is `None` for an arc whose Liberty timing group gives none of `sdf_cond`,
`sdf_cond_start`, `sdf_cond_end` and `sdf_edges`, and an `SdfCond` otherwise (Liberty Reference
Manual R-2020.09, p320, p327 and p328). `cond`, `cond_start` and `cond_end` are the texts as
written, in the syntax of the Standard Delay Format; the build does not parse them. `edges` is
one of `noedge`, `start_edge`, `end_edge` and `both_edges`, or `None` when the group does not
give it (the published default is `noedge`). A group with several related pins gives each of its
arcs the same value. The `when` condition of the arc is a separate field. A group that the build
skips (`LB0017`, an unstored `timing_type`) takes its SDF attributes with it.

`MasterPin.pulse` (`PinPulse`) has one `MinPulseWidth` per `min_pulse_width` group and one
`MinPeriod` per `minimum_period` group of the pin, in file order (R-2020.09, p311 to p315):
`high_ps` and `low_ps`, or `period_ps`, in ps and `None` when the group does not give the value,
the `when` condition and the `sdf_cond` text as written. A negative value is left out (`LB0147`).
The `mode` attribute of these groups is not stored. `validate` checks that every value is finite
and not negative.

# Thresholds and source units

`Library.thresholds` is meaningful only for `DelayKind::Liberty`; a `DelayKind::Unit` library and a
`DelayKind::None` library (built from LEF alone: no master has an arc) store the published defaults. It holds the Liberty thresholds in percent of the supply swing and the slew
derate: input and output thresholds, lower and upper slew thresholds (each for rise and fall) and
`slew_derate_from_library`. A value the Liberty source does not set holds the default of the
Liberty RM R-2020.09 (50, 20 and 80 percent, derate 1.0). `MasterPin.thresholds` holds the six
pin-level attributes the reference lists (input rise and fall, lower and upper slew rise and
fall) as `Option<f64>`, and the output thresholds and the slew derate of the Liberty file of the
cell when it differs from the first file of the build; a set value overrides that attribute of the
library, the others come from `Library.thresholds`. `Library.source_units` holds one Liberty time unit in ps and one
capacitance unit in fF, and is `None` for a library without a Liberty source.

`validate` checks that every percentage is strictly between 0 and 100, that the lower slew
threshold is below the upper one for each edge (for a pin, with the library value for the
attribute it does not set; equal is refused) and that the derate, also one a pin carries, is in (0, 1]. A percentage or
derate out of range is `SCL0009`, an unordered pair of slew thresholds is `SCL0010` and a
number that is not finite is `SCL0007`. A source unit must be positive.

# Driver waveforms

Each arc can carry a driver waveform per output edge (`Nldm.rise_wave`, `Nldm.fall_wave`, a
`DriverWaves`): the output as a current into the load, sampled on a grid of input slew and load.
It is the one record the timer reads a driver through. `source` (`Ccs` or `Fit`) only says where
the numbers come from.

- `slew` (ps) and `load` (fF) are strictly increasing axes. `levels` are strictly increasing
  fractions of the swing, all inside (0, 1), one set per record. `swing` (V) is positive.
- `time` (ps) and `current` (mA, into the load; the sign of the library, so negative for a falling
  output of a CCS record) have one value per slew, load and level, row-major
  in that order. `time` is the time at which the output has made the level, on the time axis of the
  vector of its own point. `reference` (ps) has one value per slew: the time at which the input
  crosses its input threshold.
- `rise_wave_why` and `fall_wave_why` (`WaveAbsent`) say why an edge has no waveform of the first
  choice. A waveform whose source is `Fit` must have one. `FitNoSolution` carries the indices (input
  slew axis, load axis) of the first grid point of the delay table at which the fit failed; the edge
  then has no waveform.
- `validate` checks that every number is finite and not `-0.0`, the axes and levels, the lengths
  and the swing. `DriverWaves::normalise_zeros` writes the canonical zero for a builder.
- The records are part of `Nldm`, so equal records share like the tables do.

# Fitted delay model

Each arc can carry a fit per output edge. The decision and its evidence are on the design page
"Cell delay model".

Delay is the plane `d = a + b*h + c*s + e*ln(s)`. `h` is the gain, the load over the
capacitance of the arc's `from` pin (`Master::gain_cap_ff`: for a `from` pin that is an output, whose
`cap_ff` is 0, the smallest positive input capacitance of the cell). `s` is the input slew in ps. The output slew is the plane
`s_out = f + g*h + k*s`, with `s` the same input slew (`k` is 0 when the transition table has no
input-slew axis).

Sampling, per arc and edge, from the NLDM tables:

- Gains `h_i = gain_min + gain_step*i`, `i = 0..gain_samples`.
- Slews `s_j = S_ref * slew_lo * (slew_hi/slew_lo)^(j/(slew_samples-1))`, log spaced.
- A point outside the table axes is clipped to them. `clamped` counts these points.
- Delay and transition values are bilinear interpolations of the tables.
- The solver is Householder QR in f64, with sums in sample order (gain major). The
  logarithm and power are `libm`, so the fit is bit-reproducible across hosts.

`S_ref` is the reference slew, stored in `Library.ref_slew`. It is the fixed point of the
smallest inverter (smallest input capacitance, then smallest area, then name) driving 4 times
its input capacitance: `s = mean(rise_transition(s, load), fall_transition(s, load))`. A
library whose smallest inverter is missing or has no usable transition tables (only that
inverter is checked) uses the median input-slew axis
value of its delay tables (warning `LB0031`). A fixed point that is not reached in 20
iterations is error `LB0032`.

Fit knobs, hashed into the input hash. Provenance: measured.

| Knob | Default |
| --- | --- |
| `gain_min` | 0.5 |
| `gain_step` | 0.25 |
| `gain_samples` | 16 |
| `slew_lo` | 0.25 |
| `slew_hi` | 8.0 |
| `slew_samples` | 9 |
| `log_term` | true |

The reference method `fo4_smallest_inverter` is a constant, not a knob. Its name is hashed with
the knobs.

Guard: if `c + e/s` is negative at either end of the table's slew axis, the edge is refitted
without the log term (note `LB0033`). A final fit with `b < 0`, or `c < 0` without a log term,
is kept and reported (warning `LB0034`). An edge with no transition table gets no output slew
fit (note `LB0035`). Too few distinct sampled slews drop the slew terms or the log term (note
`LB0036`). One load point gives `b = 0` (warning `LB0009`). `C_in <= 0` gives no fit
(`LB0010`, or `LB0083` for an arc from an output pin). A constant table, a table without a load axis, or no `cell_rise` and no
`cell_fall` gives no fit (note `LB0027`). An arc with one of the two tables gets a fit for that
edge only. A table value or axis point that is not finite (`LB0007`), above 1e9 in magnitude
(`LB0030`) or a malformed table (`LB0015`) gives an error and no fit; no value is replaced by 0. A
delay table that is all zero gives no fit (note `LB0027`). Arcs between the same pins with
different conditions or senses are separate arcs and are all fitted. Every build ends with one
note `LB0043` with the fit quality: the number of fitted edges, the median, 90th percentile and
largest `rms_ps`, the share of edges with `max_ps <= 5` and the number of guard refits.

`FittedDelay.rise` and `.fall` are optional. `validate` checks that an arc's fit has at least one
of them (exactly one is valid, for an arc with one delay table) and that a slew fit
(`rise_slew`, `fall_slew`) is set only when the delay fit of its edge is.

Queries on `Fit`:

- `delay_ps(h, s)` is the plane. `s` is clipped to `[slew_lo_ps, slew_hi_ps]`, the same
  clipping the samples use, so the result is finite for any `s`, including 0. The gain is not
  clipped. `s` is the slew of the input transition that causes this output edge: for a
  negative-unate arc, `rise` is indexed by the input fall slew.
- `at_slew(s)` is the line `p + g*h` with `p = a + c*s + e*ln(s)` and `g = b`, for sizing
  loops. It clips `s` the same way.
- `SlewFit::slew_ps(h, s)` is the output slew plane. It does not clip `s`; `Fit::clip_slew(s)` clips to
  `[slew_lo_ps, slew_hi_ps]` as `delay_ps` does, and the timer reads the plane at the clipped slew.

A library whose delay tables all lack a slew axis has no reference slew (`ref_slew` is
`None`). Its arcs get `a + b*h`, the slew range `[0, 0]` and note `LB0036`.

A synthetic library has unit-delay arcs with `c = 0`, `e = 0`, no log term, `samples = 0`, the
slew range `[0, 0]` and the output slew `f = g = 0`. Its `ref_slew` is `None`.

`validate` checks that every fit value is finite, `rms_ps >= 0`, `max_ps >= rms_ps`,
`0 <= slew_lo_ps <= slew_hi_ps`, `gain_lo <= gain_hi`, `e_ps == 0` without a log term, that a
log term has `slew_lo_ps > 0`, and that a fit with the slew range `[0, 0]` has `c = e = 0`.
