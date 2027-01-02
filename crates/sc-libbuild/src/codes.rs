//! Diagnostic codes of the lib build.

use craft_api::diag::{Code, CodeInfo};

/// A unit is missing or not supported.
pub const LB0001: Code = Code::error("LB0001");

/// A length (a LEF or Bookshelf coordinate) is not a whole number of DBU.
pub const LB0002: Code = Code::error("LB0002");

/// A Liberty cell has no LEF macro.
pub const LB0003: Code = Code::error("LB0003");

// `LB0004` (a signal pin in only one of Liberty and LEF) is retired and never reused: `LB0174`
// leaves such a cell out of the library.

/// A cell or macro name appears twice.
pub const LB0005: Code = Code::error("LB0005");

/// The tech LEF has no `DATABASE MICRONS`, or a cell LEF value does not divide it.
pub const LB0006: Code = Code::error("LB0006");

/// A value is not finite.
pub const LB0007: Code = Code::error("LB0007");

/// A cell has no logic function (statetable).
pub const LB0008: Code = Code::warning("LB0008");

/// A delay fit is degenerate: one distinct sampled load (slope 0), or a singular least squares
/// problem (no fit).
pub const LB0009: Code = Code::warning("LB0009");

/// A pin has zero input capacitance.
pub const LB0010: Code = Code::warning("LB0010");

/// A routing layer has no resistance or capacitance.
pub const LB0011: Code = Code::warning("LB0011");

/// Macros exist in LEF only (fill and tap cells).
pub const LB0012: Code = Code::note("LB0012");

/// A layer or site name is unknown.
pub const LB0013: Code = Code::error("LB0013");

/// The Bookshelf scale is 0.
pub const LB0014: Code = Code::error("LB0014");

/// A table is malformed: its `values` count does not match its index lengths, or an index is not
/// strictly increasing.
pub const LB0015: Code = Code::error("LB0015");

/// An enumerated value is unknown: a LEF `CLASS`, layer `TYPE`, `DIRECTION` or `USE`, or a
/// Liberty pin `direction` or `timing_sense`.
pub const LB0016: Code = Code::error("LB0016");

/// A `timing_type` is not a Liberty timing type.
pub const LB0017: Code = Code::error("LB0017");

/// A required value is missing.
pub const LB0018: Code = Code::error("LB0018");

/// A value is missing and an assumed value is used; the message names it.
pub const LB0019: Code = Code::warning("LB0019");

/// A value is missing and the format reference publishes a default that is used; the message
/// names the value and the reference page (note, folded per value).
pub const LB0020: Code = Code::note("LB0020");

/// A timing group has a valid Liberty `timing_type` that the compiled library does not store; the
/// group is skipped (folded per type).
pub const LB0021: Code = Code::warning("LB0021");

/// A function uses a variable that is neither an input or inout pin nor a state name.
pub const LB0022: Code = Code::error("LB0022");

/// A table names a template that does not exist.
pub const LB0023: Code = Code::error("LB0023");

/// A table template has a number of variables that is not supported.
pub const LB0024: Code = Code::error("LB0024");

/// A timing arc names a pin (`related_pin` or the pin holding the group) that is not a pin of the
/// macro.
pub const LB0025: Code = Code::error("LB0025");

/// A timing group repeats a table kind.
pub const LB0026: Code = Code::error("LB0026");

/// An arc has no fitted delay model; the message names the reason (note, folded per reason).
pub const LB0027: Code = Code::note("LB0027");

/// A Liberty cell gets no cell family; the message names the reason and the first cell (note,
/// folded per reason).
pub const LB0028: Code = Code::note("LB0028");

/// A count exceeds a format limit.
pub const LB0029: Code = Code::error("LB0029");

/// A value is outside its allowed range.
pub const LB0030: Code = Code::error("LB0030");

/// The smallest inverter is missing or has no usable transition tables, so the reference slew is
/// the median input-slew axis value (warning).
pub const LB0031: Code = Code::warning("LB0031");

/// The reference slew cannot be found: the FO4 iteration does not converge, no delay table has a
/// slew axis for the fallback, or the slew found is not a finite positive number.
pub const LB0032: Code = Code::error("LB0032");

/// A delay fit would fall with slew inside the table range, so the arc is refitted without the
/// log term; the message names the first such arc (note, folded).
pub const LB0033: Code = Code::note("LB0033");

/// A final delay fit has a negative slope in gain, or in slew without a log term; the fit is kept
/// and the message names the first such arc (warning, folded per kind).
pub const LB0034: Code = Code::warning("LB0034");

/// An arc edge has no output slew fit; the message names the reason (note, folded per reason).
pub const LB0035: Code = Code::note("LB0035");

/// A delay fit has no slew terms, or no log term, because its samples hold too few distinct
/// slews; a table without a slew axis has one (note, folded).
pub const LB0036: Code = Code::note("LB0036");

/// A value is valid but has no exact counterpart in the compiled library, so the closest one is
/// used; the message names both (note, folded per value). Examples are a LEF macro `CLASS BLOCK
/// BLACKBOX` stored as a block and a pin `DIRECTION FEEDTHRU` stored as inout.
pub const LB0037: Code = Code::note("LB0037");

/// The LEF `DIRECTION` and the Liberty `direction` of a pin disagree; the message names both
/// values. Liberty wins, because it drives timing (warning).
pub const LB0038: Code = Code::warning("LB0038");

/// A value is missing and is derived from other values; the message names them (note, folded per
/// value). Example: a Liberty pin `capacitance` taken as the larger of `rise_capacitance` and
/// `fall_capacitance`.
pub const LB0039: Code = Code::note("LB0039");

/// A table uses a variable that the compiled library does not support.
pub const LB0040: Code = Code::error("LB0040");

/// A pin name appears twice in a cell or macro.
pub const LB0041: Code = Code::error("LB0041");

/// A Liberty `pg_pin` has no LEF `POWER` or `GROUND` pin.
pub const LB0042: Code = Code::error("LB0042");

/// The fit quality summary of a build: the number of fitted edges, the median, 90th percentile
/// and largest rms error of the delay fits, the share of edges with a largest error of at most 5
/// ps, and the number of guard refits (note).
pub const LB0043: Code = Code::note("LB0043");

/// The `clock_gating_integrated_cell` value of a cell is not `generic` and not the published form.
pub const LB0044: Code = Code::error("LB0044");

/// The roles of an integrated clock-gating cell are inconsistent or incomplete.
pub const LB0045: Code = Code::error("LB0045");

/// A `generic` integrated clock-gating cell is not stored as a clock gate (warning, folded).
pub const LB0046: Code = Code::warning("LB0046");

/// A non-integrated clock-gating attribute is not stored (note, folded).
pub const LB0047: Code = Code::note("LB0047");

/// The test or observability pin tag of a clock-gating cell disagrees with its value (warning,
/// folded).
pub const LB0048: Code = Code::warning("LB0048");

/// A clock-gating role is on a pin of the wrong direction.
pub const LB0049: Code = Code::error("LB0049");

/// A threshold or the slew derate is missing and the published default is used (note).
pub const LB0050: Code = Code::note("LB0050");

/// A threshold or the slew derate is out of range.
pub const LB0051: Code = Code::error("LB0051");

/// A lower slew threshold is not below the upper one of the same edge.
pub const LB0052: Code = Code::error("LB0052");

/// A table template variable the Liberty RM does not allow in this kind of table.
pub const LB0053: Code = Code::error("LB0053");

/// A `bus` group has no `bus_type`.
pub const LB0054: Code = Code::error("LB0054");

/// A `bus_type` names no `type` group.
pub const LB0055: Code = Code::error("LB0055");

/// A `type` group cannot give the members of a bus: its attributes contradict themselves or leave
/// the member numbers undefined.
pub const LB0056: Code = Code::error("LB0056");

/// A `bus_naming_style` is not valid.
pub const LB0057: Code = Code::error("LB0057");

/// A `pin` group inside a bus names a bit the bus does not have.
pub const LB0058: Code = Code::error("LB0058");

/// A `bundle` group lists no members.
pub const LB0059: Code = Code::error("LB0059");

/// A macro is an abstract, estimated view (note).
pub const LB0060: Code = Code::note("LB0060");

/// A bus or bundle has more members than the limit.
pub const LB0061: Code = Code::error("LB0061");

/// A cell has more pins than the limit after its buses are expanded.
pub const LB0062: Code = Code::error("LB0062");

/// A via, via rule or layer rule names a layer that the technology LEF does not define.
pub const LB0063: Code = Code::error("LB0063");

/// A via does not have one cut layer between two routing or masterslice layers.
pub const LB0064: Code = Code::error("LB0064");

/// A via names a via rule, or a via rule a via, that the technology LEF does not define.
pub const LB0065: Code = Code::error("LB0065");

/// A via polygon has an edge that is not horizontal or vertical, or too many points.
pub const LB0066: Code = Code::error("LB0066");

/// A value that the LEF reference says to ignore was ignored.
pub const LB0067: Code = Code::note("LB0067");

/// A generated via has no exact rectangles: only its parameters are stored.
pub const LB0068: Code = Code::note("LB0068");

/// A via or via rule of a cell LEF is not stored.
pub const LB0069: Code = Code::note("LB0069");

/// Two vias of the technology LEF have one name.
pub const LB0070: Code = Code::error("LB0070");

/// The generated vias of the technology LEF make more cuts than the file allows.
pub const LB0071: Code = Code::error("LB0071");

/// A pin or obstruction polygon has an edge that is not horizontal or vertical, or too many
/// points.
pub const LB0072: Code = Code::error("LB0072");

/// A site of a cell LEF has the name of a site that the technology LEF or another cell LEF
/// already defines.
pub const LB0073: Code = Code::error("LB0073");

/// The wire RC parameter names a layer the technology LEF does not have (or of the wrong kind).
pub const LB0075: Code = Code::error("LB0075");

/// The wire RC parameter and the technology LEF both give RC for a layer; the parameter is used.
pub const LB0076: Code = Code::note("LB0076");

/// A value of the wire RC parameter is not a finite number of at least 0.
pub const LB0077: Code = Code::error("LB0077");

/// The wire RC parameter gives a layer twice.
pub const LB0078: Code = Code::error("LB0078");

/// A further Liberty file of a build has other default design-rule limits than the first.
pub const LB0079: Code = Code::note("LB0079");

/// A design-rule limit of a Liberty file is negative.
pub const LB0080: Code = Code::error("LB0080");

/// A timing group has an output pin as `related_pin`.
pub const LB0081: Code = Code::note("LB0081");

/// A timing group with an output `related_pin` has no `timing_sense`.
pub const LB0082: Code = Code::warning("LB0082");

/// An arc from an output pin has no gain unit: the cell has no input with capacitance.
pub const LB0083: Code = Code::warning("LB0083");

/// A length of a `LEF58_*` property rule is off the DBU grid and is rounded.
pub const LB0084: Code = Code::note("LB0084");

/// A layer of a non-default rule has the wrong kind.
pub const LB0085: Code = Code::error("LB0085");

/// `default_wire_load` names no `wire_load` group.
pub const LB0086: Code = Code::warning("LB0086");

/// `pulling_resistance_unit` is not `1ohm`, `10ohm`, `100ohm` or `1kohm`.
pub const LB0087: Code = Code::warning("LB0087");

/// An obstruction polygon that is not rectilinear is stored as its bounding rectangle.
pub const LB0088: Code = Code::note("LB0088");

/// A LEF pin given twice with the same direction and use keeps the ports of both.
pub const LB0089: Code = Code::note("LB0089");

/// A Liberty `pad_cell` and the LEF class of the macro disagree.
pub const LB0090: Code = Code::error("LB0090");

/// The direction of the Liberty pad pin and the LEF signal pad subclass disagree.
pub const LB0091: Code = Code::error("LB0091");

/// A Liberty `is_pad` pin is of another kind than the LEF pad subclass says.
pub const LB0092: Code = Code::error("LB0092");

/// A Liberty pad cell has no `is_pad` pin.
pub const LB0093: Code = Code::warning("LB0093");

/// `voltage_unit` or `current_unit` is not a published value.
pub const LB0094: Code = Code::error("LB0094");

/// A pin has `drive_current` and the library has no `current_unit`.
pub const LB0095: Code = Code::error("LB0095");

/// A supply or level group name has two different values in one Liberty file.
pub const LB0096: Code = Code::error("LB0096");

/// A pad slots count of a cell is not a count.
pub const LB0097: Code = Code::error("LB0097");

/// A pin names an `input_voltage` or `output_voltage` group that its Liberty file does not define.
pub const LB0098: Code = Code::warning("LB0098");

/// Liberty data that only I/O cells use is on a cell that is not an I/O cell and is not stored.
pub const LB0099: Code = Code::note("LB0099");

/// An obstruction polygon has fewer than three points or an edge that is not horizontal,
/// vertical or at 45 degrees.
pub const LB0100: Code = Code::error("LB0100");

/// A Liberty file has voltage data and no `voltage_unit`: the published default 1V applies.
pub const LB0101: Code = Code::note("LB0101");

/// A Liberty cell has `is_filler_cell` and the LEF class is a pad subclass.
pub const LB0102: Code = Code::error("LB0102");

/// A Liberty `is_pad` is on a cell whose LEF class is a spacer or a corner.
pub const LB0103: Code = Code::error("LB0103");

/// A Liberty `pg_pin` with `is_pad` is a LEF signal pin.
pub const LB0104: Code = Code::error("LB0104");

/// A macro with several `FOREIGN` statements: the first names the structure (note).
pub const LB0105: Code = Code::note("LB0105");

/// A `FOREIGN` orientation that is not one of the eight: north is used.
pub const LB0106: Code = Code::error("LB0106");

/// A Liberty `pg_pin` of a pad cell that the LEF macro does not draw (warning).
pub const LB0107: Code = Code::warning("LB0107");

/// A Liberty file has leakage values and no `leakage_power_unit` (warning).
pub const LB0108: Code = Code::warning("LB0108");

/// A Liberty `leakage_power_unit` is not a published value (warning).
pub const LB0109: Code = Code::warning("LB0109");

/// A Liberty file has power data and no `voltage_unit`: the published default 1V applies (note).
pub const LB0110: Code = Code::note("LB0110");

// `LB0111` (the multiplier of `capacitive_load_unit` is ignored in the unit of internal power)
// is retired and never reused: the multiplier is part of the unit of internal energy.

/// An internal power table has more than two axes and is not compiled (warning).
pub const LB0112: Code = Code::warning("LB0112");

/// An internal power table uses a variable the compiled library has no axis for (warning).
pub const LB0113: Code = Code::warning("LB0113");

/// An internal power group has a `power` table together with `rise_power` or `fall_power`
/// (error).
pub const LB0114: Code = Code::error("LB0114");

/// An internal power group names a pin that is not a pin of the macro (warning).
pub const LB0115: Code = Code::warning("LB0115");

/// A `when` condition of a leakage or internal power group names something that is not a pin
/// (warning).
pub const LB0116: Code = Code::warning("LB0116");

/// Two Liberty files give a different `nom_voltage` (warning).
pub const LB0117: Code = Code::warning("LB0117");

/// An internal power table names a power template that does not exist or has no variable
/// (error).
pub const LB0118: Code = Code::error("LB0118");

/// An internal power table has indexes that do not fit its template (error).
pub const LB0119: Code = Code::error("LB0119");

/// An internal power table has a number of values that its indexes do not give (error).
pub const LB0120: Code = Code::error("LB0120");

/// A `when` condition of a leakage or internal power group cannot be lowered for a reason other
/// than an unknown name (warning).
pub const LB0121: Code = Code::warning("LB0121");

/// A `leakage_power` group has a `mode` and is not used (note).
pub const LB0122: Code = Code::note("LB0122");

/// An `internal_power` group has the table of one edge only (warning).
pub const LB0123: Code = Code::warning("LB0123");

/// Two `leakage_power` groups of one supply pin hold in a common state (warning).
pub const LB0124: Code = Code::warning("LB0124");

/// A `related_pg_pin` is not a pin of the macro; the group is kept under an unknown rail
/// (warning).
pub const LB0125: Code = Code::warning("LB0125");

/// Cells took the `default_cell_leakage_power` of the library (note).
pub const LB0126: Code = Code::note("LB0126");

/// A `clear_preset_var1` or `clear_preset_var2` value is not `L`, `H`, `N`, `T` or `X`.
pub const LB0127: Code = Code::error("LB0127");

/// An `ff` or `latch` group with `clear` and `preset` and no `clear_preset_var`, or with a
/// `clear_preset_var` and not both controls (warning).
pub const LB0128: Code = Code::warning("LB0128");

/// The output slew fit of an arc edge has a negative input-slew term and is refitted without it
/// (note).
pub const LB0129: Code = Code::note("LB0129");

/// A flop found to be a scan flop by function, because its cell has no `signal_type` scan role
/// (note, folded per file).
pub const LB0130: Code = Code::note("LB0130");

/// The test roles of a cell do not match the cell: incomplete, a pin the cell does not have, or
/// a function that disagrees (error).
pub const LB0131: Code = Code::error("LB0131");

/// A related pin names no supply pin of the right `pg_type` (error).
pub const LB0132: Code = Code::error("LB0132");

/// An isolation cell without exactly one enable pin and at least one data pin (error).
pub const LB0133: Code = Code::error("LB0133");

/// A level shifter without a data pin (error).
pub const LB0134: Code = Code::error("LB0134");

/// A `voltage_name` that the `voltage_map` of its file does not list (error).
pub const LB0135: Code = Code::error("LB0135");

/// A pin range and a cell range both apply and differ (note).
pub const LB0136: Code = Code::note("LB0136");

/// A Liberty class flag disagrees with the LEF class (warning).
pub const LB0137: Code = Code::warning("LB0137");

/// A `pg_pin` without `pg_type` (error).
pub const LB0138: Code = Code::error("LB0138");

/// A `pg_type` the reference does not list (error).
pub const LB0139: Code = Code::error("LB0139");

/// A pin with more than one low-power role (error).
pub const LB0140: Code = Code::error("LB0140");

/// A low-power group is read and not stored in the compiled library (note).
pub const LB0141: Code = Code::note("LB0141");

/// A name two Liberty files give with other values: operating conditions (error).
pub const LB0142: Code = Code::error("LB0142");

/// Low-power voltage data without `voltage_unit`: 1V applies (note).
pub const LB0143: Code = Code::note("LB0143");

/// A later Liberty file gives another `default_operating_conditions` name; the first is kept
/// (note).
pub const LB0144: Code = Code::note("LB0144");

/// A related pin names no supply pin of the master (warning).
pub const LB0145: Code = Code::warning("LB0145");

/// A `default_operating_conditions` that names no `operating_conditions` group (warning).
pub const LB0146: Code = Code::warning("LB0146");

/// A `min_pulse_width` or `minimum_period` value is negative (error).
pub const LB0147: Code = Code::error("LB0147");

/// A netlist text has no valid header or library line.
pub const LB0148: Code = Code::error("LB0148");
/// A file that a netlist text names cannot be read.
pub const LB0149: Code = Code::error("LB0149");
/// The library of a netlist text does not load into a library set.
pub const LB0150: Code = Code::error("LB0150");
/// A `sdc` line of a netlist text holds a command outside the subset.
pub const LB0151: Code = Code::error("LB0151");
/// A `wire_rc`, `die`, `place` or `pin` line of a netlist text is malformed or repeated.
pub const LB0152: Code = Code::error("LB0152");
/// A `place` or `pin` line of a netlist text names no instance by its path or no port of the top module.
pub const LB0153: Code = Code::error("LB0153");
/// A netlist text with constraints or placement has no `wire_rc` line.
pub const LB0154: Code = Code::note("LB0154");
/// A netlist text cannot print the placement of an instance that has no path from the top.
pub const LB0155: Code = Code::error("LB0155");
/// A macro has shapes on the layer `OVERLAP` and the technology defines no such layer (note).
pub const LB0156: Code = Code::note("LB0156");
/// A further Liberty file of a build has other time or capacitance units, or other library
/// thresholds, than the first and is converted to the first (note).
pub const LB0157: Code = Code::note("LB0157");
/// The Vt class labels of a build are not one for each Liberty file, or a label is empty.
pub const LB0158: Code = Code::error("LB0158");
/// The Vt class labels of a build disagree with the implant layers of the cell LEF obstructions.
pub const LB0159: Code = Code::error("LB0159");
/// Two instances of a netlist text have one path from the top, and a `place` line or the
/// printed placement names it.
pub const LB0160: Code = Code::error("LB0160");
/// A Liberty file has output current vectors and no `current_unit`.
pub const LB0161: Code = Code::error("LB0161");
/// A Liberty file has output current vectors and no usable `nom_voltage`.
pub const LB0162: Code = Code::error("LB0162");
/// A Liberty file has arcs with no CCS waveform and no usable `nom_voltage`, so they have no fitted driver.
pub const LB0163: Code = Code::note("LB0163");
/// A `row` line of a netlist text is malformed.
pub const LB0164: Code = Code::error("LB0164");
/// A gzip-compressed Liberty or LEF input does not decompress.
pub const LB0165: Code = Code::error("LB0165");
/// A `wire_load` or `wire_load_selection` group has other values in another Liberty file.
pub const LB0167: Code = Code::error("LB0167");
/// A later Liberty file gives another `default_wire_load` or `default_wire_load_mode`.
pub const LB0168: Code = Code::note("LB0168");
/// The resistance of a wire-load model of a further Liberty file has no comparable unit.
pub const LB0169: Code = Code::warning("LB0169");
/// A shape or a rule names a mask above the mask count of its layer.
pub const LB0170: Code = Code::error("LB0170");
/// A `FIXEDMASK` macro has a shape without `MASK` on a layer with several masks.
pub const LB0171: Code = Code::warning("LB0171");
/// A fixed via has masks on some of its cuts only.
pub const LB0172: Code = Code::error("LB0172");
/// The library is built without a Liberty file.
pub const LB0173: Code = Code::note("LB0173");

/// A cell is left out because its Liberty pins and LEF pins have different names (warning).
pub const LB0174: Code = Code::warning("LB0174");

/// The routing layers of the technology LEF and the metals of the extraction tables differ in number.
pub const LB0175: Code = Code::error("LB0175");

/// A table of the extraction rules names a metal outside the metals the file declares.
pub const LB0176: Code = Code::error("LB0176");

/// The extraction rules file of the build cannot be used.
pub const LB0177: Code = Code::error("LB0177");

/// `rc_model` and another source of wire data are both given.
pub const LB0178: Code = Code::error("LB0178");

/// A choice that goes with `rc_model` cannot be used.
pub const LB0179: Code = Code::error("LB0179");

/// The model file has no layer for a routing layer.
pub const LB0180: Code = Code::error("LB0180");

/// The model has no value for a default wire or for any via of a cut layer.
pub const LB0181: Code = Code::error("LB0181");

/// The model takes the place of values of the technology LEF.
pub const LB0182: Code = Code::note("LB0182");

/// The model has no resistance for a via definition.
pub const LB0183: Code = Code::warning("LB0183");
/// `temp_c` of `rc_model` is not the temperature of a Liberty file of the build.
pub const LB0184: Code = Code::warning("LB0184");
/// A cut layer between two metals of the model has no via definition.
pub const LB0185: Code = Code::warning("LB0185");

/// The codes of the lib build.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: LB0001,
        summary: "unit missing or not supported",
        explanation: "The Liberty `time_unit` is not 1ps, 10ps, 100ps or 1ns, or the \
                      `capacitive_load_unit` is missing, is not a power of ten, or is not \
                      in ff or pf. The message names the unit. Change the unit in the \
                      Liberty header. Severity: error.",
    },
    CodeInfo {
        code: LB0002,
        summary: "length not a whole number of DBU",
        explanation: "A coordinate or size converts to a fractional number of database \
                      units. The message names the value. Use a finer `DATABASE MICRONS` \
                      or change the value. Severity: error.",
    },
    CodeInfo {
        code: LB0003,
        summary: "Liberty cell without a LEF macro",
        explanation: "The Liberty file has a cell and none of the cell LEF files has a \
                      macro of the same name. The library would have timing but no \
                      geometry. Add the LEF file of the cell or remove the cell from the \
                      Liberty file. Severity: error.",
    },
    CodeInfo {
        code: LB0005,
        summary: "duplicate cell or macro name",
        explanation: "A cell name is used by two Liberty cells, or a macro name by two LEF \
                      macros. The first definition is kept. Remove the duplicate. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0006,
        summary: "DATABASE MICRONS missing or not a divisor",
        explanation: "The technology LEF has no `DATABASE MICRONS`, or it is zero, so \
                      lengths cannot be converted. A cell LEF `DATABASE MICRONS` that is \
                      zero or does not divide the technology's is also reported. Fix the \
                      value. Severity: error.",
    },
    CodeInfo {
        code: LB0007,
        summary: "value not finite",
        explanation: "A number is NaN or infinite, or becomes so after unit conversion or \
                      in a fit. The message names the value. Fix the input value. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0008,
        summary: "cell with a statetable has no function",
        explanation: "A cell describes its behaviour with a Liberty `statetable`, which \
                      the compiled library does not store as a function. The cell gets no \
                      logic function. One warning, with the count. Severity: warning.",
    },
    CodeInfo {
        code: LB0009,
        summary: "delay fit degenerate",
        explanation: "The delay table has fewer than two distinct loads in the sampled \
                      range, so the slope in gain is 0, or the least squares problem is \
                      singular and the arc gets no fit. One warning per kind, with the \
                      first arc named. Severity: warning.",
    },
    CodeInfo {
        code: LB0010,
        summary: "input pin with zero capacitance",
        explanation: "An input or inout pin has no capacitance or a capacitance of zero. \
                      Arcs that start at the pin have an undefined gain `h` and get no \
                      delay fit. One warning per kind, with the first pin named. Severity: \
                      warning.",
    },
    CodeInfo {
        code: LB0011,
        summary: "routing layer without resistance or capacitance",
        explanation: "A routing layer in the technology LEF has no resistance or no \
                      capacitance values, so wire delay estimates for the layer are not \
                      available. One warning with the count. Severity: warning.",
    },
    CodeInfo {
        code: LB0012,
        summary: "LEF-only macros",
        explanation: "Some LEF macros have no Liberty cell, such as fill and tap cells. \
                      They are kept as masters without timing. One note with the count. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0013,
        summary: "unknown layer or site name",
        explanation: "A LEF macro refers to a layer or site that the technology LEF does \
                      not define. The message names it. Add the definition or fix the \
                      name. Severity: error.",
    },
    CodeInfo {
        code: LB0014,
        summary: "Bookshelf scale is 0",
        explanation: "The scale (database units per micron) of a Bookshelf build is 0. Set \
                      `lib.synthetic.scale` to 1 or more. Severity: error.",
    },
    CodeInfo {
        code: LB0015,
        summary: "malformed table",
        explanation: "A timing table has more indexes than its template has variables, a \
                      `values` count that is not the product of its index lengths, or an \
                      index that is not strictly increasing. The same code is used when \
                      the delay fit meets a table it cannot read. Fix the table. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0016,
        summary: "unknown enumerated value",
        explanation: "A keyword value is not one of the values the format reference \
                      defines, such as a LEF `CLASS`, layer `TYPE`, `DIRECTION` or `USE`, \
                      or a Liberty pin `direction` or `timing_sense`. The message names \
                      the value. Fix the spelling. Severity: error.",
    },
    CodeInfo {
        code: LB0017,
        summary: "unknown timing_type",
        explanation: "A timing group has a `timing_type` that is not one of the 35 values \
                      of the Liberty reference. Fix the spelling. Severity: error.",
    },
    CodeInfo {
        code: LB0018,
        summary: "required value missing",
        explanation: "A value the format requires and for which the reference gives no \
                      default is missing, such as a site `CLASS`, a table index, a \
                      `capacitive_load_unit` or a `timing_sense` on a clear or preset arc. \
                      The message names it. Severity: error.",
    },
    CodeInfo {
        code: LB0019,
        summary: "missing value, assumed value used",
        explanation: "A value is missing and the format reference publishes no default, \
                      but the build needs one. The message names the value that is used. \
                      Set the value in the input. Severity: warning.",
    },
    CodeInfo {
        code: LB0020,
        summary: "missing value, published default used",
        explanation: "A value is missing and the format reference publishes a default. The \
                      default is used and the note names the value and the reference page. \
                      One note per value, with a count. Severity: note.",
    },
    CodeInfo {
        code: LB0021,
        summary: "timing type not stored",
        explanation: "A timing group has a valid Liberty `timing_type` that the compiled \
                      library has no arc kind for. The group is skipped. One warning per \
                      type, with a count. Severity: warning.",
    },
    CodeInfo {
        code: LB0022,
        summary: "unknown variable in a function",
        explanation: "A pin function, three-state condition or sequential expression names \
                      something that is not an input or inout pin of the cell or a state \
                      variable. The message names the variable. Severity: error.",
    },
    CodeInfo {
        code: LB0023,
        summary: "unknown table template",
        explanation: "A timing table refers to a `lu_table_template` that the Liberty file \
                      does not define. Define the template or fix the name. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0024,
        summary: "unsupported number of table variables",
        explanation: "A table template has zero or more than two variables. The compiled \
                      library stores tables with one or two axes. Severity: error.",
    },
    CodeInfo {
        code: LB0025,
        summary: "timing arc names an unknown pin",
        explanation: "The `related_pin` of a timing group, or the pin that holds the \
                      group, is not a pin of the cell. Fix the name. Severity: error.",
    },
    CodeInfo {
        code: LB0026,
        summary: "table kind repeated in a timing group",
        explanation: "A timing group has two tables of the same kind, such as two \
                      `cell_rise` tables. Remove one. Severity: error.",
    },
    CodeInfo {
        code: LB0027,
        summary: "arc without a fitted delay model",
        explanation: "An arc has no delay fit. The reasons are no `cell_rise` and no \
                      `cell_fall`, a constant table, a table without a load axis, or a \
                      delay table that is all zero. The arc keeps its tables. One note per \
                      reason, with the first arc named. Severity: note.",
    },
    CodeInfo {
        code: LB0028,
        summary: "cell without a cell family",
        explanation: "A cell is not placed in a family of cells with the same function and \
                      pin map, for example because it is sequential or has a statetable. \
                      The cell is still a valid master. One note per reason. Severity: \
                      note.",
    },
    CodeInfo {
        code: LB0029,
        summary: "count exceeds a format limit",
        explanation: "A count does not fit its stored width, such as more than 65535 pins \
                      in a cell or more than 65535 fit samples. The message names the \
                      count. Severity: error.",
    },
    CodeInfo {
        code: LB0030,
        summary: "value out of range",
        explanation: "A knob or table value is outside the range the lib build accepts, \
                      such as a non-positive unit delay, a fit knob below its minimum, or \
                      a table value so large that a fit on it would be meaningless. The \
                      message names the value and the range. Severity: error.",
    },
    CodeInfo {
        code: LB0031,
        summary: "no usable inverter for the reference slew",
        explanation: "The reference slew comes from the smallest inverter. The library has \
                      none, or its transition tables are not usable, so the median input- \
                      slew axis value of the delay tables is used. The message gives the \
                      value. Severity: warning.",
    },
    CodeInfo {
        code: LB0032,
        summary: "reference slew not found",
        explanation: "The FO4 fixed-point iteration of the smallest inverter does not \
                      converge within 20 steps, or gives a slew that is not finite and \
                      positive. Check the transition tables of the inverter. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0033,
        summary: "delay fit refitted without the log term",
        explanation: "The fitted slew terms would make the delay fall with input slew \
                      inside the table range. The arc edge is refitted without the `ln(s)` \
                      term. One note with the count. Severity: note.",
    },
    CodeInfo {
        code: LB0034,
        summary: "delay fit with a negative slope",
        explanation: "The final fit has a negative slope in gain, or a negative slope in \
                      slew without a log term. The fit follows the table and is kept. One \
                      warning per kind, with the first arc named. Severity: warning.",
    },
    CodeInfo {
        code: LB0035,
        summary: "edge without an output slew fit",
        explanation: "An arc edge has no usable transition table, or it is constant or has \
                      no load axis, or the result is not finite. The edge keeps its delay \
                      fit. One note per reason. Severity: note.",
    },
    CodeInfo {
        code: LB0036,
        summary: "delay fit without slew terms",
        explanation: "The delay table has too few distinct sampled slews, or no slew axis, \
                      so the fit has no slew terms or no log term. One note with the \
                      count. Severity: note.",
    },
    CodeInfo {
        code: LB0037,
        summary: "value stored as the closest supported one",
        explanation: "A value is valid in the format reference but the compiled library \
                      has no exact counterpart, so the closest one is stored. The note \
                      names both values. One note per value, with a count. Severity: note.",
    },
    CodeInfo {
        code: LB0038,
        summary: "LEF and Liberty pin directions disagree",
        explanation: "The LEF `DIRECTION` and the Liberty `direction` of a pin differ. The \
                      message names both. The Liberty direction is stored because it \
                      drives timing. Severity: warning.",
    },
    CodeInfo {
        code: LB0039,
        summary: "value derived from other values",
        explanation: "A value is missing and the build derives it from other values, for \
                      example a pin `capacitance` taken as the larger of \
                      `rise_capacitance` and `fall_capacitance`. One note per value, with \
                      a count. Severity: note.",
    },
    CodeInfo {
        code: LB0040,
        summary: "unsupported table variable",
        explanation: "A table template names a variable other than the input transition, \
                      the total output capacitance, the related pin transition or the \
                      constrained pin transition, such as a driver waveform. The message \
                      names the variable. The table is skipped and its arc is lost. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0041,
        summary: "duplicate pin name",
        explanation: "A Liberty cell, LEF macro or Bookshelf cell defines two pins with \
                      the same name. The first definition is kept. A LEF macro whose \
                      second `PIN` statement has the same direction and use as the \
                      first, after the LEF defaults `INPUT` and `SIGNAL`, is `LB0089` \
                      instead. Remove the duplicate. Severity: error.",
    },
    CodeInfo {
        code: LB0042,
        summary: "pg_pin without a LEF power or ground pin",
        explanation: "The Liberty cell has a `pg_pin` and the LEF macro has no pin of that \
                      name with `USE POWER` or `USE GROUND`. Add the pin to the LEF macro \
                      or remove the `pg_pin`. Severity: error.",
    },
    CodeInfo {
        code: LB0043,
        summary: "fit quality summary",
        explanation: "One note per build that fits at least one arc edge. It reports the \
                      number of fitted edges, the median, 90th percentile and largest rms \
                      error in ps, the share of edges whose largest error is at most 5 ps, \
                      and the number of edges refitted by the guard. The same numbers are \
                      in the payload and in `Built::fit_summary`. Severity: note.",
    },
    CodeInfo {
        code: LB0044,
        summary: "unknown clock_gating_integrated_cell value",
        explanation: "The `clock_gating_integrated_cell` value of a cell is not `generic` \
                      and does not follow the published form: `latch` or `none`, then \
                      `posedge` or `negedge`, then optionally `precontrol` or \
                      `postcontrol` (after `latch`) or `control` (after `none`), then \
                      optionally `obs` (only after the third string), joined by `_` \
                      (Liberty RM R-2020.09 p103). The message names the value and the \
                      string that does not fit. The cell is not stored as a clock gate and gets \
                      no sequential data. Severity: error.",
    },
    CodeInfo {
        code: LB0045,
        summary: "clock-gating roles missing or repeated",
        explanation: "A cell with a `clock_gating_integrated_cell` value has no pin with \
                      `clock_gate_clock_pin`, `clock_gate_enable_pin` or \
                      `clock_gate_out_pin : true`, which the reference requires (Liberty \
                      RM R-2020.09 p105, p234 to p235), or a role is on more than one pin, \
                      or one pin has two roles. The message names the role. The cell is \
                      not stored as a clock gate and gets no sequential data. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0046,
        summary: "generic clock-gating cell not stored",
        explanation: "The `clock_gating_integrated_cell` value is `generic`, which tells \
                      the clock-gating tool to read the roles from the state table and \
                      state functions of the cell (Liberty RM R-2020.09 p103). The build \
                      does not read state tables, so the cell is not stored as a clock \
                      gate and gets no sequential data; its `clock_gate_*_pin` attributes are \
                      not stored. One warning, with a count. Severity: warning.",
    },
    CodeInfo {
        code: LB0047,
        summary: "non-integrated clock-gating attributes not stored",
        explanation: "A cell has `is_clock_gating_cell : true` or a `clock_gate_*_pin : \
                      true` pin, but no `clock_gating_integrated_cell` value. The \
                      reference allows `is_clock_gating_cell` only on 2-input AND, NAND, \
                      OR and NOR gates, inverters, buffers and 2-input D latches (Liberty \
                      RM R-2020.09 p113), and the enable pin of such a cell is marked with \
                      `clock_gate_enable_pin` (p234). The compiled library stores only \
                      integrated clock-gating cells, so the cell is stored as ordinary \
                      logic and the attributes are not stored. One note, with a count. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0048,
        summary: "clock-gating pin tags disagree with the value",
        explanation: "The test or observability pin tag of an integrated clock-gating \
                      cell does not match its `clock_gating_integrated_cell` value: a pin \
                      has `clock_gate_test_pin` or `clock_gate_obs_pin : true` and the \
                      value names no such logic, or the value names the logic and no pin \
                      has the tag. The reference makes these pins optional (Liberty RM \
                      R-2020.09 p105). The cell is stored with the pins as tagged. One \
                      warning per attribute, with a count. Severity: warning.",
    },
    CodeInfo {
        code: LB0049,
        summary: "clock-gating role on a pin of the wrong direction",
        explanation: "A clock-gating role is on a pin of the wrong direction: clock, \
                      enable and test pins are inputs, out and observability pins are \
                      outputs (Liberty RM R-2020.09 p234 to p235). The message names the \
                      role and the pin. The cell is not stored as a clock gate and gets no \
                      sequential data. Severity: error.",
    },
    CodeInfo {
        code: LB0050,
        summary: "threshold missing, published default used",
        explanation: "The library does not set one of the threshold attributes or \
                      `slew_derate_from_library`. The default of the Liberty Reference Manual \
                      R-2020.09 is used: 50 percent for the input and output thresholds \
                      (pp26 to 27, 29), 20 and 80 percent for the lower and upper slew \
                      thresholds (pp31, 32) and 1.0 for the derate (pp30 to 31). The message names the \
                      attribute, the value and the page. One note per attribute. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0051,
        summary: "threshold out of range",
        explanation: "A threshold of the library or of a pin is not strictly between 0 and 100 \
                      percent, or `slew_derate_from_library` is not in (0, 1]. The range \
                      ends are our reading of the Liberty Reference Manual R-2020.09, which \
                      says \"between 0.0 and 100.0\" (pp26 to 32) and \"between 0.0 and 1.0\" \
                      (p31) without naming the ends. The message names the attribute and the \
                      value. Severity: error.",
    },
    CodeInfo {
        code: LB0052,
        summary: "lower slew threshold not below the upper one",
        explanation: "A lower slew threshold is equal to or above the upper slew threshold of \
                      the same edge, so the slew window between them has no width. The \
                      thresholds are those of the library or, for a pin, the pin values with \
                      the library value for one the pin does not set. The message names both \
                      attributes and values. Severity: error.",
    },
    CodeInfo {
        code: LB0053,
        summary: "table variable not allowed in this kind of table",
        explanation: "A table template uses a variable that the Liberty Reference Manual \
                      R-2020.09 (p67) does not allow for the kind of the table that uses it: \
                      `related_pin_transition` or `constrained_pin_transition` in a delay or \
                      transition table, or `input_net_transition` or \
                      `total_output_net_capacitance` in a constraint table. The message names \
                      the cell, the arc, the table and the variable. The table is skipped and \
                      its arc is lost. A variable the build does not support at all is \
                      LB0040. Severity: error.",
    },
    CodeInfo {
        code: LB0054,
        summary: "bus without a bus_type",
        explanation: "A `bus` group has no `bus_type` attribute, so its members are not known \
                      (Liberty RM R-2020.09 p136-138: the attribute is required). The message \
                      names the cell and the bus. The bus is dropped. Severity: error.",
    },
    CodeInfo {
        code: LB0055,
        summary: "bus_type names no type group",
        explanation: "The `bus_type` of a `bus` group is not the name of a `type` group of the \
                      cell or of the library. The message names the type. The bus is dropped. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0056,
        summary: "bus type group invalid",
        explanation: "The `type` group of a bus contradicts itself or leaves the member numbers \
                      undefined: `bit_width` does not match `bit_from` and `bit_to`, `downto` \
                      does not match their order, a value is not a whole number, a member \
                      number would be below 0, or `bit_width` is above 1 with neither \
                      `bit_from` nor `bit_to` (Liberty RM R-2020.09 p91). The message names the \
                      cell, the bus and the cause. The bus is dropped. Severity: error.",
    },
    CodeInfo {
        code: LB0057,
        summary: "bus_naming_style not valid",
        explanation: "A `bus_naming_style` must contain one `%s`, one `%d` and no colon \
                      (Liberty RM R-2020.09 p21). The message names the cell and the style. \
                      The buses of the cell are dropped. Severity: error.",
    },
    CodeInfo {
        code: LB0058,
        summary: "pin group names a bit the bus does not have",
        explanation: "A `pin` group inside a `bus` or `bundle` group names something that is \
                      not a member or a range `name[hi:lo]` of members of the bus. The message \
                      names the cell, the bus and the name. The group is ignored. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0059,
        summary: "bundle without members",
        explanation: "A `bundle` group has no `members` attribute or an empty one (Liberty RM \
                      R-2020.09 p130). The bundle is dropped. Severity: error.",
    },
    CodeInfo {
        code: LB0060,
        summary: "macro is an abstract estimated view",
        explanation: "The LEF macro has the property `sc_abstract`: it was generated from a \
                      fitted model, not characterised. The message names the macro and gives \
                      the text of the property, which names the model and its error bounds. \
                      The master is marked `estimated`, and reports that print the macro say \
                      so. One note per macro. Severity: note.",
    },
    CodeInfo {
        code: LB0061,
        summary: "bus or bundle has too many members",
        explanation: "A `bus` (by its `type` group) or a `bundle` has more than 4096 members. \
                      The message names the cell, the bus and the count. The bus is dropped. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0062,
        summary: "cell has too many pins after bus expansion",
        explanation: "The pins of a cell plus the members of its buses are more than 65536. The \
                      message names the cell. The buses from the one that passes the limit on \
                      are dropped. Severity: error.",
    },
    CodeInfo {
        code: LB0063,
        summary: "routing data names an unknown layer",
        explanation: "A `VIA`, a `VIARULE` or a layer rule (such as `SPACING ... LAYER`) of the \
                      technology LEF names a layer that the file does not define. The message \
                      names the via, rule or layer and the unknown name. Add the layer or fix \
                      the name. Severity: error.",
    },
    CodeInfo {
        code: LB0064,
        summary: "via layers are not bottom, cut and top",
        explanation: "A via has shapes on other than three layers, or its three layers are not \
                      one cut layer and two routing or masterslice layers (LEF/DEF 6.0 p88). \
                      The message names the via and its layers. Severity: error.",
    },
    CodeInfo {
        code: LB0065,
        summary: "unknown via or via rule",
        explanation: "A generated via names a `VIARULE` that is not a `VIARULE GENERATE` of the \
                      technology LEF (or `DEFAULT` with no default rule for its layers), or a \
                      `VIARULE` without `GENERATE` lists a via that the file does not define. \
                      The message names both. Severity: error.",
    },
    CodeInfo {
        code: LB0066,
        summary: "via polygon cannot be stored",
        explanation: "A `POLYGON` of a via has an edge that is neither horizontal nor vertical, \
                      or more than 4096 points. The library stores a polygon as the rectangles \
                      that cover it exactly, which needs a rectilinear outline. The message \
                      names the via and the layer. Severity: error.",
    },
    CodeInfo {
        code: LB0067,
        summary: "value ignored as the LEF reference says",
        explanation: "The technology LEF gives a value that the LEF/DEF reference says to \
                      ignore, such as `RESISTANCE` in a generated via (LEF/DEF 6.0 p88: only the \
                      via rule or the cut layer gives the resistance of a generated via). The \
                      message names the value and the page. One note per value, with a count. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0068,
        summary: "generated via without rectangles",
        explanation: "A generated via has a cut `PATTERN`, a cut array whose width or height \
                      is an odd number of DBU, so its centre is off the DBU grid, or more than \
                      65536 cuts. The library keeps its parameters and no rectangles, and no \
                      resistance for a pattern. One note per reason, with a count. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0069,
        summary: "via of a cell LEF not stored",
        explanation: "A cell LEF has a `VIA` or a `VIARULE`. The library takes its vias and via \
                      rules from the technology LEF only, so these are read and not stored. \
                      One note per kind, with a count. Severity: note.",
    },
    CodeInfo {
        code: LB0070,
        summary: "via name given twice",
        explanation: "Two `VIA` statements of the technology LEF have one name; a via name must \
                      mean one via (LEF/DEF 6.0 p88). The message names the via. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0071,
        summary: "generated vias too large for the file",
        explanation: "The generated vias of the technology LEF make more cuts in all than 16 per \
                      byte of the file (at least 65536), so the library would grow without a \
                      bound set by its input. The message names the via that passes the limit. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0072,
        summary: "pin or obstruction polygon cannot be stored",
        explanation: "A `POLYGON` of a pin port has an edge that is neither horizontal \
                      nor vertical, or an obstruction `POLYGON` whose edges are all \
                      horizontal or vertical has more than 4096 points. The library \
                      stores a polygon as the rectangles that cover it exactly, which \
                      needs a rectilinear outline of at most that many points. The \
                      message names the macro, the pin or obstruction and the layer. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0073,
        summary: "site defined twice",
        explanation: "A `SITE` of a cell LEF file has the name of a site that the technology LEF \
                      or another cell LEF file already defines, with another class, size or \
                      symmetry. A library may take its sites from the technology LEF and from \
                      the cell LEF files, but one name has one definition, so a macro that \
                      names the site has one size and class. The same definition again is the \
                      same site and is kept once. The message names the site. Severity: error.",
    },
    CodeInfo {
        code: LB0075,
        summary: "wire RC parameter names an unknown layer",
        explanation: "A layer of the wire RC parameter of `lib.build` (`layer_rc`) is not a \
                      routing layer of the technology LEF, or a layer of the via parameter \
                      (`via_rc`) is not a cut layer of it. The message names the layer. Use the \
                      layer names of the technology LEF. Severity: error.",
    },
    CodeInfo {
        code: LB0076,
        summary: "wire RC parameter replaces the LEF values",
        explanation: "A layer has resistance or capacitance in the technology LEF and in the \
                      wire RC parameter of `lib.build`. The library takes the parameter. The \
                      message gives both values (none for a value the LEF lacks). The LEF is \
                      not changed. Severity: note.",
    },
    CodeInfo {
        code: LB0077,
        summary: "wire RC value out of range",
        explanation: "A resistance or capacitance of the wire RC parameter of `lib.build` is \
                      not a finite number of at least 0. The message names the layer and the \
                      value. Severity: error.",
    },
    CodeInfo {
        code: LB0078,
        summary: "wire RC parameter gives a layer twice",
        explanation: "A layer appears twice in the wire RC parameter (`layer_rc`) or twice in \
                      the via parameter (`via_rc`) of `lib.build`. The message names the layer. \
                      Give each layer once. Severity: error.",
    },
    CodeInfo {
        code: LB0079,
        summary: "Liberty files of one build disagree on default limits",
        explanation: "A further Liberty file of a build from several files has other \
                      `default_max_transition`, `default_max_capacitance`, `default_max_fanout` \
                      or `default_fanout_load` than the first file, whose values are the \
                      library's. The pins of the further file that set no limit of their own take \
                      the values of their own file; a default that the file lacks stays the \
                      first file's. The message names the file and the first file. Severity: \
                      note.",
    },
    CodeInfo {
        code: LB0080,
        summary: "negative design-rule limit",
        explanation: "A `max_transition`, `max_capacitance`, `max_fanout` or `fanout_load` of a \
                      pin, or a `default_max_transition`, `default_max_capacitance`, \
                      `default_max_fanout` or `default_fanout_load` of the library, is negative \
                      after unit conversion. The limit is left out. The message names the \
                      attribute. Severity: error.",
    },
    CodeInfo {
        code: LB0081,
        summary: "timing group from an output pin",
        explanation: "A timing group has an output pin as `related_pin`. The Liberty \
                      Reference Manual (R-2020.09 p330) implies it is allowed and requires a \
                      `timing_sense`. The group is stored as an arc from the output pin, \
                      and its delay fit takes the smallest input capacitance of the cell \
                      as the unit of the gain. One note with a count, naming the first \
                      arc. Severity: note.",
    },
    CodeInfo {
        code: LB0082,
        summary: "output related_pin without timing_sense",
        explanation: "A timing group with an output pin as `related_pin` has no \
                      `timing_sense`, which the Liberty Reference Manual (R-2020.09 p330) \
                      requires for it. The sense is not derived from the function of the \
                      output, so the arc is stored as `non_unate`. One warning with a \
                      count, naming the first arc. Severity: warning.",
    },
    CodeInfo {
        code: LB0083,
        summary: "arc from an output pin without a gain unit",
        explanation: "A timing arc starts at an output pin and its cell has no input or \
                      inout pin with a capacitance above zero, so the gain of a delay fit \
                      has no unit. The arc gets no delay fit. One warning with a count, \
                      naming the first arc. Severity: warning.",
    },
    CodeInfo {
        code: LB0084,
        summary: "property rule length rounded to the DBU grid",
        explanation: "A length of a rule read from a `LEF58_*` layer property (end of line \
                      spacing, keep-out, corner spacing, width table, pitch, cut class, cut \
                      spacing table or cut enclosure) is not a whole number of database \
                      units. The library stores lengths in DBU, so the build rounds it to the \
                      nearest DBU, halves away from zero, as the reference router's LEF reader \
                      does for these properties. One note per layer, with the count. A bound of \
                      a routing layer spacing table is not rounded this way and not counted: \
                      the build takes its floor or its ceiling, which gives the same test on \
                      lengths in database units. Severity: note.",
    },
    CodeInfo {
        code: LB0085,
        summary: "non-default rule layer of the wrong kind",
        explanation: "A `LAYER` of a `NONDEFAULTRULE` names a layer that is not a routing \
                      layer, or a `MINCUTS` statement names a layer that is not a cut layer \
                      (LEF/DEF 6.0 p76). The message names the rule and the layer. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0086,
        summary: "default wire load names no wire_load group",
        explanation: "The `default_wire_load` attribute of the Liberty file names a model for \
                      which the file has no `wire_load` group. The library keeps its models and \
                      no default, so a consumer finds no default wire-load model. The message \
                      names the model and the file. Severity: warning.",
    },
    CodeInfo {
        code: LB0087,
        summary: "pulling_resistance_unit is not a published value",
        explanation: "The `pulling_resistance_unit` attribute of the Liberty file is not one \
                      of `1ohm`, `10ohm`, `100ohm` or `1kohm` (Liberty Reference Manual \
                      R-2020.09, p30). The library stores no resistance unit, so the wire-load \
                      resistance has none. The message names the value and the file. Severity: \
                      warning.",
    },
    CodeInfo {
        code: LB0088,
        summary: "obstruction polygon stored as its bounding rectangle",
        explanation: "An obstruction `POLYGON` of a macro has edges at 45 degrees (and \
                      no other edge that is not horizontal or vertical), so the library \
                      cannot store it as the rectangles that cover it exactly. It stores \
                      the bounding rectangle of the polygon, which blocks at least \
                      everything the polygon blocks. A pin polygon with such an edge is \
                      `LB0072`. One note per build, with the count. Severity: note.",
    },
    CodeInfo {
        code: LB0089,
        summary: "LEF pin given twice with the same direction and use",
        explanation: "A macro of a cell LEF file has two `PIN` statements of one name, \
                      with the same `DIRECTION` and `USE` after the LEF defaults. The \
                      LEF reference does not say what a repeated pin means; the library \
                      reads the second statement as more ports of the first and keeps \
                      one pin with the ports of both. Two statements that differ in \
                      direction or use are `LB0041`. One note per build, with the count. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0090,
        summary: "Liberty pad_cell and the LEF class disagree",
        explanation: "A Liberty cell has `pad_cell : true` and the LEF macro of that name is \
                      not of class `PAD`, or the LEF macro has a signal or supply pad subclass \
                      (`PAD INPUT`, `PAD OUTPUT`, `PAD INOUT`, `PAD POWER`, `PAD AREAIO`) and \
                      the Liberty cell is not a pad cell. The message gives the LEF class and \
                      the Liberty value. Severity: error.",
    },
    CodeInfo {
        code: LB0091,
        summary: "Liberty pad pin direction and the LEF signal pad subclass disagree",
        explanation: "A macro of class `PAD INPUT`, `PAD OUTPUT` or `PAD INOUT` has a Liberty \
                      pin with `is_pad : true` whose direction is not `input`, `output` or \
                      `inout` respectively. The message gives the LEF subclass, the pin and its \
                      Liberty direction. Severity: error.",
    },
    CodeInfo {
        code: LB0092,
        summary: "Liberty pad marker of the wrong kind for the LEF pad subclass",
        explanation: "A macro of class `PAD POWER` has an `is_pad` pin that is a LEF \
                      signal pin, or a macro of class `PAD INPUT`, `PAD OUTPUT` or `PAD \
                      INOUT` has an `is_pad` pin or `pg_pin` that is a LEF power or \
                      ground pin. The message gives the LEF class and the pin. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0093,
        summary: "pad cell without an is_pad pin",
        explanation: "A Liberty cell has `pad_cell : true` and no pin or `pg_pin` with \
                      `is_pad : true`, which the Liberty Reference Manual R-2020.09 (p116) \
                      requires. The cell is kept as a pad cell and its pad pin is not known. \
                      The message names the cell. Severity: warning.",
    },
    CodeInfo {
        code: LB0094,
        summary: "voltage_unit or current_unit is not a published value",
        explanation: "The `voltage_unit` of the Liberty file is not one of `1mV`, `10mV`, \
                      `100mV` or `1V`, or its `current_unit` is not one of `1uA`, `10uA`, \
                      `100uA`, `1mA`, `10mA`, `100mA` or `1A` (Liberty Reference Manual R-2020.09, \
                      p22 and p33). The message names the attribute, the value and the file. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0095,
        summary: "drive_current without a current_unit",
        explanation: "A pin has `drive_current` and the Liberty file has no `current_unit`, \
                      which the reference gives no default (Liberty Reference Manual R-2020.09, \
                      p22), so the current is not known in mA. The message names the cell, the \
                      pin and the file. Severity: error.",
    },
    CodeInfo {
        code: LB0096,
        summary: "voltage name with two different values",
        explanation: "The `voltage_map` attributes, or the `input_voltage` or \
                      `output_voltage` groups, of one Liberty file give one name two \
                      different values. Two Liberty files of one build may give a name \
                      different values: each cell takes the value of its own file. The \
                      message names the supply or group and both values. Severity: \
                      error.",
    },
    CodeInfo {
        code: LB0097,
        summary: "a pad slots count is not a count",
        explanation: "The attributes of a Liberty cell that a `define_cell_area` types \
                      as `pad_slots` (Liberty Reference Manual R-2020.09, p35) give the \
                      bond pad count of the cell. One of them is not a whole number that \
                      is not negative, or the counts of the cell add up to more than the \
                      largest count of the library. The message names the cell, the \
                      attribute and the value. Severity: error.",
    },
    CodeInfo {
        code: LB0098,
        summary: "pin names a voltage level group the library lacks",
        explanation: "A pin has `input_voltage` or `output_voltage` that names a group \
                      which its own Liberty file does not define. The library keeps the \
                      name and has no levels for it. The message names the cell, the pin \
                      and the group. Severity: warning.",
    },
    CodeInfo {
        code: LB0099,
        summary: "I/O cell data of a cell that is not an I/O cell is not stored",
        explanation: "A Liberty cell that is not an I/O cell has attributes that the \
                      library keeps only for I/O cells: `dont_touch`, `is_filler_cell`, \
                      `is_pad`, `drive_current`, `input_voltage`, `output_voltage` or a `define_cell_area` resource. An I/O cell is a \
                      cell with `pad_cell`, a cell whose LEF class is `PAD` or `COVER`, \
                      and a cell of class `ENDCAP` with a corner subclass; the others do \
                      not keep these attributes. A library with no I/O cell also does \
                      not store `voltage_unit`, `current_unit`, `define_cell_area`, \
                      `voltage_map` and the level groups. One note per build with the \
                      number of statements and their names. Severity: note.",
    },
    CodeInfo {
        code: LB0100,
        summary: "obstruction polygon is malformed",
        explanation: "An obstruction `POLYGON` has fewer than three points or an edge that is not horizontal, vertical or at 45 degrees, which the LEF reference does not allow. The message names the macro and the layer. Severity: error.",
    },
    CodeInfo {
        code: LB0101,
        summary: "voltage_unit not given: 1V",
        explanation: "A Liberty file has `voltage_map` attributes or voltage level groups and no `voltage_unit`. The Liberty Reference Manual R-2020.09 (p33) gives the default 1V and the library applies it. The message names the file. Severity: note.",
    },
    CodeInfo {
        code: LB0102,
        summary: "is_filler_cell on a pad cell",
        explanation: "A Liberty cell has `is_filler_cell : true` and the LEF macro of that name has the subclass `PAD INPUT`, `PAD OUTPUT`, `PAD INOUT`, `PAD POWER` or `PAD AREAIO`, so one says the cell is a filler and the other a pad. The message gives both values. Severity: error.",
    },
    CodeInfo {
        code: LB0103,
        summary: "is_pad on a spacer or a corner",
        explanation: "A Liberty pin or `pg_pin` has `is_pad : true` and the LEF macro of that cell has the subclass `PAD SPACER` or a corner subclass of `ENDCAP`, which have no pad. The message gives the LEF class and the pin. Severity: error.",
    },
    CodeInfo {
        code: LB0104,
        summary: "pg_pin marked as the pad is a LEF signal pin",
        explanation: "A Liberty `pg_pin` has `is_pad : true` and the LEF pin of that name is a signal pin, not a power or ground pin. The message names the cell and the pin. Severity: error.",
    },
    CodeInfo {
        code: LB0105,
        summary: "several FOREIGN statements in a macro",
        explanation: "A LEF macro has more than one `FOREIGN` statement. The library keeps the \
                      first, which names the layout structure of the macro (LEF/DEF 6.0 p23). \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0106,
        summary: "unknown FOREIGN orientation",
        explanation: "The orientation of a `FOREIGN` statement is not N, S, E, W, FN, FS, FE or \
                      FW. The macro keeps its structure with north as the orientation, so the \
                      structure would be placed wrongly. Fix the LEF file. Severity: error.",
    },
    CodeInfo {
        code: LB0107,
        summary: "pg_pin of a pad cell without a LEF pin",
        explanation: "A cell with `pad_cell : true` has a `pg_pin` and the LEF macro has no \
                      pin of that name with `USE POWER` or `USE GROUND`. The Liberty files of \
                      pad cells list the supplies of the whole ring, and the LEF macro draws \
                      only some of them; the file is read as it is and the `pg_pin` has no \
                      shape. The message names the pin and the cell. For any other cell it is \
                      `LB0042`. Severity: warning.",
    },
    CodeInfo {
        code: LB0108,
        summary: "leakage values without leakage_power_unit",
        explanation: "A Liberty file has `cell_leakage_power` or `leakage_power` values and no \
                      `leakage_power_unit`. The reference gives no default unit (Liberty RM \
                      R-2020.09 p27), so the values have no unit, and the library keeps no \
                      leakage of this file rather than guess one. Severity: warning.",
    },
    CodeInfo {
        code: LB0109,
        summary: "unsupported leakage_power_unit",
        explanation: "The `leakage_power_unit` is not a power of ten times pW, nW, uW, mW or \
                      W. The library keeps no leakage of this file. The message names the \
                      unit. Severity: warning.",
    },
    CodeInfo {
        code: LB0110,
        summary: "power data without voltage_unit, 1V used",
        explanation: "A Liberty file has `internal_power` groups or a `nom_voltage` and no \
                      `voltage_unit`. The Liberty Reference Manual R-2020.09 (p33) gives the \
                      default 1V and the library applies it to the voltage and to the unit of \
                      the internal energy. The message names the file. Severity: note.",
    },
    CodeInfo {
        code: LB0112,
        summary: "internal power table with more than two axes not compiled",
        explanation: "An `internal_power` group uses a `power_lut_template` with more than \
                      two variables. The compiled library stores power tables with one or two \
                      axes and never drops an axis, so the group is not stored. The message \
                      names the cell, the pin, the template and its number of variables. \
                      Severity: warning.",
    },
    CodeInfo {
        code: LB0113,
        summary: "internal power table variable not supported",
        explanation: "A `power_lut_template` of an `internal_power` group has a variable other \
                      than `input_transition_time` and `total_output_net_capacitance`, such \
                      as `equal_or_opposite_output_net_capacitance`. The compiled library has \
                      no axis for it, so the group is not stored. The message names the \
                      variable. Severity: warning.",
    },
    CodeInfo {
        code: LB0114,
        summary: "internal power group has power and rise_power or fall_power",
        explanation: "An `internal_power` group has a `power` table together with a \
                      `rise_power` or `fall_power` table. A `power` table holds for both edges, \
                      so the group says the same thing twice. The group is not stored. Fix the \
                      group. Severity: error.",
    },
    CodeInfo {
        code: LB0115,
        summary: "internal power group names an unknown pin",
        explanation: "The `related_pin` of an `internal_power` group, or the pin that holds the \
                      group, is not a pin of the cell. The group, or that related pin of it, \
                      is not stored. Severity: warning.",
    },
    CodeInfo {
        code: LB0116,
        summary: "when condition of a power group names an unknown pin",
        explanation: "The `when` condition of a `leakage_power` or `internal_power` group names \
                      something that is not a pin of the cell. The group is not stored. The \
                      message names the group and the name. A condition that does not parse is \
                      `LIB0008`. Severity: warning.",
    },
    CodeInfo {
        code: LB0117,
        summary: "files give a different nom_voltage",
        explanation: "Two Liberty files of one library give a different `nom_voltage`. The \
                      library keeps the voltage of the first file that gives one. The message \
                      names both files. Severity: warning.",
    },
    CodeInfo {
        code: LB0118,
        summary: "internal power table without a usable power template",
        explanation: "A table of an `internal_power` group names a `power_lut_template` that \
                      the library does not define, or one with no variable. A \
                      `lu_table_template` never serves a power table. The group is not stored. \
                      The message names the template. Severity: error.",
    },
    CodeInfo {
        code: LB0119,
        summary: "internal power table indexes do not fit the template",
        explanation: "A table of an `internal_power` group has more indexes than its template \
                      has variables, has no index (neither the table nor the template gives \
                      the one a variable needs), or has an index that is not strictly \
                      increasing. The group is not stored. The message names the index. \
                      Severity: error.",
    },
    CodeInfo {
        code: LB0120,
        summary: "internal power table has the wrong number of values",
        explanation: "A table of an `internal_power` group has a number of `values` that is not \
                      the product of the lengths of its indexes, or a scalar table that does \
                      not have exactly one value. The group is not stored. The message names \
                      both counts. Severity: error.",
    },
    CodeInfo {
        code: LB0121,
        summary: "when condition of a power group cannot be lowered",
        explanation: "The `when` condition of a `leakage_power` or `internal_power` group names \
                      only pins of the cell but cannot be turned into a function, for example \
                      because it is too large. The group is not stored. The message names the \
                      group and the reason. An unknown name is `LB0116`. Severity: warning.",
    },
    CodeInfo {
        code: LB0122,
        summary: "leakage group with a mode is not used",
        explanation: "A `leakage_power` group has a `mode` attribute: it gives the leakage \
                      of the cell in one mode only, and the compiled library has no mode of \
                      a cell. The group is not stored, so its states take the cell value. \
                      The message names the cell; the count of groups is in the payload. \
                      Severity: note.",
    },
    CodeInfo {
        code: LB0123,
        summary: "internal power group with one edge table",
        explanation: "An `internal_power` group has `rise_power` or `fall_power` but not \
                      both. The reference requires both: a group with a `fall_power` must \
                      have a `rise_power` and the other way round (Reference Manual R-2020.09, \
                      p306; User Guide Volume 1, p330 and p333). The group is stored with the \
                      table of the missing edge empty, and the power analysis takes the energy \
                      of that edge as 0. The message names the cell, the pin and the missing \
                      table. Severity: warning.",
    },
    CodeInfo {
        code: LB0124,
        summary: "leakage groups of one supply pin overlap",
        explanation: "Two `leakage_power` groups with the same `related_pg_pin` (or both \
                      without one) have `when` conditions that hold in a common state. The \
                      reference requires exclusive conditions (User Guide Volume 1, R-2020.09, \
                      p306). Both groups are stored and the power analysis takes the first \
                      group, in file order, that holds. The message names the cell, the first \
                      pair of conditions and the number of overlapping pairs. \
                      Severity: warning.",
    },
    CodeInfo {
        code: LB0125,
        summary: "related_pg_pin is not a pin of the macro",
        explanation: "The `related_pg_pin` of a `leakage_power` or `internal_power` group is \
                      not a pin of the macro, for example because the LEF has no supply pins. \
                      The group is stored under an unknown rail (no supply pin) and its power \
                      is kept; the power analysis sums it with the groups of no rail. The \
                      message names the cell, the group and the supply pin. \
                      Severity: warning.",
    },
    CodeInfo {
        code: LB0126,
        summary: "cells took the default leakage of the library",
        explanation: "A cell has no `cell_leakage_power`, or a negative one, and takes the \
                      `default_cell_leakage_power` of the library (User Guide Volume 1, \
                      R-2020.09, p304 and p307). The message names the first such cell of the \
                      file; the count of cells is in the payload. Severity: note.",
    },
    CodeInfo {
        code: LB0127,
        summary: "clear_preset_var value is not L, H, N, T or X",
        explanation: "The `clear_preset_var1` or `clear_preset_var2` attribute of an `ff` or `latch` group has a value other than `L`, `H`, `N`, `T` or `X` (Liberty Reference Manual R-2020.09, p158, Table 10 for an `ff` group; p184, Table 14 for a `latch` group). The message names the attribute and the value. The group is not stored. Severity: error.",
    },
    CodeInfo {
        code: LB0128,
        summary: "clear_preset_var and the controls do not go together",
        explanation: "An `ff` or `latch` group has both `clear` and `preset` and neither `clear_preset_var1` nor `clear_preset_var2`, or it has one of them and not both controls. The manual requires either value when both controls are present, and both controls when either value is present (Liberty Reference Manual R-2020.09, p161 for an `ff` group; p184 for a `latch` group). The message names the group and what is missing. The group is stored as given. Severity: warning.",
    },
    CodeInfo {
        code: LB0129,
        summary: "output slew fit refitted without a negative input-slew term",
        explanation: "The least squares fit of the output slew of an arc edge, \
                      `f + g*h + k*s`, gave a negative `k`: the slew would fall as the input \
                      slew rises, which the tables do not mean. The fit is made again without \
                      the input-slew column (`k = 0`), the line in gain of the fit before the \
                      input-slew term. The message names the first such arc; the count is in \
                      the payload. Severity: note.",
    },
    CodeInfo {
        code: LB0130,
        summary: "scan flop found by function",
        explanation: "A flop has no `signal_type` scan role on its pins and no `test_cell` \
                      group, but its next state is a multiplexer of a data input and a scan in \
                      pin on a scan enable pin. The library build takes it as a scan flop and \
                      stores the pins it found. The message names the first such cell; the \
                      count is the number of cells in the file. Severity: note.",
    },
    CodeInfo {
        code: LB0131,
        summary: "test roles of a cell do not match the cell",
        explanation: "The `signal_type` roles of the pins of a cell (or of its `test_cell` \
                      group) do not describe a scan flop: a role is missing, two pins have the \
                      same role, a pin with a role is not an input or output pin of the cell, \
                      or the next state of the cell disagrees with the roles or with the \
                      `next_state` of the test cell. The message names the cell and the pin. \
                      The build fails. Severity: error.",
    },
    CodeInfo {
        code: LB0132,
        summary: "related pin is a supply pin of the wrong type",
        explanation: "A `related_power_pin`, `related_ground_pin` or `related_bias_pin` of a pin or of a `pg_pin` names a `pg_pin` of the cell that has no usable `pg_type` or a `pg_type` of the wrong kind (a power pin needs `primary_power`, `backup_power` or `internal_power`, a ground pin the ground types, a bias pin `nwell`, `pwell`, `deepnwell` or `deeppwell`; Liberty Reference Manual R-2020.09, p209, p210, p213, p269 and p270). The message names the cell, the pin, the attribute and the name. The pin keeps no related pin of that kind. Severity: error.",
    },
    CodeInfo {
        code: LB0133,
        summary: "isolation cell without its pin roles",
        explanation: "A cell with `is_isolation_cell : true` has not exactly one pin with `isolation_cell_enable_pin : true` and at least one with `isolation_cell_data_pin : true` (Liberty Reference Manual R-2020.09, p113 and p259). The message gives both counts. Severity: error.",
    },
    CodeInfo {
        code: LB0134,
        summary: "level shifter without a data pin",
        explanation: "A cell with `is_level_shifter : true` has no pin with `level_shifter_data_pin : true` (Liberty Reference Manual R-2020.09, p114 and p260). Severity: error.",
    },
    CodeInfo {
        code: LB0135,
        summary: "voltage_name is not in the voltage_map",
        explanation: "A `pg_pin` has a `voltage_name` that the `voltage_map` attributes of its Liberty file do not list, so its voltage is not known (Liberty Reference Manual R-2020.09, p39 and p209). The message names the cell, the supply pin, the name and the file. The supply pin keeps its name and no voltage. Severity: error.",
    },
    CodeInfo {
        code: LB0136,
        summary: "pin range overrides the cell range",
        explanation: "A pin has an `input_voltage_range` or `output_voltage_range` and its cell has one too, and they differ. The pin range is used for that pin (Liberty Reference Manual R-2020.09, p122; User Guide Volume 1, R-2020.09, p410). The message gives both ranges. Severity: note.",
    },
    CodeInfo {
        code: LB0137,
        summary: "Liberty class flag disagrees with the LEF class",
        explanation: "`is_tap_cell`, `is_decap_cell`, `is_macro_cell` or `antenna_diode_type` of a Liberty cell does not fit the LEF `CLASS` of the macro (User Guide Volume 1, R-2020.09, p112). The LEF class stays the class of the master. The message names the attribute and the class. Severity: warning.",
    },
    CodeInfo {
        code: LB0138,
        summary: "pg_pin without pg_type",
        explanation: "A `pg_pin` has no `pg_type`. The reference gives no default for the optional attribute (Liberty Reference Manual R-2020.09, p210), so the supply data of the pin is not stored and the build fails. The message names the cell and the pin. Severity: error.",
    },
    CodeInfo {
        code: LB0139,
        summary: "pg_type is not a listed value",
        explanation: "A `pg_pin` has a `pg_type` other than `primary_power`, `primary_ground`, `backup_power`, `backup_ground`, `internal_power`, `internal_ground`, `nwell`, `pwell`, `deepnwell` or `deeppwell` (Liberty Reference Manual R-2020.09, p210). The supply data of the pin is not stored. Severity: error.",
    },
    CodeInfo {
        code: LB0140,
        summary: "pin with more than one low-power role",
        explanation: "A pin sets more than one of `isolation_cell_enable_pin`, `isolation_cell_data_pin`, `level_shifter_enable_pin`, `level_shifter_data_pin`, `retention_pin` and `power_gating_pin`. The compiled library keeps one role for a pin, so the first is kept. The message names the attributes. Severity: error.",
    },
    CodeInfo {
        code: LB0141,
        summary: "low-power group read and not stored",
        explanation: "A `dc_current` group of a cell, or a `power_supply` group, a `voltage_state_range_list` group or a `pg_current_template` group of a library, is read by the parser and has no field in the compiled library. The message names the group; the count is in the payload. Severity: note.",
    },
    CodeInfo {
        code: LB0142,
        summary: "name has other values in another file",
        explanation: "Two Liberty files of one build give an `operating_conditions` group of one name with other values. The first is kept. The message names the file and the name. Severity: error.",
    },
    CodeInfo {
        code: LB0143,
        summary: "low-power voltage data without voltage_unit",
        explanation: "A Liberty file has voltage ranges or operating conditions and no `voltage_unit`. The Liberty Reference Manual R-2020.09 (p33) gives the default 1V and the library applies it. The message names the file. Severity: note.",
    },
    CodeInfo {
        code: LB0144,
        summary: "other default_operating_conditions in a later file",
        explanation: "A Liberty file of the build gives a `default_operating_conditions` name other than that of the first file that gives one (Liberty Reference Manual R-2020.09, p72). Each file has its own list of conditions, so this is not a conflict; the compiled library keeps the first name. The message names both files; the count is in the payload. Severity: note.",
    },
    CodeInfo {
        code: LB0145,
        summary: "related pin is no supply pin of the master",
        explanation: "A `related_power_pin`, `related_ground_pin` or `related_bias_pin` of a pin or of a `pg_pin` names something that is not a `pg_pin` of the cell, or a `pg_pin` that is not a pin of the LEF macro. Real files do this, so it is a warning (Liberty Reference Manual R-2020.09, p209, p269 and p270). The message names the cell, the pin, the attribute and the name. The pin keeps no related pin of that kind. Severity: warning.",
    },
    CodeInfo {
        code: LB0146,
        summary: "default operating conditions name no group",
        explanation: "A `default_operating_conditions` attribute names a condition that no `operating_conditions` group of the Liberty files of the build has (Liberty Reference Manual R-2020.09, p72). The compiled library stores no default instead of a name it cannot find. The message names the file and the name. Severity: warning.",
    },
    CodeInfo {
        code: LB0147,
        summary: "negative pulse width or period",
        explanation: "A `constraint_high` or `constraint_low` of a `min_pulse_width` group, or the `constraint` of a `minimum_period` group, is negative after unit conversion (Liberty Reference Manual R-2020.09, p312 and p314). The value is left out of the compiled group, which keeps its conditions. The message names the pin and the attribute. Severity: error.",
    },
    CodeInfo {
        code: LB0148,
        summary: "a netlist text has no valid header or library line",
        explanation: "A netlist text for `pass.run` and the pass tests starts with the line `sc.netlist 1`, then the lines `liberty <path>`, `tech_lef <path>` and `cell_lef <path>` (paths relative to the directory of the text; a `liberty` and a `tech_lef` line are needed), then structural Verilog. The text is empty or its first line is another, or (read with its library lines) a `liberty` or `tech_lef` line is missing or given twice. A text read with a library set that the caller built has the header line only: it has no library lines, and a library line there is Verilog that the reader refuses. The message names the line. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0149,
        summary: "a file named by a netlist text cannot be read",
        explanation: "A `liberty`, `tech_lef` or `cell_lef` line of a netlist text names a file that does not exist or cannot be read. The path is relative to the directory of the text. The message names the line and the cause. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0150,
        summary: "the library of a netlist text does not load",
        explanation: "The files named by the library lines of a netlist text build a library, but the library does not load into a library set (a cell name twice, a list that is not valid) or the database refuses it; a text read with a library set that the caller built (no library lines) fails here only when the database refuses the set. The message names the first library line, or the header line when the text has no library line, and the cause. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0151,
        summary: "a sdc line of a netlist text holds a command outside the subset",
        explanation: "A `sdc` line of a netlist text is one SDC command: `create_clock`, `set_clock_transition`, `set_input_delay`, `set_output_delay`, `set_input_transition`, `set_load`, `set_dont_touch`, `set_max_fanout` or `set_multicycle_path`. Another command is not read, because the text form is for small cases. The message names the line and the command. The SDC reader reports an error in the command itself with its own code. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0152,
        summary: "a wire_rc, die, place or pin line of a netlist text is malformed",
        explanation: "A `wire_rc <kOhm per um> <fF per um>`, `die <x0> <y0> <x1> <y1>`, `place <instance> <x> <y> [<orientation>] [fixed]` or `pin <port> <x> <y> [<orientation>] [fixed]` line has the wrong number of fields, a number that does not read (the coordinates are integers in database units, the resistance and capacitance are numbers of at least 0), corners out of order, an orientation that is not N, S, E, W, FN, FS, FE or FW, or it repeats what the text has once (`wire_rc`, `die`, or the `place` line of one instance). The message names the line and the field. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0153,
        summary: "a place or pin line of a netlist text names no instance by its path or no port of the top module",
        explanation: "The name of a `place` line is no instance by its path from the top module (`g0` in the top module, `u0/g1` in the module of the instance `u0`), or the name of a `pin` line is no port of the top module (a bit of a vector port is written `a[3]`). The message names the line and the name. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0154,
        summary: "a netlist text with constraints or placement has no wire_rc line",
        explanation: "The text has a `sdc`, `die`, `place` or `pin` line and no `wire_rc` line, so the timer takes the wire resistance and capacitance per unit length as the average of the routing layers of the technology file (the default of the wire knobs). Add a `wire_rc` line to fix them in the case. Severity: note.",
    },
    CodeInfo {
        code: LB0155,
        summary: "a netlist text cannot print the placement of an instance that has no path from the top",
        explanation: "The database holds a placed instance that has no path from the top: a module on the way has more than one instance, or the top does not reach it. The leaf instances of a module with more than one instance are one object for all of them, so the text form has no `place` line for them. Nothing is printed. Severity: error.",
    },
    CodeInfo {
        code: LB0156,
        summary: "shapes on an undefined OVERLAP layer are not stored",
        explanation: "A macro has pin or obstruction shapes on the layer `OVERLAP`, the name of the overlap layer of the LEF reference, and the technology LEF defines no layer of that name. The shapes give the overlap area of the macro, which the library does not store, so they are dropped. A technology that defines the layer (`TYPE OVERLAP`) keeps its shapes like those of any other layer. One note per build, with the count. Severity: note.",
    },
    CodeInfo {
        code: LB0157,
        summary: "a Liberty file is converted to the units and thresholds of the first file",
        explanation: "A further Liberty file of a build (`lib.build` with `extra_liberty`) has a time or capacitance unit, a library threshold or a slew derate other than the first file. Its numbers are converted to ps, fF and nW with its own unit attributes, and its cells keep its own thresholds and derate on their pins, so nothing is lost. The message names the file, the units it has and those of the first file, and each threshold that differs with both values. One note per file. Severity: note.",
    },
    CodeInfo {
        code: LB0158,
        summary: "the Vt class labels of a build do not match its Liberty files",
        explanation: "A build (`lib.build` with `vt_classes`) gives the Vt class of each Liberty file by a label. The labels are either none, or exactly one for each Liberty file in the order `liberty`, then `extra_liberty`, and none is empty. The message gives the number of labels and files, or the file whose label is empty. The labels are not matched to the files by name or by guess. Severity: error.",
    },
    CodeInfo {
        code: LB0159,
        summary: "a Vt class label disagrees with the implant layers of its cells",
        explanation: "The cells of one declared Vt class have obstructions on different sets of implant layers (`TYPE IMPLANT` in the technology LEF), or two declared classes have cells with the same set. Cells with no implant obstruction do not count. A declared label stands for the class where the LEF has no implant layers; where it has them, both must name the same classes. The message names the classes and the layer sets. Neither source is preferred and no library is built. Severity: error.",
    },
    CodeInfo {
        code: LB0160,
        summary: "two instances of a netlist text have the same path from the top",
        explanation: "A `place` line names a path (`u0/g1`) that two instances of the design have, because an instance of the top is named with an escaped name that holds a `/` (`\\u0/g1 `) and the instance `g1` of the module of `u0` has the same path, or the printed placement would write one path for two placed instances. The text form names an instance by its path, so it cannot tell the two apart. Nothing runs. Rename the instance that has the `/`. Severity: error.",
    },
    CodeInfo {
        code: LB0161,
        summary: "output current vectors without a current_unit",
        explanation: "A timing group of the Liberty file has `output_current_rise` or `output_current_fall` vectors and the library has no `current_unit`. The reference gives no default (Liberty Reference Manual R-2020.09 p22), so the current of the vectors has no unit and no driver waveform is built. Add the `current_unit` of the file. Severity: error.",
    },
    CodeInfo {
        code: LB0162,
        summary: "output current vectors without a usable nom_voltage",
        explanation: "A timing group of the Liberty file has `output_current_rise` or `output_current_fall` vectors and the library has no `nom_voltage`, or it is not a positive voltage. The fraction of the swing that a vector has made is its charge over the load times the swing, so the swing must be known. The message names the file. Add the `nom_voltage` of the operating point. Severity: error.",
    },
    CodeInfo {
        code: LB0163,
        summary: "no nom_voltage for the fitted driver",
        explanation: "A Liberty file has an arc and output edge with a delay table and no usable CCS current waveform, so the build fits a current source to its delay and slew tables, and the library has no `nom_voltage` or it is not a positive voltage. The current of the fit is in mA for a swing in V, so the swing must be known; these edges have no fitted driver and the timer, in waveform mode, times them with the effective capacitance model. The message names the file. It is given once for each file. Add the `nom_voltage` of the operating point. Severity: note.",
    },
    CodeInfo {
        code: LB0164,
        summary: "a row line of a netlist text is malformed",
        explanation: "A `row <name> <site> <x> <y> <orientation> <count> <step x> <step y>` line (the fields of a DEF `ROW` statement: the origin and the step are integers in database units, the count is a whole number of at least 1, the orientation is N, S, E, W, FN, FS, FE or FW) has the wrong number of fields or a field that does not read. The message names the line and the field. Nothing runs. Severity: error.",
    },
    CodeInfo {
        code: LB0165,
        summary: "a gzip-compressed input does not decompress",
        explanation: "An input file of the build starts with the gzip magic bytes (1f 8b), so it is read as gzip, and the stream is damaged: a bad header, a failed checksum or length check, bad compressed data, or a file that ends before the end of the stream. The message names the file and what the decoder found. A file is taken as gzip by its first two bytes, never by its name, and all its members are read one after the other. The file is not read as plain text and no library is built. Compress the file again from its source. Severity: error.",
    },
    CodeInfo {
        code: LB0167,
        summary: "wire-load group has other values in another file",
        explanation: "Two Liberty files of one build (`lib.build` with `extra_liberty`) give a `wire_load` or `wire_load_selection` group of one name with other values, after each file is converted with its own units (Liberty Reference Manual R-2020.09, pp94 to 97). A group is found by its name, so only one can be in the library, and the build does not choose. The message names both files and the group. Severity: error.",
    },
    CodeInfo {
        code: LB0168,
        summary: "other default wire-load model or mode in a later file",
        explanation: "A further Liberty file of a build (`lib.build` with `extra_liberty`) gives a `default_wire_load` or `default_wire_load_mode` other than that of the first file that gives one. The compiled library has one default and keeps the first; the models of both files are in it. The message names the attribute, both values and both files. Severity: note.",
    },
    CodeInfo {
        code: LB0169,
        summary: "wire-load resistance of a further file without a comparable unit",
        explanation: "A further Liberty file of a build (`lib.build` with `extra_liberty`) has a `wire_load` group with a `resistance`, and `pulling_resistance_unit` is known for this file or for the files before it, but not for both. The library has one unit for the resistances of its models, so this one cannot be converted. The model is kept without its resistance. The message names the file and the model. Severity: warning.",
    },
    CodeInfo {
        code: LB0170,
        summary: "mask above the mask count of its layer",
        explanation: "A shape of a macro pin, obstruction or fixed via, or a `LEF58_EOLKEEPOUT` or `LEF58_SPACINGTABLE` rule of a layer, names a mask (`MASK maskNum`) above the number of masks of the layer (LEF/DEF 6.0 p49 and p108). A layer has the number of its `MASK` statement, and one mask without the statement. The message names the owner, the mask, the layer and its count. Correct the mask number, or the `MASK` statement of the layer in the technology LEF. Severity: error.",
    },
    CodeInfo {
        code: LB0171,
        summary: "shape without a mask in a FIXEDMASK macro",
        explanation: "A macro has `FIXEDMASK`, or a LEF file of the library has it for all macros, and a pin or obstruction shape of the macro on a layer with several masks has no `MASK` (LEF/DEF 6.0 p14 and p23: the shapes of such a macro should all have a mask). Exempt are a layer that `LEF58_LAYERMASKSHIFT` lets shift and an obstruction with its own `SPACING`. The shape is stored without a mask, which is not mask 1. The message names the first macro and layer and the number of shapes. Severity: warning.",
    },
    CodeInfo {
        code: LB0172,
        summary: "fixed via with masks on some cuts only",
        explanation: "A fixed via of the technology LEF gives a `MASK` to some of its cut shapes and none to others. The cuts of a fixed via are all with a mask or all without one (LEF/DEF 6.0 p88). The message names the via. Severity: error.",
    },
    CodeInfo {
        code: LB0173,
        summary: "library built from LEF alone",
        explanation: "The build (`lib.build`) is given no Liberty file, so the library holds the layers, vias, sites, and the size, pins and shapes of the cells, and no delay, power, function or pin capacitance. It serves the commands that need the geometry only, such as `io.read_def` and the views. A command that needs timing or cell functions finds none in it. Give the Liberty files in `liberty` to have them. Severity: note.",
    },
    CodeInfo {
        code: LB0174,
        summary: "cell left out: pin names differ between Liberty and LEF",
        explanation: "The signal pins of a Liberty cell and of its LEF macro have different names: a pin is in one view and not in the other (power and ground pins and Liberty `internal` pins are not compared). The two views then do not describe one cell, and the build cannot tell which name is right, so it leaves the cell out of the library, with its LEF macro, and goes on with the others. The message names the cell, the Liberty file and the LEF file, the pins only in Liberty and the pins only in LEF. Make the two files give the same pin names to have the cell. If the pin names of a whole kit disagree (bus notation such as `A[0]` and `A0`, or letter case), every cell of that file is left out, with one warning each, and a netlist that uses those cells fails later; the build does not fold names. A cell with no LEF macro (`LB0003`), a cell in two Liberty files (`LB0005`) and a pin that disagrees in direction (`LB0038`) are not this case. Severity: warning.",
    },
    CodeInfo {
        code: LB0175,
        summary: "routing layers and extraction metals differ in number",
        explanation: "The build is given extraction rules (`rcx_rules`), and the technology LEF has another number of routing layers than the rules file has metals (`LayerCount`). The metals of the tables are numbered from the lowest routing layer, so a library with another count would give a wire the tables of another metal. The message gives both counts and the names of the routing layers. Give the rules file of this technology, or the technology LEF of the rules. Severity: error.",
    },
    CodeInfo {
        code: LB0176,
        summary: "extraction table names a metal the file does not declare",
        explanation: "A table of the extraction rules file belongs to a metal below 1 or above the `LayerCount` of the same file, so the file contradicts itself. The message gives the metal, the context of the table and the count. Give a complete rules file. Severity: error.",
    },
    CodeInfo {
        code: LB0177,
        summary: "extraction rules file cannot be used",
        explanation: "The build is given extraction rules (`rcx_rules`) and the rules reader refuses the file. The diagnostics of the reader (`RCX` codes) come with this one and name the line. Severity: error.",
    },
    CodeInfo {
        code: LB0178,
        summary: "two sources of wire data",
        explanation: "The build is given an interconnect model file (`rc_model`) and also `layer_rc`, `via_rc` or `rcx_rules`. The model is the one source of the resistance and capacitance of a library, and values of two sources are never mixed. The message names the other parameters. Leave them out, or leave `rc_model` out. Severity: error.",
    },
    CodeInfo {
        code: LB0179,
        summary: "choice of the wire model not usable",
        explanation: "A value that goes with the model file in `rc_model` is not valid: `temp_c` is not a finite number, `track_fill` is not above 0 and at most 1, or an entry of `layer_map` is not `layer=name`, names no routing layer of the technology LEF, or names a layer twice. The message gives the value. Severity: error.",
    },
    CodeInfo {
        code: LB0180,
        summary: "routing layer not in the model file",
        explanation: "The model file of `rc_model` has no wire layer with the name of a routing layer of the technology LEF: no layer has it as its own name or as the one for LEF files (`aliases`), or several have it there. The message names the layers and lists those of the file. Give the other name in `layer_map` as `layer=name`, or `layer=` to leave the layer out; it then has no resistance and capacitance at all. Severity: error.",
    },
    CodeInfo {
        code: LB0181,
        summary: "no value in the model file for a default wire or via",
        explanation: "The library takes the resistance and capacitance of each layer from the model file: those of a wire of the default width on the tracks of the technology LEF, and those of a cut of its vias. The model has no answer for a wire, or for none of the vias of a cut layer: a size outside its tables, a layer without a resistance, one without temperature coefficients at another temperature than its nominal one, or a layer of the file between two layers of the LEF. The message names the layer and the reason. No other value is taken in its place. Severity: error.",
    },
    CodeInfo {
        code: LB0182,
        summary: "model file replaces the wire data of the LEF",
        explanation: "The technology LEF has resistances or capacitances of layers, and the build is given `rc_model`. The library has the values of the model only. The message gives the number of layers. Severity: note.",
    },
    CodeInfo {
        code: LB0183,
        summary: "via definition without a resistance in the model file",
        explanation: "The model file of `rc_model` has no answer for a via definition of the technology LEF: a cut of another size, metal that does not cover it, or a definition without a cut shape. The via has no resistance in the library. The message names the via and the reason. Severity: warning.",
    },
    CodeInfo {
        code: LB0184,
        summary: "wires and cells for different temperatures",
        explanation: "The wire resistance of the library is for `temp_c` of `rc_model`, and a Liberty file of the build is for another temperature: its `nom_temperature`, or that of its `default_operating_conditions` (of its only `operating_conditions` group without a default). The message names both. Some signoff corners pair them on purpose; if this one does not, give the temperature of the cells as `temp_c`. Files of one temperature are one warning, and a file without a temperature is not compared. Severity: warning.",
    },
    CodeInfo {
        code: LB0185,
        summary: "cut layer without a via definition",
        explanation: "The library is built with `rc_model`, and the technology LEF has no via definition of a cut layer between two routing layers of the model. The resistance of a cut depends on its size, which only a via gives, so the layer has none, and a wire estimate that passes the layer counts 0 there. The message names the layer. Severity: warning.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lb_codes_are_registered_once() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("LB"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
        }
    }
}
