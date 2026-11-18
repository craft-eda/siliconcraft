//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// Bookshelf syntax error.
pub const BKS0001: Code = Code::error("BKS0001");
/// A Bookshelf construct the reader rejects (error).
pub const BKS0002: Code = Code::error("BKS0002");
/// A Bookshelf construct the reader ignores (note, folded per construct).
pub const BKS0003: Code = Code::note("BKS0003");
/// A Bookshelf keyword that is not in the Limbo grammar (warning, folded per keyword).
pub const BKS0004: Code = Code::warning("BKS0004");
/// A Bookshelf value of the wrong type or range.
pub const BKS0005: Code = Code::error("BKS0005");
/// A declared Bookshelf count that differs from what the file lists (warning).
pub const BKS0006: Code = Code::warning("BKS0006");
/// A Bookshelf file kind given twice in the `.aux` file.
pub const BKS0007: Code = Code::error("BKS0007");
/// A node in a Bookshelf `.nets` or `.pl` file that `.nodes` does not list.
pub const BKS0101: Code = Code::error("BKS0101");
/// A Bookshelf node without a `.pl` line.
pub const BKS0102: Code = Code::error("BKS0102");
/// A Bookshelf net name used twice.
pub const BKS0103: Code = Code::error("BKS0103");
/// A Bookshelf `.pl` file that gives a node twice.
pub const BKS0104: Code = Code::error("BKS0104");
/// Bookshelf rows that differ in height or site width.
pub const BKS0105: Code = Code::error("BKS0105");
/// A Bookshelf load into a design that has a netlist or a library set.
pub const BKS0106: Code = Code::error("BKS0106");
/// Bookshelf rows read as orientation `N` (warning, once).
pub const BKS0107: Code = Code::warning("BKS0107");
/// A Bookshelf pin without an offset, placed at the node centre (note, folded).
pub const BKS0108: Code = Code::note("BKS0108");
/// A Bookshelf length that is not a whole number of DBU or is out of range.
pub const BKS0109: Code = Code::error("BKS0109");
/// A Bookshelf node with more than 65535 net pins.
pub const BKS0110: Code = Code::error("BKS0110");
/// A node name listed twice in a Bookshelf `.nodes` file.
pub const BKS0111: Code = Code::error("BKS0111");
/// A Bookshelf design with more masters than a `u32` numbers.
pub const BKS0112: Code = Code::error("BKS0112");
/// Bookshelf fixed nodes that lie outside the die (note, folded).
pub const BKS0113: Code = Code::note("BKS0113");
/// The masters or the library set do not match the Bookshelf design.
pub const BKS0114: Code = Code::error("BKS0114");
/// A Bookshelf design without rows: the site defaults to 1 by 1 and there is no die (note).
pub const BKS0115: Code = Code::note("BKS0115");
/// A Bookshelf design with more nodes, nets, pins, terminals or rows than 32 bits count.
pub const BKS0116: Code = Code::error("BKS0116");
/// A `.nodes` path with no file stem to name the top module.
pub const BKS0117: Code = Code::error("BKS0117");
/// A Bookshelf file with more errors than the reader reports.
pub const BKS0118: Code = Code::error("BKS0118");
/// The `Sitespacing` of a row of one site differs from its `Sitewidth` and is not kept (note, folded).
pub const BKS0119: Code = Code::note("BKS0119");
/// The database units per micron are not exact in decimal.
pub const BKS0201: Code = Code::error("BKS0201");
/// A connected master pin has no shapes, so it has no offset.
pub const BKS0202: Code = Code::error("BKS0202");
/// An output file is in another directory than the `.aux` file.
pub const BKS0203: Code = Code::error("BKS0203");
/// The design cannot be written as Bookshelf files: it is not flat.
pub const BKS0204: Code = Code::error("BKS0204");
/// A live pin sits on a net tied to a constant.
pub const BKS0205: Code = Code::error("BKS0205");
/// Unplaced instances written as placed (note, folded).
pub const BKS0206: Code = Code::note("BKS0206");
/// A fixed node kind with a status that is not fixed.
pub const BKS0207: Code = Code::error("BKS0207");
/// The design has no library set.
pub const BKS0208: Code = Code::error("BKS0208");
/// A placement row that cannot be written.
pub const BKS0209: Code = Code::error("BKS0209");
/// A net pin that is not a pin of its master.
pub const BKS0210: Code = Code::error("BKS0210");
/// A name that Bookshelf cannot hold.
pub const BKS0211: Code = Code::error("BKS0211");
/// A row orientation or pin direction written as the nearest Bookshelf form (note).
pub const BKS0212: Code = Code::note("BKS0212");

/// DEF syntax error, including an unclosed string and a missing `;` or `END`.
pub const DEF0001: Code = Code::error("DEF0001");
/// A DEF construct the reader rejects (error).
pub const DEF0002: Code = Code::error("DEF0002");
/// A DEF construct the reader ignores (note, folded per construct).
pub const DEF0003: Code = Code::note("DEF0003");
/// A DEF construct that is not in the published references (warning, folded per construct).
pub const DEF0004: Code = Code::warning("DEF0004");
/// A DEF value of the wrong type, arity or range.
pub const DEF0005: Code = Code::error("DEF0005");
/// DEF units that cannot be converted exactly to the library units.
pub const DEF0006: Code = Code::error("DEF0006");
/// A declared section count that differs from the items read (warning).
pub const DEF0007: Code = Code::warning("DEF0007");
/// A DEF construct that the declared `VERSION` does not define (warning, folded).
pub const DEF0008: Code = Code::warning("DEF0008");
/// A DEF file without a `VERSION` statement (warning).
pub const DEF0009: Code = Code::warning("DEF0009");
/// A DEF file without a `UNITS DISTANCE MICRONS` statement (error).
pub const DEF0010: Code = Code::error("DEF0010");
/// A `VERSION` that is not one of the checked versions (warning).
pub const DEF0011: Code = Code::warning("DEF0011");
/// A DEF statement, section or option given twice (error).
pub const DEF0012: Code = Code::error("DEF0012");
/// A published default that the reader uses for a missing DEF statement (note, folded).
pub const DEF0013: Code = Code::note("DEF0013");
/// An unplaced DEF 6.0 pin keeps only the size of its absolute shape (note, folded).
pub const DEF0014: Code = Code::note("DEF0014");

/// A DEF route path is neither horizontal nor vertical.
pub const DEF0015: Code = Code::error("DEF0015");

/// A DEF route path has zero length.
pub const DEF0016: Code = Code::error("DEF0016");

/// DEF wiring names a layer that the library set does not have.
pub const DEF0134: Code = Code::error("DEF0134");

/// DEF wiring names a via that neither `VIAS` nor the library set defines.
pub const DEF0135: Code = Code::error("DEF0135");

/// A DEF via does not connect the layer of the path it sits on.
pub const DEF0136: Code = Code::error("DEF0136");

/// The vias of DEF wiring are more than the file allows.
pub const DEF0137: Code = Code::error("DEF0137");

/// DEF wiring names a non-default rule that the file does not define.
pub const DEF0138: Code = Code::error("DEF0138");

/// A non-default rule without a width on a layer that its wiring uses.
pub const DEF0142: Code = Code::error("DEF0142");

/// A net of the file that the netlist knows under another name (note, folded).
pub const DEF0143: Code = Code::note("DEF0143");

/// A DEF `VIAS` entry that the database cannot hold.
pub const DEF0139: Code = Code::error("DEF0139");

/// DEF wiring that the database rejects.
pub const DEF0140: Code = Code::error("DEF0140");

/// The wiring of a net that the netlist lacks is skipped.
pub const DEF0141: Code = Code::note("DEF0141");

/// The DEF writer cannot write a wire width in DEF 5.8.
pub const DEF0217: Code = Code::error("DEF0217");

/// The DEF writer cannot write a route row in the requested version.
pub const DEF0218: Code = Code::error("DEF0218");

/// The DEF writer cannot write a zero-length route path.
pub const DEF0219: Code = Code::error("DEF0219");

/// A supply net given to the DEF writer is not a live net.
pub const DEF0220: Code = Code::error("DEF0220");

/// Two supply nets given to the DEF writer name the same net.
pub const DEF0221: Code = Code::error("DEF0221");
/// Two ring nets for the DEF writer have one name.
pub const DEF0222: Code = Code::error("DEF0222");

/// A DEF component whose master is not a cell of the library set.
pub const DEF0101: Code = Code::error("DEF0101");
/// A DEF component that is not an instance of the netlist.
pub const DEF0102: Code = Code::error("DEF0102");
/// A DEF component whose master differs from the netlist instance.
pub const DEF0103: Code = Code::error("DEF0103");
/// A DEF net whose connections differ from the netlist.
pub const DEF0104: Code = Code::error("DEF0104");
/// A net connection that names a pin the master does not have.
pub const DEF0105: Code = Code::error("DEF0105");
/// A DEF file that builds a design but has no `DIEAREA`.
pub const DEF0106: Code = Code::error("DEF0106");
/// A DEF file that builds a design but has no `ROW`.
pub const DEF0107: Code = Code::error("DEF0107");
/// A `ROW` whose site is not in the library set.
pub const DEF0108: Code = Code::error("DEF0108");
/// A layer that is not in the library set.
pub const DEF0109: Code = Code::error("DEF0109");
/// A pin without `DIRECTION` when DEF builds the netlist.
pub const DEF0110: Code = Code::error("DEF0110");
/// Instances that are not placed when the caller requires placement.
pub const DEF0111: Code = Code::error("DEF0111");
/// A top port without a `PINS` entry (note, folded).
pub const DEF0112: Code = Code::note("DEF0112");
/// A design without a library set.
pub const DEF0113: Code = Code::error("DEF0113");
/// A name used twice in one section.
pub const DEF0114: Code = Code::error("DEF0114");
/// A `DESIGN` name that differs from the top module.
pub const DEF0115: Code = Code::error("DEF0115");
/// A netlist with a module instance in the top module, so it is not flat.
pub const DEF0116: Code = Code::error("DEF0116");
/// A netlist instance that `COMPONENTS` does not list (note, folded).
pub const DEF0117: Code = Code::note("DEF0117");
/// A `PINS` entry that is not a port of the top module.
pub const DEF0118: Code = Code::error("DEF0118");
/// A group pattern that matches no component.
pub const DEF0119: Code = Code::warning("DEF0119");
/// A `COVER` status read as fixed (note, folded).
pub const DEF0120: Code = Code::note("DEF0120");
/// A design that has a floorplan already.
pub const DEF0121: Code = Code::error("DEF0121");
/// A physical-only component added to the netlist (note, folded).
pub const DEF0122: Code = Code::note("DEF0122");
/// A special item or supply pin skipped (note, folded).
pub const DEF0123: Code = Code::note("DEF0123");
/// A `POWER` or `GROUND` net loaded as a plain net (note, folded).
pub const DEF0124: Code = Code::note("DEF0124");
/// A net or group that names a component, pin or region the file does not declare.
pub const DEF0125: Code = Code::error("DEF0125");
/// Two assignments that conflict: a pin on two nets or a component in two groups.
pub const DEF0126: Code = Code::error("DEF0126");

/// A DEF construct that is stored in the nearest database form (note, folded).
pub const DEF0127: Code = Code::note("DEF0127");
/// A `PINS` entry that disagrees with the netlist port.
pub const DEF0128: Code = Code::error("DEF0128");
/// A netlist net without connections that `NETS` lacks (note, folded).
pub const DEF0129: Code = Code::note("DEF0129");
/// A component that unplaces an instance the netlist had placed (note, folded).
pub const DEF0130: Code = Code::note("DEF0130");
/// A netlist with two nets of the same name (error).
pub const DEF0131: Code = Code::error("DEF0131");
/// A name that contains a divider other than `/`, which a build keeps as written (note, folded).
pub const DEF0132: Code = Code::note("DEF0132");
/// The group patterns of a file need more matching work than the limit (error).
pub const DEF0133: Code = Code::error("DEF0133");

/// A design that is not flat cannot be written as DEF (error).
pub const DEF0201: Code = Code::error("DEF0201");
/// A design without a die area cannot be written as DEF (error).
pub const DEF0202: Code = Code::error("DEF0202");
/// A name that DEF cannot carry (error).
pub const DEF0203: Code = Code::error("DEF0203");
/// A DEF version the writer cannot write (error).
pub const DEF0204: Code = Code::error("DEF0204");
/// A pin or port on a constant net, which needs a tie cell (error).
pub const DEF0205: Code = Code::error("DEF0205");
/// Database content that DEF cannot express (error).
pub const DEF0206: Code = Code::error("DEF0206");
/// A design that lacks a part DEF needs: the top module or the library set (error).
pub const DEF0207: Code = Code::error("DEF0207");
/// Two objects of one kind that share a name (error).
pub const DEF0208: Code = Code::error("DEF0208");
/// A design whose tables disagree with each other (error).
pub const DEF0210: Code = Code::error("DEF0210");
/// A constant net without connections is not written (note, folded).
pub const DEF0211: Code = Code::note("DEF0211");
/// Bus declarations are not written (note, folded).
pub const DEF0212: Code = Code::note("DEF0212");
/// A DEF 6.0 pin does not keep its point, orientation and relative shape (note, folded).
pub const DEF0215: Code = Code::note("DEF0215");
/// The shape of an unplaced I/O pin is not written in DEF 6.0 (note, folded).
pub const DEF0216: Code = Code::note("DEF0216");

/// The input is longer than `u32::MAX` bytes, so spans cannot address it.
pub const IO0001: Code = Code::error("IO0001");
/// A file could not be read or written.
pub const IO0002: Code = Code::error("IO0002");
/// A reader coverage tally past its cap of distinct constructs (warning, once per file).
pub const IO0003: Code = Code::warning("IO0003");

/// LEF syntax error, including a block opener in the wrong context.
pub const LEF0001: Code = Code::error("LEF0001");
/// A LEF construct the reader rejects (error).
pub const LEF0002: Code = Code::error("LEF0002");
/// A LEF construct the reader ignores (note, folded per construct).
pub const LEF0003: Code = Code::note("LEF0003");
/// A LEF construct that is not in the published reference (warning, folded per construct).
pub const LEF0004: Code = Code::warning("LEF0004");
/// A LEF value of the wrong type or arity.
pub const LEF0005: Code = Code::error("LEF0005");
/// A LEF `UNITS` factor other than 1.
pub const LEF0006: Code = Code::error("LEF0006");
/// A LEF construct that the declared `VERSION` does not define (warning, folded per construct).
pub const LEF0007: Code = Code::warning("LEF0007");
/// A LEF file without `VERSION` uses constructs that only some versions define (note, once).
pub const LEF0008: Code = Code::note("LEF0008");
/// A LEF file with an unchecked `VERSION` uses constructs that only some versions define (note,
/// once).
pub const LEF0009: Code = Code::note("LEF0009");
/// A rule on a pin port layer that LEF 6.0 ignores (note, folded per construct).
pub const LEF0010: Code = Code::note("LEF0010");
/// A LEF antenna rule before any `ANTENNAMODEL` of its layer (note, folded per construct).
pub const LEF0011: Code = Code::note("LEF0011");
/// A LEF pin antenna statement before any `ANTENNAMODEL` of its pin (note, folded per construct).
pub const LEF0012: Code = Code::note("LEF0012");
/// A `PWL` antenna table whose diffusion areas do not strictly ascend.
pub const LEF0013: Code = Code::error("LEF0013");

/// Liberty syntax error.
pub const LIB0001: Code = Code::error("LIB0001");
/// Liberty groups nested deeper than [`crate::MAX_DEPTH`].
pub const LIB0002: Code = Code::error("LIB0002");
/// A Liberty number that is not finite.
pub const LIB0003: Code = Code::error("LIB0003");
/// A Liberty construct the reader rejects (error).
pub const LIB0004: Code = Code::error("LIB0004");
/// A Liberty construct the reader ignores (note, folded per construct).
pub const LIB0005: Code = Code::note("LIB0005");
/// A Liberty construct that is not in the published reference (warning, folded per construct).
pub const LIB0006: Code = Code::warning("LIB0006");
/// A Liberty value of the wrong type or arity.
pub const LIB0007: Code = Code::error("LIB0007");
/// A bad Liberty function expression.
pub const LIB0008: Code = Code::error("LIB0008");
/// A Liberty table whose `values` count is not the product of its local index lengths.
pub const LIB0009: Code = Code::error("LIB0009");
/// A physical library group (`phys_library`) where a `library` group is expected (error).
pub const LIB0010: Code = Code::error("LIB0010");
/// A Liberty library without `delay_model`: the published default `table_lookup` applies (note).
pub const LIB0011: Code = Code::note("LIB0011");
/// A Liberty `delay_model` other than `table_lookup` (error).
pub const LIB0012: Code = Code::error("LIB0012");
/// The `fanout_length` fanouts of a Liberty `wire_load` group do not increase (error).
pub const LIB0013: Code = Code::error("LIB0013");
/// A Liberty `default_wire_load_mode` that is not `top`, `segmented` or `enclosed` (error).
pub const LIB0014: Code = Code::error("LIB0014");

/// SDC syntax error: an unclosed brace, quote or bracket.
pub const SDC0001: Code = Code::error("SDC0001");
/// An SDC command or option the reader does not support (error).
pub const SDC0002: Code = Code::error("SDC0002");
/// An SDC command or option the reader ignores (note, folded per construct).
pub const SDC0003: Code = Code::note("SDC0003");
/// An SDC command that is not known (error).
pub const SDC0004: Code = Code::error("SDC0004");
/// An SDC value of the wrong type or range.
pub const SDC0005: Code = Code::error("SDC0005");
/// An unknown option of a known command (error).
pub const SDC0006: Code = Code::error("SDC0006");
/// A variable that is not defined.
pub const SDC0007: Code = Code::error("SDC0007");
/// An `expr` that is not numeric, divides by zero or is not finite.
pub const SDC0008: Code = Code::error("SDC0008");
/// SDC nesting, list or expansion limit exceeded.
pub const SDC0009: Code = Code::error("SDC0009");
/// A required SDC argument or option is missing.
pub const SDC0010: Code = Code::error("SDC0010");
/// Two SDC options that exclude each other.
pub const SDC0011: Code = Code::error("SDC0011");
/// An unknown `sdc_version` (warning).
pub const SDC0012: Code = Code::warning("SDC0012");
/// A bracket command that is not an object query or `expr`.
pub const SDC0013: Code = Code::error("SDC0013");
/// An extra or unexpected SDC argument.
pub const SDC0014: Code = Code::error("SDC0014");
/// A command the reader skips although skipping it can make timing optimistic (warning).
pub const SDC0015: Code = Code::warning("SDC0015");
/// An object that cannot be resolved relative to the current instance (error).
pub const SDC0016: Code = Code::error("SDC0016");
/// A name that depends on a hierarchy separator the model cannot hold (error).
pub const SDC0017: Code = Code::error("SDC0017");
/// The size of a collection that is not known when the file is read (error).
pub const SDC0018: Code = Code::error("SDC0018");
/// A `set_driving_cell` library cell that the loaded libraries do not have (warning).
pub const SDC0019: Code = Code::warning("SDC0019");
/// A `set_case_analysis` value that is not 0 or 1.
pub const SDC0020: Code = Code::error("SDC0020");
/// `-reference_pin` of an I/O delay together with a latency inclusion flag (error).
pub const SDC0021: Code = Code::error("SDC0021");
/// An SDC option written as the start of its name, read as the whole option (note).
pub const SDC0022: Code = Code::note("SDC0022");
/// An SDC flag given more than once, read as given once (note).
pub const SDC0023: Code = Code::note("SDC0023");
/// An SDC command that the flow leaves out (warning).
pub const SDC0024: Code = Code::warning("SDC0024");
/// A skip of the flow whose line is not the start of a command (error).
pub const SDC0025: Code = Code::error("SDC0025");
/// An option of a command that starts the names of several options (error).
pub const SDC0026: Code = Code::error("SDC0026");
/// A skip of the flow that names a file that is not read (error).
pub const SDC0027: Code = Code::error("SDC0027");

/// Verilog syntax error.
pub const VLG0001: Code = Code::error("VLG0001");
/// A Verilog construct the reader rejects (error).
pub const VLG0002: Code = Code::error("VLG0002");
/// A Verilog construct the reader ignores (note, folded per construct).
pub const VLG0003: Code = Code::note("VLG0003");
/// An undefined macro or unknown directive in Verilog (error).
pub const VLG0004: Code = Code::error("VLG0004");
/// A Verilog number or range value that is not valid or out of range.
pub const VLG0005: Code = Code::error("VLG0005");
/// A Verilog limit exceeded (nesting depth, bit count, or rows and assign bits of the design).
pub const VLG0006: Code = Code::error("VLG0006");

/// A Verilog instance whose master is neither a module nor a library cell.
pub const VLG0101: Code = Code::error("VLG0101");
/// A Verilog connection to a pin the master does not have, or too many ordered connections.
pub const VLG0102: Code = Code::error("VLG0102");
/// A Verilog identifier or port that is not declared.
pub const VLG0103: Code = Code::error("VLG0103");
/// A Verilog connection or `assign` whose width differs from its other side.
pub const VLG0104: Code = Code::error("VLG0104");
/// A Verilog ordered connection to a library cell.
pub const VLG0105: Code = Code::error("VLG0105");
/// The top module is missing or ambiguous.
pub const VLG0106: Code = Code::error("VLG0106");
/// A name declared twice.
pub const VLG0107: Code = Code::error("VLG0107");
/// A module that instantiates itself, directly or not.
pub const VLG0108: Code = Code::error("VLG0108");
/// The design already has a netlist.
pub const VLG0109: Code = Code::error("VLG0109");
/// An `assign` whose left side is not a net.
pub const VLG0110: Code = Code::error("VLG0110");
/// The design has no library set.
pub const VLG0111: Code = Code::error("VLG0111");
/// An implicit net (note, folded per module).
pub const VLG0112: Code = Code::note("VLG0112");
/// Net names joined by `assign` (note, folded per module).
pub const VLG0113: Code = Code::note("VLG0113");
/// An `x` or `z` constant left unconnected (note, folded per module).
pub const VLG0114: Code = Code::note("VLG0114");
/// A Verilog select that is out of range, against the declared direction, or on a scalar.
pub const VLG0115: Code = Code::error("VLG0115");
/// A stub module replaced by a library cell (note).
pub const VLG0116: Code = Code::note("VLG0116");
/// A module with the name of a library cell.
pub const VLG0117: Code = Code::error("VLG0117");
/// A net, port or instance connection that uses a reserved net name.
pub const VLG0118: Code = Code::error("VLG0118");
/// A net tied to both 0 and 1.
pub const VLG0119: Code = Code::error("VLG0119");
/// A pin connected twice in one instance.
pub const VLG0120: Code = Code::error("VLG0120");
/// An internal error of the Verilog loader (a bug).
pub const VLG0121: Code = Code::error("VLG0121");
/// A design with no top module, which the Verilog writer needs.
pub const VLG0201: Code = Code::error("VLG0201");
/// A name that cannot be written as a Verilog identifier.
pub const VLG0202: Code = Code::error("VLG0202");
/// The rows of a port are not in the order of one range.
pub const VLG0203: Code = Code::error("VLG0203");
/// An instance of a cell that is not in the library set, or no library set is loaded.
pub const VLG0204: Code = Code::error("VLG0204");
/// The rows of one port name have different directions.
pub const VLG0205: Code = Code::error("VLG0205");
/// A port name is used by a scalar and by another row.
pub const VLG0206: Code = Code::error("VLG0206");
/// A constant net whose value is not the one its name says.
pub const VLG0207: Code = Code::error("VLG0207");
/// A connection to a net that is not a live net of the module.
pub const VLG0208: Code = Code::error("VLG0208");

/// A name the SPEF writer cannot write (empty, control or non-ASCII character, trailing backslash).
pub const SPF0001: Code = Code::error("SPF0001");
/// A value the SPEF writer cannot write because it is not finite.
pub const SPF0002: Code = Code::error("SPF0002");
/// Two nets given to the SPEF writer have the same name.
pub const SPF0003: Code = Code::error("SPF0003");
/// A capacitor or resistor node of a net that is not a connection of the net.
pub const SPF0004: Code = Code::error("SPF0004");
/// A pin whose SPEF text equals that of an internal node of its net.
pub const SPF0005: Code = Code::error("SPF0005");
/// A value outside the range the SPEF writer writes.
pub const SPF0006: Code = Code::error("SPF0006");

/// A layer map file that is not a readable technology file, or has a bad `layer_map` string or unit.
pub const GDS0001: Code = Code::error("GDS0001");
/// An element of the layer map file that the reader does not know.
pub const GDS0002: Code = Code::error("GDS0002");
/// Elements of the layer map file that the reader ignores (note, folded).
pub const GDS0003: Code = Code::note("GDS0003");
/// A layer and purpose the design uses that the layer map does not map.
pub const GDS0004: Code = Code::error("GDS0004");
/// A cell master without a structure in the cell stream files.
pub const GDS0005: Code = Code::error("GDS0005");
/// A cell stream file that is not a valid stream.
pub const GDS0006: Code = Code::error("GDS0006");
/// Database units of a layer map or a cell stream file that differ from the design.
pub const GDS0007: Code = Code::error("GDS0007");
/// A design that cannot be written as a stream: not flat, or an unplaced instance.
pub const GDS0008: Code = Code::error("GDS0008");
/// A coordinate that does not fit a stream coordinate.
pub const GDS0009: Code = Code::error("GDS0009");
/// A structure name defined twice in the output.
pub const GDS0010: Code = Code::error("GDS0010");
/// I/O pins without a layer or a place, which are not written (note, folded).
pub const GDS0011: Code = Code::note("GDS0011");
/// A via without rectangles used by the routing.
pub const GDS0012: Code = Code::error("GDS0012");
/// A name a stream cannot hold.
pub const GDS0013: Code = Code::error("GDS0013");

/// A line of a route guide file that fits no form of the format.
pub const GDE0001: Code = Code::error("GDE0001");
/// A rectangle of a route guide file with bad corners.
pub const GDE0002: Code = Code::error("GDE0002");
/// A net with two guides in one route guide file.
pub const GDE0003: Code = Code::error("GDE0003");

/// A line of an ISPD 2008 global routing problem file that fits no form of the format.
pub const IGR0001: Code = Code::error("IGR0001");
/// A value of an ISPD 2008 problem file that the format cannot hold.
pub const IGR0002: Code = Code::error("IGR0002");
/// A capacity adjustment that does not join two adjacent tiles of one layer.
pub const IGR0003: Code = Code::error("IGR0003");
/// A net name used twice in an ISPD 2008 problem file.
pub const IGR0004: Code = Code::error("IGR0004");
/// An ISPD 2008 problem file without the capacity adjustment count.
pub const IGR0005: Code = Code::note("IGR0005");
/// Nets of an ISPD 2008 problem file that are wider than the minimum width of a layer.
pub const IGR0006: Code = Code::note("IGR0006");
/// A line of an ISPD 2008 route file that fits no form of the format.
pub const IGR0101: Code = Code::error("IGR0101");
/// A segment of an ISPD 2008 route that is not a straight line.
pub const IGR0102: Code = Code::error("IGR0102");
/// A segment of an ISPD 2008 route on layer 0.
pub const IGR0104: Code = Code::error("IGR0104");
/// An ISPD 2008 route net whose segment count does not match its segments.
pub const IGR0103: Code = Code::note("IGR0103");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: IGR0001,
        summary: "ISPD 2008 problem syntax error",
        explanation: "A line of an ISPD 2008 global routing problem file fits no form of the format (`grid`, the five per-layer lines, the origin and tile size, `num net`, net headers, pins, the adjustment count and the adjustments), or the file ends before the lines that a count announces, or a line where a capacity adjustment count is due fits no count. The location is the line, or the end of the file. Severity: error.",
    },
    CodeInfo {
        code: IGR0002,
        summary: "ISPD 2008 problem value out of range",
        explanation: "A value of an ISPD 2008 problem file cannot be held: a grid beyond 65535 tiles per axis or with none, no layers or more than 255, a per-layer line with another count than the layers, a tile without width or height, a region beyond 2^31 database units, a pin on a layer the file does not have, or a pin outside the routing region. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: IGR0003,
        summary: "ISPD 2008 capacity adjustment between tiles that are not adjacent",
        explanation: "A capacity adjustment of an ISPD 2008 problem file does not name two tiles of the grid that are adjacent on one layer. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: IGR0004,
        summary: "ISPD 2008 net name used twice",
        explanation: "Two nets of an ISPD 2008 problem file have the same name. The route output names its nets, so the file would not say which one a route belongs to. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: IGR0005,
        summary: "ISPD 2008 problem without capacity adjustments",
        explanation: "An ISPD 2008 problem file ends after its nets with no capacity adjustment count. The evaluation script accepts such a file; the reader takes it as a problem with no adjustments. Severity: note.",
    },
    CodeInfo {
        code: IGR0006,
        summary: "ISPD 2008 nets wider than the layer minimum",
        explanation: "Some nets of an ISPD 2008 problem file have a minimum width above the minimum width of a layer. The evaluation script charges each edge of such a net its own width plus the layer spacing, so a model that charges the layer width under-counts them. The message gives the count and the first net. Severity: note.",
    },
    CodeInfo {
        code: IGR0101,
        summary: "ISPD 2008 route syntax error",
        explanation: "A line of an ISPD 2008 route file fits no form of the format (`name id [segments]`, `(x,y,layer)-(x,y,layer)`, `!`), or the file ends inside a net. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: IGR0102,
        summary: "ISPD 2008 route segment is not a straight line",
        explanation: "A segment of an ISPD 2008 route is diagonal or has length zero. A segment runs along x, along y or between layers. The reader gives it with the line; the writer refuses it before writing it. Severity: error.",
    },
    CodeInfo {
        code: IGR0103,
        summary: "ISPD 2008 route segment count differs from the segments",
        explanation: "A net of an ISPD 2008 route file announces a number of segments that differs from the segment lines before its `!`. The count is optional in the format and the evaluation script ignores it unless verbose; the reader takes the segments that are there. The location is the net line. Severity: note.",
    },
    CodeInfo {
        code: IGR0104,
        summary: "ISPD 2008 route segment on layer 0",
        explanation: "A segment of an ISPD 2008 route names layer 0; layers count from 1. The reader gives it with the line; the writer refuses it before writing it. Severity: error.",
    },
    CodeInfo {
        code: GDE0001,
        summary: "route guide syntax error",
        explanation: "A line of a route guide file fits no form of the format: a net name alone on a line, `(`, `x1 y1 x2 y2 layer`, `)`. Or the file ends inside a net. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: GDE0002,
        summary: "route guide rectangle with bad corners",
        explanation: "A rectangle of a route guide file has a coordinate beyond 32 bits, or its second corner is not above and to the right of the first. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: GDE0003,
        summary: "net with two route guides",
        explanation: "A net name appears twice in a route guide file, so the file does not say which guide it has. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: BKS0001,
        summary: "Bookshelf syntax error",
        explanation: "A Bookshelf file breaks the line syntax: a missing or wrong header, a \
                      line with too few or too many fields, a missing `:`, a `CoreRow` that \
                      is not closed, or a byte that is not text. The location is the byte \
                      range of the problem. Severity: error.",
    },
    CodeInfo {
        code: BKS0002,
        summary: "Bookshelf construct not supported",
        explanation: "The Bookshelf input uses a construct that the reader cannot represent \
                      without losing meaning: a `.shapes` file, a `Vertical` row or a net \
                      without a name. The message names the construct. Severity: error.",
    },
    CodeInfo {
        code: BKS0003,
        summary: "Bookshelf construct ignored",
        explanation: "The Bookshelf input uses a construct that the reader skips because the \
                      design does not store it, such as net weights or the routing grid. The note \
                      says what is lost. One note per construct and file kind, with a count. The \
                      reader coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: BKS0004,
        summary: "unknown Bookshelf keyword",
        explanation: "The Bookshelf input has a keyword that is not in the Limbo grammar \
                      inventory. The reader skips it. One warning per keyword and file kind, with \
                      a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: BKS0005,
        summary: "Bookshelf value of the wrong type or range",
        explanation: "A Bookshelf value is not a finite number where a number is required, a \
                      count or size is negative or not an integer, or a pin direction or \
                      orientation is not one the format knows. The message names the field. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0006,
        summary: "declared Bookshelf count differs",
        explanation: "A count in the file (`NumNodes`, `NumTerminals`, `NumNets`, `NumPins`, \
                      `NumRows` or a `NetDegree`) differs from the number of items the file \
                      lists. The reader keeps what it read. Severity: warning.",
    },
    CodeInfo {
        code: BKS0007,
        summary: "Bookshelf file kind given twice",
        explanation: "The `.aux` file lists two files of the same kind, such as two `.nodes` \
                      files. Keep one. Severity: error.",
    },
    CodeInfo {
        code: BKS0101,
        summary: "Bookshelf node not in .nodes",
        explanation: "A `.nets` or `.pl` line names a node that `.nodes` does not \
                      list. The message names the net or the file and the node. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0102,
        summary: "Bookshelf node without a position",
        explanation: "A node of `.nodes` has no line in `.pl`, so it has no position. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0103,
        summary: "Bookshelf net name used twice",
        explanation: "Two nets have the same name. A node name used twice is BKS0111. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0104,
        summary: "Bookshelf node placed twice",
        explanation: "The `.pl` file gives the same node twice. Severity: error.",
    },
    CodeInfo {
        code: BKS0105,
        summary: "Bookshelf rows differ",
        explanation: "The rows of the `.scl` file do not all have the same height and \
                      site width, so one placement site cannot describe them. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0106,
        summary: "design already has a netlist or a library set",
        explanation: "The Bookshelf loader needs an empty design: no modules, \
                      instances or top module, and no library set. Severity: error.",
    },
    CodeInfo {
        code: BKS0107,
        summary: "Bookshelf rows read as orientation N",
        explanation: "The reader ignores `Siteorient`, so every row is stored with orientation \
                      `N`. The reader says so once per load. Severity: warning.",
    },
    CodeInfo {
        code: BKS0108,
        summary: "Bookshelf pin without offset",
        explanation: "A net pin has no offset and sits at the node centre. One note \
                      per load, with the count. Severity: note.",
    },
    CodeInfo {
        code: BKS0109,
        summary: "Bookshelf length is not whole DBU or out of range",
        explanation: "A position, row coordinate or row size has a problem at the \
                      library scale. Not a whole number of database units: the message \
                      names the value, `lib.synthetic.scale` and the smallest multiple of \
                      it that makes the value exact, or says that none up to 1000000 \
                      does; set the knob to that scale. Too large for a 32-bit \
                      coordinate, or rows that reach beyond the DBU range of the \
                      database: the message names the value and the scale; lower \
                      `lib.synthetic.scale` or shrink the design. Severity: error.",
    },
    CodeInfo {
        code: BKS0110,
        summary: "Bookshelf node with too many pins",
        explanation: "A node has more than 65535 pins on the nets, which is more than a \
                      library master can number. Severity: error.",
    },
    CodeInfo {
        code: BKS0111,
        summary: "Bookshelf node name listed twice",
        explanation: "The `.nodes` file lists the same node name twice, so a net pin cannot \
                      name one node. Severity: error.",
    },
    CodeInfo {
        code: BKS0112,
        summary: "too many Bookshelf masters",
        explanation: "The design has more than 4294967295 distinct masters, which is more \
                      than a `u32` numbers. Severity: error.",
    },
    CodeInfo {
        code: BKS0113,
        summary: "Bookshelf fixed nodes not inside the die",
        explanation: "The die is the bounding box of the rows. Fixed nodes that do not \
                      lie fully inside it are counted in one note; the die does not \
                      grow to hold them. Severity: note.",
    },
    CodeInfo {
        code: BKS0114,
        summary: "Bookshelf masters and library set do not match",
        explanation: "The masters or the library set do not belong to the design: a \
                      master has no library cell `m<k>`, a cell has other pins or \
                      another size than the master, the library site is not `core` or \
                      differs from the rows, or the masters were made from another design \
                      (for example one that repeats a node name). Severity: error.",
    },
    CodeInfo {
        code: BKS0115,
        summary: "no rows: the placement site defaults to 1 by 1 and the design has no die",
        explanation: "The `.scl` file has no rows, so the design has no die and the \
                      synthetic library uses a placement site of 1 by 1 Bookshelf units. \
                      Severity: note.",
    },
    CodeInfo {
        code: BKS0116,
        summary: "Bookshelf design count does not fit 32 bits",
        explanation: "The design has more nodes, nets, net pins, terminals or rows than \
                      4294967295, which the database cannot number. The message names the \
                      count. Severity: error.",
    },
    CodeInfo {
        code: BKS0117,
        summary: "nodes path has no file stem",
        explanation: "The top module is named after the file stem of the `.nodes` path, and the \
                      path has none, such as `..` or an empty path. Give a path that ends in a \
                      file name. Severity: error.",
    },
    CodeInfo {
        code: BKS0119,
        summary: "spacing of a one-site row not kept",
        explanation: "A row of one site has a `Sitespacing` other than its `Sitewidth`. A single site has no spacing, so the database stores none and the row is one site width long. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: BKS0118,
        summary: "too many Bookshelf errors",
        explanation: "A Bookshelf file has more than 100 errors, so the reader stopped reading. \
                      The error has no location. Fix the errors above and read again. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0201,
        summary: "database units per micron not exact in decimal",
        explanation: "The writer prints every length as an exact decimal in microns. That \
                      needs a number of database units per micron with no prime factor \
                      other than 2 and 5. Severity: error.",
    },
    CodeInfo {
        code: BKS0202,
        summary: "master pin without shapes",
        explanation: "A pin on a net has no shapes in its library master, so the writer \
                      cannot give it an offset from the cell centre. Severity: error.",
    },
    CodeInfo {
        code: BKS0203,
        summary: "output path in another directory than the .aux file",
        explanation: "The `.aux` file lists base names, so the `.nodes`, `.nets`, `.pl` and \
                      `.scl` files must sit in its directory. Severity: error.",
    },
    CodeInfo {
        code: BKS0204,
        summary: "design is not flat",
        explanation: "The writer needs one module with no ports, the top module, and \
                      instances of library cells in it. Severity: error.",
    },
    CodeInfo {
        code: BKS0205,
        summary: "pin on a constant net needs a tie cell",
        explanation: "A net tied to a constant has live pins. Bookshelf has no logic \
                      constants, so the net needs a tie cell first. Severity: error.",
    },
    CodeInfo {
        code: BKS0206,
        summary: "unplaced instances written as placed",
        explanation: "Bookshelf has no unplaced status, so the writer gives an unplaced \
                      instance its stored position and a reader takes it as placed. One \
                      note counts them. Severity: note.",
    },
    CodeInfo {
        code: BKS0207,
        summary: "fixed node kind with a status that is not fixed",
        explanation: "An instance of a `Block` or `Cover` master becomes a `terminal` or \
                      `terminal_NI` node, which is fixed, but the instance is not fixed. \
                      Fix it or change its master. Severity: error.",
    },
    CodeInfo {
        code: BKS0208,
        summary: "design has no library set",
        explanation: "The writer reads sizes, pin offsets and sites from the library set, \
                      and the design has none. Severity: error.",
    },
    CodeInfo {
        code: BKS0209,
        summary: "row cannot be written",
        explanation: "A row is vertical, has a negative step or a step in y, or uses a \
                      site that the library set does not have. Bookshelf rows are \
                      horizontal. Severity: error.",
    },
    CodeInfo {
        code: BKS0210,
        summary: "pin is not on its master",
        explanation: "A net connects a pin name that is not a pin of the instance's \
                      library master, so the pin has no direction or offset. \
                      Severity: error.",
    },
    CodeInfo {
        code: BKS0211,
        summary: "name cannot be written in Bookshelf",
        explanation: "An instance or net name is empty or has white space, a control \
                      character, `#` or `:`, so a Bookshelf file cannot hold it. Severity: error.",
    },
    CodeInfo {
        code: BKS0212,
        summary: "row orientation or pin direction written as the nearest Bookshelf form",
        explanation: "The design has rows with an orientation other than N, or pins with \
                      the direction internal. A Bookshelf file has no row orientation, so \
                      the writer writes `Siteorient : 1`, and no internal pin direction, \
                      so it writes `B`. One note per write, with the counts. Severity: \
                      note.",
    },
    CodeInfo {
        code: DEF0001,
        summary: "DEF syntax error",
        explanation: "The DEF text breaks the syntax: an unclosed string, a statement without \
                      its `;`, a section without its `END`, or a token where a statement or \
                      item must start. The location is the byte range of the problem. \
                      Severity: error.",
    },
    CodeInfo {
        code: DEF0002,
        summary: "DEF construct not supported",
        explanation: "The DEF file uses a construct of the published references that the reader \
                      cannot represent without losing connectivity or placement, such as a polygon \
                      die area, a polygon pin shape or a blockage that moves with a \
                      component. The message names the construct and its context. Rewrite the \
                      construct in a supported form. Severity: error.",
    },
    CodeInfo {
        code: DEF0003,
        summary: "DEF construct ignored",
        explanation: "The DEF file uses a construct of the published references that the reader \
                      skips because the design database does not store it, such as routes. The \
                      note says what is lost. One note per construct and context, with a count. \
                      The reader coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: DEF0004,
        summary: "unknown DEF construct",
        explanation: "The DEF file uses a keyword that is in none of the supported DEF versions \
                      (5.7, 5.8 and 6.0). The reader skips it. One warning per construct and \
                      context, with a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: DEF0005,
        summary: "DEF value of the wrong type, arity or range",
        explanation: "A DEF statement has a value that is not of the required type, such as a \
                      coordinate that is not an integer or does not fit 32 bits, or has too \
                      few or too many values. The message names the statement. Severity: \
                      error.",
    },
    CodeInfo {
        code: DEF0006,
        summary: "DEF units cannot be converted exactly",
        explanation: "The DEF database units per micron are not a divisor of the library database \
                      units per micron, so a DEF coordinate would not convert to a whole number of \
                      library units. Export the DEF with units that divide the library units. \
                      Severity: error.",
    },
    CodeInfo {
        code: DEF0007,
        summary: "DEF section count differs from its items",
        explanation: "A section such as `COMPONENTS 12 ;` declares a count that differs from \
                      the number of items in the section. The reader uses the items it read \
                      and never allocates from the declared count. Severity: warning.",
    },
    CodeInfo {
        code: DEF0008,
        summary: "DEF construct not defined for the declared version",
        explanation: "The DEF file declares a `VERSION` and uses a construct that this \
                      version does not define: one that a later version adds, or one that \
                      6.0 removes. The reader reads or skips the construct as usual. One \
                      warning per construct and context, with a count. Severity: warning.",
    },
    CodeInfo {
        code: DEF0009,
        summary: "DEF file without VERSION",
        explanation: "The DEF file has no `VERSION` statement. The published reference gives no \
                      default version, so the reader makes no version checks. Add `VERSION 5.8 ;` \
                      or the version the writer used. Severity: warning.",
    },
    CodeInfo {
        code: DEF0010,
        summary: "DEF file without UNITS",
        explanation: "The DEF file has no `UNITS DISTANCE MICRONS` statement. The published \
                      reference gives no default, so the reader cannot scale coordinates. Add the \
                      statement. Severity: error.",
    },
    CodeInfo {
        code: DEF0011,
        summary: "DEF version not checked",
        explanation: "The `VERSION` statement names a version other than 5.7, 5.8 and 6.0. \
                      The reader reads the file and makes no version checks. Severity: \
                      warning.",
    },
    CodeInfo {
        code: DEF0012,
        summary: "DEF statement given twice",
        explanation: "A statement, a section or an option that may appear once, such as \
                      `UNITS`, `DIEAREA`, `COMPONENTS` or a pin's `NET`, appears a second \
                      time. The message names it. Severity: error.",
    },
    CodeInfo {
        code: DEF0013,
        summary: "DEF published default used",
        explanation: "The DEF file leaves out a statement or option that has a published \
                      default, such as `DIVIDERCHAR`, `BUSBITCHARS`, the `DO` of a `ROW` or \
                      the `TYPE` of a region, and the reader uses the default. The note \
                      names the default and the page that gives it. One note per construct, \
                      with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0014,
        summary: "unplaced DEF 6.0 pin keeps only the size of its shape",
        explanation: "In DEF 6.0 the shape of a pin is absolute. A pin with no placement status has no location, so the reader stores the shape moved to the origin and keeps only its size. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0015,
        summary: "DEF route path not horizontal or vertical",
        explanation: "A path of `NETS` or `SPECIALNETS` wiring goes from one point to the next along neither axis, such as a 45-degree special wire. The database holds horizontal and vertical paths only. The message gives the point. Severity: error.",
    },
    CodeInfo {
        code: DEF0016,
        summary: "DEF route path of zero length",
        explanation: "A path has zero length, which the reference forbids (LEF/DEF 6.0, Defining Routing Points): a point repeats the point before it (after a point, a `RECT`, a `WIDTH` or a `VIRTUAL` point), a `VIRTUAL` point repeats the last point, or a path has one point and nothing else. A point after a via may repeat the via point to give an extension. The span is the point. Severity: error.",
    },
    CodeInfo {
        code: DEF0101,
        summary: "DEF component master not in the library set",
        explanation: "A `COMPONENTS` entry names a master that is not a cell of the design's \
                      library set, so the instance cannot be made. The message names the component \
                      and the master. Load the library that has the cell. Severity: error.",
    },
    CodeInfo {
        code: DEF0102,
        summary: "DEF component not in the netlist",
        explanation: "The DEF file is loaded into a design with a netlist and a `COMPONENTS` entry names no instance of the top module. A component of a physical-only master (a spacer, well tap, antenna or end cap cell, or a master without signal pins) is added instead, see DEF0122. The message names the component. Severity: error.",
    },
    CodeInfo {
        code: DEF0103,
        summary: "DEF component master differs from the netlist",
        explanation: "A `COMPONENTS` entry names a master other than the master of the netlist instance of the same name. The message names both. Severity: error.",
    },
    CodeInfo {
        code: DEF0104,
        summary: "DEF net differs from the netlist",
        explanation: "In annotate mode (the design has a netlist) a net of the DEF file has a different set of connections than the net of the same name in the netlist, the netlist has no such net, or the file has `NETS` and lacks a net of the netlist that has connections. The payload has the net, a `kind` (`differs`, `netlist_lacks` or `file_lacks`) and the connections only in the file and only in the netlist. One diagnostic per net. `USE POWER` and `USE GROUND` are not compared with the constants of the netlist. Netlist constant nets and nets without connections are not required in `NETS`. Severity: error.",
    },
    CodeInfo {
        code: DEF0105,
        summary: "DEF pin not on the master",
        explanation: "A net connection `( comp pin )` names a pin that the master of the component does not have. The message names the component, the master and the pin. Severity: error.",
    },
    CodeInfo {
        code: DEF0106,
        summary: "DEF without DIEAREA",
        explanation: "The DEF file is loaded into a design without a floorplan and has no \
                      `DIEAREA` statement. Add the statement. Severity: error.",
    },
    CodeInfo {
        code: DEF0107,
        summary: "DEF without ROW",
        explanation: "The DEF file is loaded into a design without a floorplan and has no `ROW` \
                      statement. Add the rows. Severity: error.",
    },
    CodeInfo {
        code: DEF0108,
        summary: "DEF row site not in the library set",
        explanation: "A `ROW` names a site that the library set does not have. Load the technology \
                      that defines the site. Severity: error.",
    },
    CodeInfo {
        code: DEF0109,
        summary: "DEF layer not in the library set",
        explanation: "A `TRACKS`, `PINS` or `BLOCKAGES` entry names a layer that the library set \
                      does not have. Load the technology that defines the layer. Severity: error.",
    },
    CodeInfo {
        code: DEF0110,
        summary: "DEF pin without DIRECTION",
        explanation: "The DEF file builds the netlist and a `PINS` entry has no `+ DIRECTION`, so the port has no direction. Severity: error.",
    },
    CodeInfo {
        code: DEF0111,
        summary: "DEF leaves instances unplaced",
        explanation: "The caller requires every instance to be placed and some are not: they are `UNPLACED` in `COMPONENTS` or missing from it. The message gives the count and the first name. Severity: error.",
    },
    CodeInfo {
        code: DEF0112,
        summary: "Top port without a DEF pin",
        explanation: "A port of the top module has no `PINS` entry, so its I/O pin stays unplaced and has no shape. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0113,
        summary: "design without a library set",
        explanation: "A DEF file needs the library set of the design to check masters, sites and \
                      layers and to convert units. Load the libraries first. Severity: error.",
    },
    CodeInfo {
        code: DEF0114,
        summary: "DEF name used twice",
        explanation: "A name appears twice in one section, such as two components, nets, pins, regions, groups or rows of the same name. Severity: error.",
    },
    CodeInfo {
        code: DEF0115,
        summary: "DEF design name differs from the top module",
        explanation: "The `DESIGN` name of the file differs from the name of the top module of the design that the file annotates. Severity: error.",
    },
    CodeInfo {
        code: DEF0116,
        summary: "netlist is not flat",
        explanation: "The DEF file is loaded into a design with a netlist and the top module has an instance of a module. The loader annotates flat netlists only. The message names the first such instance. Severity: error.",
    },
    CodeInfo {
        code: DEF0117,
        summary: "netlist instance not in DEF",
        explanation: "In annotate mode an instance of the top module has no entry in `COMPONENTS` and keeps its placement status. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0118,
        summary: "DEF pin is not a top port",
        explanation: "In annotate mode a `PINS` entry names no port of the top module and is not a special or supply pin. A special or supply entry that names a top port is loaded as that port. Severity: error.",
    },
    CodeInfo {
        code: DEF0119,
        summary: "DEF group pattern matches nothing",
        explanation: "A group member that is a pattern with `*` or `%` matches no component of the file. `*` matches any run of characters, `%` matches one character, and `?` is a plain character. The group stays, empty or with its other members (LEF/DEF 5.8 p560). Severity: warning.",
    },
    CodeInfo {
        code: DEF0120,
        summary: "DEF COVER read as fixed",
        explanation: "A `COVER` status of a component or pin is stored as fixed, because the database has no separate cover status. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0121,
        summary: "design already has a floorplan",
        explanation: "The DEF file would set the die area, rows and I/O pins of a design that has \
                      a die area, a live row or a live I/O pin already. Load the DEF into a design \
                      without a floorplan. Severity: error.",
    },
    CodeInfo {
        code: DEF0122,
        summary: "physical-only component added",
        explanation: "A component that the netlist lacks has a master of class spacer, well tap, antenna or end cap, or a master without signal pins. It is added as an instance with unconnected pins, so that its placement is kept. One note per kind, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0123,
        summary: "DEF item skipped, the netlist has no such item",
        explanation: "In annotate mode the netlist has no port or net for a `PINS` entry with `+ SPECIAL`, `USE POWER` or `USE GROUND`, for a net that `SPECIALNETS` also declares, for a net with `USE POWER` or `USE GROUND` or only supply pins, or for a net that only ties pins to a netlist constant. The item is skipped. One note per section and reason, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0124,
        summary: "DEF power or ground net loaded as a plain net",
        explanation: "A net with `USE POWER` or `USE GROUND` is loaded as a plain net. It is not a logic constant. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0125,
        summary: "DEF names an undeclared object",
        explanation: "A net connection names a component that `COMPONENTS` does not declare, a `PIN` that `PINS` does not declare, a group names a region that `REGIONS` does not declare, or a group lists a component name that `COMPONENTS` does not declare. Severity: error.",
    },
    CodeInfo {
        code: DEF0126,
        summary: "DEF assignments conflict",
        explanation: "A pin is connected to two different nets, a `PIN` connection disagrees with the net of its `PINS` entry, or a component is a member of two groups. Severity: error.",
    },
    CodeInfo {
        code: DEF0127,
        summary: "DEF construct stored in the nearest database form",
        explanation: "A DEF construct is supported, and the database has a form that is close but not equal, such as a `FEEDTHRU` pin direction stored as `INOUT`, or a 6.0 `SOFT` density of a later phase that is dropped. The note says what changed. One note per construct, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0128,
        summary: "DEF pin disagrees with the netlist port",
        explanation: "In annotate mode a `PINS` entry that names a top port has a `DIRECTION` other than the direction of the port, or, when the file has no `NETS`, a `NET` other than the net of the port. Severity: error.",
    },
    CodeInfo {
        code: DEF0129,
        summary: "netlist net without connections not in DEF",
        explanation: "In annotate mode the file has `NETS` and lacks a net of the netlist that has no pin and no port. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0130,
        summary: "DEF unplaces a placed instance",
        explanation: "In annotate mode a component has no placement status or `UNPLACED` and the netlist instance is placed. The file wins and the instance is unplaced. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0131,
        summary: "netlist has two nets with the same name",
        explanation: "In annotate mode, with `NETS` in the file, the top module of the netlist has two live nets with the same name and bit, so the nets cannot be matched by name. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: DEF0132,
        summary: "DEF name keeps a divider other than `/`",
        explanation: "The file declares a `DIVIDERCHAR` other than `/`, and a component, pin or net name contains it. When the file builds the design, names are stored as written, so the stored name has the divider of the file, while the DEF writer always declares `/`. A file written from this design would read those names as flat names, or would split them at a different character. One note per construct, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0133,
        summary: "DEF group patterns need too much matching",
        explanation: "Matching the wildcard members (`*` or `%`) of the `GROUPS` section against \
                      the component names took more than 2^32 glob steps. A match costs one step \
                      per call, one per pass of the matching loop (a backtrack included) and one \
                      per pattern item left at the end. The load stops at the member that ran out. \
                      Name the components, or use fewer or simpler patterns. Severity: error.",
    },
    CodeInfo {
        code: DEF0134,
        summary: "DEF wiring on a layer the library set lacks",
        explanation: "A path, rectangle or `VIAS` shape names a layer that the design's library set does not have. The message names the layer. Severity: error.",
    },
    CodeInfo {
        code: DEF0135,
        summary: "DEF via not defined",
        explanation: "Wiring names a via that neither the `VIAS` section of the file nor the library set defines. The message names the via. Severity: error.",
    },
    CodeInfo {
        code: DEF0136,
        summary: "DEF via not on the layer of its path",
        explanation: "A via in a path has neither its bottom nor its top layer on the current layer of the path, so the layer after it is not known. The message names the via and the layer. Severity: error.",
    },
    CodeInfo {
        code: DEF0138,
        summary: "DEF wiring names an undefined non-default rule",
        explanation: "A net with wiring (`NONDEFAULTRULE`) or a path (`TAPERRULE`) names a rule that the `NONDEFAULTRULES` section does not define, so its wire widths are not known. The message names the rule. Severity: error.",
    },
    CodeInfo {
        code: DEF0142,
        summary: "DEF non-default rule without a width",
        explanation: "Wiring under a rule of the `NONDEFAULTRULES` section runs on a layer for which the rule has no `WIDTH`; the reference asks for a width on every routing layer. The message names the rule and the layer. Severity: error.",
    },
    CodeInfo {
        code: DEF0143,
        summary: "DEF net matched to a netlist net of another name",
        explanation: "In annotate mode a net of the file has no net of its name in the netlist, and exactly one netlist net has the same connections: the netlist names that net differently, for example a net that a Verilog `assign` joins to a port. The file net is matched to that net, and its wiring is loaded on it. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0139,
        summary: "DEF via definition that cannot be stored",
        explanation: "A `VIAS` entry has shapes on other than three layers, layers that are not a cut layer between two routing or masterslice layers, a name that is given twice or that a via of the library set has, or a value the database rejects. The message names the via. Severity: error.",
    },
    CodeInfo {
        code: DEF0140,
        summary: "DEF wiring the database rejects",
        explanation: "A wire, rectangle, via or gcell grid line breaks a rule of the route tables, such as a path of width 0 or a coordinate that does not fit 32 bits after scaling. The message names the rule, and the net for wiring. Severity: error.",
    },
    CodeInfo {
        code: DEF0137,
        summary: "DEF wiring has more vias than the file allows",
        explanation: "The vias of the wiring, `DO ... BY ...` arrays expanded, are more than 16 per byte of the file (at least 65536), so the design would grow without a bound set by the input. The message names the via that passes the limit. Severity: error.",
    },
    CodeInfo {
        code: DEF0201,
        summary: "design is not flat, cannot write DEF",
        explanation: "The DEF writer writes one flat top module whose instances are all library \
                      cells. The design has another live module or an instance of a module. The \
                      message names it. Flatten the design first. Severity: error.",
    },
    CodeInfo {
        code: DEF0202,
        summary: "design has no die area, cannot write DEF",
        explanation: "The DEF writer needs a die area for `DIEAREA`, and the design has none. Set \
                      the die area first. Severity: error.",
    },
    CodeInfo {
        code: DEF0203,
        summary: "name cannot be written to DEF",
        explanation: "A name that the writer must write is empty or has a character other than a \
                      printable ASCII character (white space, a control character and non-ASCII \
                      text are not), or contains `;`. No escape makes these safe in DEF. The \
                      message names the kind of object and the name. Rename the object. \
                      Severity: error.",
    },
    CodeInfo {
        code: DEF0204,
        summary: "DEF version cannot be written",
        explanation: "The writer writes DEF 5.8 and 6.0. It does not write 5.7 and older versions. Severity: error.",
    },
    CodeInfo {
        code: DEF0205,
        summary: "pin or port on a constant net needs a tie cell",
        explanation: "A live instance pin or a top port is connected to a net that is tied to a \
                      logic constant. DEF has no logic constants, and the writer does not make tie \
                      cells, so the connection cannot be written. The message names the net. \
                      Insert a tie cell for the constant first. A constant net without connections \
                      is not an error, see DEF0211. Severity: error.",
    },
    CodeInfo {
        code: DEF0206,
        summary: "database content that DEF cannot express",
        explanation: "The design holds something that DEF cannot say exactly: a region with no placement rule, a placed I/O pin without a layer shape, a row of several sites whose step is not along the row, a port without a net, a negative bus bit, a region without a rectangle or a pin shape that does not fit 32 bits. The writer stops instead of changing it. The message names the object. Severity: error.",
    },
    CodeInfo {
        code: DEF0207,
        summary: "design lacks a part DEF needs",
        explanation: "The design has no top module, or no library set (an empty library set has zero database units per micron), so there is nothing to write or no unit to write it in. Severity: error.",
    },
    CodeInfo {
        code: DEF0208,
        summary: "two objects share a name",
        explanation: "Two objects of one kind (rows, components, ports, nets, regions or groups) have the same name, so the DEF reader would reject the text. The message names the kind and the name. Severity: error.",
    },
    CodeInfo {
        code: DEF0210,
        summary: "database tables disagree",
        explanation: "The design is inconsistent: a layer or a site that the library set lacks, an instance in a group that is not live, a group that names a region that is not live, a row or track row with a count of 0, a port on a net that is not live, a routing blockage without a layer, a placement blockage with a layer, a blockage that is not partial and has a density, or a partial density outside 0 to 100. The message names the object. Severity: error.",
    },
    CodeInfo {
        code: DEF0141,
        summary: "wiring of a net the netlist lacks skipped",
        explanation: "In annotate mode the netlist has no net of a `SPECIALNETS` or `NETS` entry with wiring: an entry that annotate skips with `DEF0123`, such as a supply net or a net that ties pins to a constant. The wiring has no net and is not loaded. In build mode a special net is made. One note per section, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0217,
        summary: "wire width cannot be written in DEF 5.8",
        explanation: "A regular wire is not as wide as the default width of its layer. DEF 5.8 gives such a width only through a non-default rule, which the writer does not write; DEF 6.0 writes `WIDTH`. The message names the net. Write DEF 6.0. Severity: error.",
    },
    CodeInfo {
        code: DEF0218,
        summary: "route row DEF cannot carry",
        explanation: "A route row has no form in the requested DEF: a `NOSHIELD` status of regular wiring in DEF 6.0, which removes it, or a `NOSHIELD` status or a virtual connection of special wiring, which no version has. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: DEF0219,
        summary: "zero-length route path cannot be written",
        explanation: "A route path has the same two end points. DEF forbids a path of zero length (LEF/DEF 6.0, Defining Routing Points), so the writer stops instead of writing it. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: DEF0220,
        summary: "a supply net for the DEF writer is not a live net",
        explanation: "The caller of the DEF writer gives the supply nets to write in `SPECIALNETS` with their use and pins. One of them names a net that is not live in the design. The message gives its position in the list and the net number. Severity: error.",
    },
    CodeInfo {
        code: DEF0221,
        summary: "two supply nets for the DEF writer name one net",
        explanation: "The caller of the DEF writer gives the supply nets to write in `SPECIALNETS`. Two of them name the same net, so its use and pins would be written twice. The message gives the position of the second in the list and the net number. Severity: error.",
    },
    CodeInfo {
        code: DEF0222,
        summary: "two ring nets for the DEF writer have one name",
        explanation: "The caller of the DEF writer gives the ring nets of the I/O ring to write in `SPECIALNETS` with their component pins. Two of them have the same name, so one net would be written twice. The message gives the position of the second in the list and the name. Severity: error.",
    },
    CodeInfo {
        code: DEF0211,
        summary: "constant net without connections not written",
        explanation: "A net tied to a logic constant has no live pin and no port, so nothing connects to it and the writer leaves it out. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0212,
        summary: "bus declarations not written",
        explanation: "The design declares bus ranges. DEF has no bus declaration, so the writer writes the bits only, as `name[bit]`. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0215,
        summary: "DEF 6.0 pin keeps the absolute shape only",
        explanation: "In DEF 6.0 a placed pin is given by its absolute shape, with no point and no orientation. The pin has an orientation other than N or a shape that does not start at (0, 0), so the reader splits it differently: the absolute shape is kept, the point, the orientation and the relative shape are not. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0216,
        summary: "shape of an unplaced I/O pin not written in DEF 6.0",
        explanation: "In DEF 6.0 the shape of a pin is absolute, and an unplaced pin has no location, so the writer leaves its layer shape out. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: IO0001,
        summary: "input longer than u32::MAX bytes",
        explanation: "Spans store byte offsets as `u32`, so a reader cannot address an input \
                      longer than `u32::MAX` bytes. Split the input. Severity: error.",
    },
    CodeInfo {
        code: IO0002,
        summary: "file could not be read or written",
        explanation: "The operating system refused to read or write a file. The message names the \
                      path and the cause. Check the path and the permissions. Severity: error.",
    },
    CodeInfo {
        code: IO0003,
        summary: "reader coverage tally full",
        explanation: "A reader lists each distinct ignored or unknown construct once, with a \
                      count, up to a fixed cap per file. Constructs past the cap are not \
                      listed; this one warning counts their occurrences and keeps the \
                      location of the first. Remove the unknown constructs the earlier \
                      diagnostics name. Severity: warning.",
    },
    CodeInfo {
        code: LEF0001,
        summary: "LEF syntax error",
        explanation: "The LEF text breaks the syntax: an unclosed string, a missing `;`, a \
                      block opener in the wrong context or an `END` that does not match. The \
                      location is the byte range of the problem. Severity: error.",
    },
    CodeInfo {
        code: LEF0002,
        summary: "LEF construct not supported",
        explanation: "The LEF file uses a construct of the published reference that the reader \
                      cannot represent without losing meaning, such as a `PATH` or an iterated \
                      shape. The message names the construct and its context. Rewrite the shape \
                      with rectangles. Severity: error.",
    },
    CodeInfo {
        code: LEF0003,
        summary: "LEF construct ignored",
        explanation: "The LEF file uses a construct of the published reference that the reader \
                      skips because the compiled library does not store it. The note says what is \
                      lost. One note per construct and context, with a count. The reader coverage \
                      page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: LEF0004,
        summary: "unknown LEF construct",
        explanation: "The LEF file uses a keyword that is in none of the supported LEF versions \
                      (5.7, 5.8 and 6.0). The reader skips it. One warning per construct and \
                      context, with a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: LEF0005,
        summary: "LEF value of the wrong type or arity",
        explanation: "A LEF statement has a value that is not a number where a number is \
                      required, or has too few or too many values. The message names the \
                      statement. Severity: error.",
    },
    CodeInfo {
        code: LEF0006,
        summary: "LEF UNITS factor other than 1",
        explanation: "A `UNITS` statement in the LEF file gives a factor other than 1. The \
                      reader accepts only the factor 1 and takes the scale from \
                      `DATABASE MICRONS`. Severity: error.",
    },
    CodeInfo {
        code: LEF0007,
        summary: "LEF construct not defined for the declared version",
        explanation: "The LEF file declares a `VERSION` and uses a construct that this \
                      version does not define: one that a later version adds, or one that \
                      6.0 removes. The What's New documents of 5.8 and 6.0 list these \
                      changes. The reader reads or skips the construct as usual. One warning \
                      per construct and context, with a count. Severity: warning.",
    },
    CodeInfo {
        code: LEF0008,
        summary: "LEF file without VERSION",
        explanation: "The LEF file has no `VERSION` statement and uses constructs that only \
                      some versions define. The published reference gives no default \
                      version, so the reader checks none of them against a version. One note \
                      per file, with the count of such constructs. Severity: note.",
    },
    CodeInfo {
        code: LEF0009,
        summary: "LEF version not checked",
        explanation: "The `VERSION` statement names a version other than 5.7, 5.8 and 6.0, and \
                      the file uses constructs that only some versions define. The reader \
                      checks none of them against a version. One note per file, with the \
                      count of such constructs. Severity: note.",
    },
    CodeInfo {
        code: LEF0010,
        summary: "LEF 6.0 pin port rule ignored",
        explanation: "A LEF 6.0 file gives `SPACING` or `DESIGNRULEWIDTH` on a `LAYER` of a pin \
                      `PORT`. LEF 6.0 defines these rules for obstruction shapes only and \
                      ignores them on pin shapes, so the reader skips them. In a file of an \
                      earlier version, or without a version, the rule is an error \
                      (`LEF0002`). One note per construct, with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0011,
        summary: "LEF antenna rule takes the default oxide model",
        explanation: "A layer gives an antenna statement such as `ANTENNADIFFAREARATIO` before \
                      any `ANTENNAMODEL` statement of the layer. The LEF/DEF 6.0 reference \
                      (p340) gives `OXIDE1` as the default model of a new `LAYER` statement, \
                      and the reader stores the rule for `OXIDE1`. One note per construct, \
                      with a count. Severity: note.",
    },
    CodeInfo {
        code: LEF0012,
        summary: "LEF pin antenna statement takes the default oxide model",
        explanation: "A pin gives `ANTENNAGATEAREA` or an `ANTENNAMAX*CAR` statement before any \
                      `ANTENNAMODEL` statement of the pin. The LEF/DEF 6.0 reference (p66) \
                      gives `OXIDE1` as the default model of a new `PIN` statement, and the \
                      reader stores the value for `OXIDE1`. One note per construct, with a \
                      count. Severity: note.",
    },
    CodeInfo {
        code: LEF0013,
        summary: "LEF antenna PWL table not ascending",
        explanation: "A `PWL` antenna ratio or reduction table has a diffusion area that is not larger than the one before it. The LEF/DEF 6.0 reference requires the points in ascending order of the diffusion area; a repeated or falling value would make a limit undefined. The message names the statement. Severity: error.",
    },
    CodeInfo {
        code: LIB0001,
        summary: "Liberty syntax error",
        explanation: "The Liberty text breaks the syntax: an unclosed string, comment or \
                      group, or a missing `;`, `)` or `}`. The location is the byte range of \
                      the problem. Severity: error.",
    },
    CodeInfo {
        code: LIB0002,
        summary: "Liberty groups nested too deep",
        explanation: "Groups are nested deeper than the scanner accepts (`MAX_DEPTH`). \
                      Real libraries stay far below the limit. Severity: error.",
    },
    CodeInfo {
        code: LIB0003,
        summary: "Liberty number not finite",
        explanation: "A number in the Liberty file is too large for an `f64`, such as `1e999`, so \
                      it is not finite. Severity: error.",
    },
    CodeInfo {
        code: LIB0004,
        summary: "Liberty construct not supported",
        explanation: "The Liberty file uses a construct of the published reference that the \
                      reader cannot represent without losing meaning. The message names the \
                      construct and says why. Severity: error.",
    },
    CodeInfo {
        code: LIB0005,
        summary: "Liberty construct ignored",
        explanation: "The Liberty file uses a construct of the published reference that the reader \
                      skips because the compiled library does not store it. The note says what is \
                      lost. One note per construct and context, with a count. The reader coverage \
                      page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: LIB0006,
        summary: "unknown Liberty construct",
        explanation: "The Liberty file uses a name that is not in the published reference \
                      inventory. The reader skips it. One warning per construct and context, with \
                      a count. Check the spelling. Severity: warning.",
    },
    CodeInfo {
        code: LIB0007,
        summary: "Liberty value of the wrong type or arity",
        explanation: "A Liberty attribute has a value of the wrong type, or a group has the \
                      wrong number of arguments. The message names the statement. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0008,
        summary: "bad Liberty function expression",
        explanation: "A `function`, `three_state`, `clear` or similar expression cannot be \
                      parsed. The message gives the expression and the reason. Severity: \
                      error.",
    },
    CodeInfo {
        code: LIB0009,
        summary: "Liberty table values do not match its indexes",
        explanation: "The number of `values` in a table is not the product of its own index \
                      lengths. A table with indexes from its template is checked later, by the lib \
                      build. Severity: error.",
    },
    CodeInfo {
        code: LIB0010,
        summary: "Liberty physical library not supported",
        explanation: "The file starts with a physical library group, `phys_library` or \
                      `physical_library`, which holds layers, vias, design rules and macros \
                      instead of cells. The reader reads `library` groups only and rejects the \
                      file. Severity: error.",
    },
    CodeInfo {
        code: LIB0011,
        summary: "Liberty library without delay_model",
        explanation: "The `library` group has no `delay_model` attribute. The Liberty \
                      Reference Manual (R-2020.09, p24) gives `table_lookup` as the default, \
                      and the reader applies it. One note per library. Severity: note.",
    },
    CodeInfo {
        code: LIB0012,
        summary: "Liberty delay model is not table lookup",
        explanation: "The `delay_model` attribute names a model other than `table_lookup`, \
                      such as `generic_cmos`, `cmos2`, `piecewise_cmos`, `dcm` or `polynomial` (the list of \
                      User Guide Volume 1 R-2020.09, p27, Example 1). The \
                      delay data of these models (coefficients, intrinsic delays and \
                      resistances) has no representation in the compiled library, so the \
                      reader rejects the library instead of dropping it. Severity: error.",
    },
    CodeInfo {
        code: LIB0013,
        summary: "Liberty wire load fanouts are out of order",
        explanation: "The `fanout_length` statements of a `wire_load` group do not have strictly \
                      increasing fanouts: a fanout equals or is below the one before it. The \
                      table is read by fanout, with the `slope` beyond the last one, so an \
                      unordered table has no meaning. The lengths may fall as the fanout grows; \
                      only the fanouts must increase. The message names the group, the fanout \
                      and the one before it. Severity: error.",
    },
    CodeInfo {
        code: LIB0014,
        summary: "Liberty default_wire_load_mode is not a published value",
        explanation: "The `default_wire_load_mode` attribute has a value other than `top`, \
                      `segmented` or `enclosed`, the three values of the Liberty Reference \
                      Manual (R-2020.09, p17). The mode says how a wire load model is chosen \
                      for the nets of a hierarchy, so an unknown value has no meaning. The \
                      message names the value. Severity: error.",
    },
    CodeInfo {
        code: SDC0001,
        summary: "SDC syntax error",
        explanation: "The SDC text breaks the syntax: an unclosed brace, quote or bracket, \
                      text after a closing brace or quote, a file that is not valid UTF-8, or a \
                      backslash escape the reader does not support: `\\a`, `\\b`, `\\f`, `\\v`, \
                      `\\x`, `\\u`, `\\U` and octal escapes, which Tcl turns into other \
                      characters. The location is the byte range of the problem. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0002,
        summary: "SDC command or option not supported",
        explanation: "The SDC file uses a command or option that the reader knows and does \
                      not support, such as an object query, `list`, `expr`, `sizeof_collection` or `add_to_collection` used as a command, a `list` element with an unbalanced brace or a backslash, or an option \
                      whose result would make timing optimistic, or a variable with a namespace \
                      (`$::x`, `$ns::x`). The message names it. Severity: error.",
    },
    CodeInfo {
        code: SDC0003,
        summary: "SDC command or option ignored",
        explanation: "The SDC file uses a command or option the reader accepts and skips \
                      because it cannot make timing results optimistic: it does not change timing \
                      (`-quiet`, `-comment`), its gap only makes results pessimistic, or it is a \
                      limit that is not a timing check, such as a design rule, area or power \
                      limit. The note says which. A skipped command that can \
                      make results optimistic is `SDC0015`. One note per command or option, at \
                      its first use, with the number of uses in the message and in the payload \
                      `count`. Severity: note.",
    },
    CodeInfo {
        code: SDC0004,
        summary: "unknown SDC command",
        explanation: "The SDC file uses a command the reader does not know. An unknown \
                      command could change timing, so it is an error. Check the spelling. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0005,
        summary: "SDC value of the wrong type or range",
        explanation: "A value is not what the command or option needs: an object query where \
                      text fits, a hierarchy separator that is not one of the six SDC lists, an instance name for `current_instance` with a wildcard or an empty level, text mixed with queries in a `list`, a query used as a pattern, a query that is not `get_clocks` \
                      or that carries flags where clock names are needed, a name that is not \
                      text, or a number outside what the option takes (finite, sign, \
                      bounds, whole number, a list of the wrong shape or a unit that is not \
                      known). The message names the argument. Severity: error.",
    },
    CodeInfo {
        code: SDC0006,
        summary: "unknown option of a known command",
        explanation: "A command the reader knows has an option that it does not list, such as \
                      an unknown option of `create_clock` or of an object query such as \
                      `get_ports`. An option that several options start with is `SDC0026`. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0007,
        summary: "SDC variable not defined",
        explanation: "A `$name` or `${name}` names a variable that no earlier `set` defined. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0008,
        summary: "SDC expression is not a finite number",
        explanation: "An `expr` or the condition of an `if` has an operand that is not a plain \
                      decimal number (optional sign, digits with at most one `.`, an optional \
                      exponent, at most 64 bytes; `0x10`, `Inf`, a string or a word such as \
                      `yes` is refused, never compared as a string), an integer with a leading \
                      zero (Tcl reads it as octal), a division by zero, a division of two \
                      integers whose quotient is not whole (Tcl truncates; write `10.0/4`), a \
                      result that is not finite, such as `1e999`, or text after an operand. \
                      Only numbers, `$name` and `[command]` operands (in the braced condition \
                      of an `if`), unary `+ - !`, binary `+ - * /`, the comparisons \
                      `< <= > >= == !=`, `&&`, `||` and parentheses are accepted. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0009,
        summary: "SDC limit exceeded",
        explanation: "Brackets, braces or parentheses are nested deeper than the limit of \
                      64, a list has more than 1048576 \
                      elements, a file copies more than 64 MiB out of variables in total, or \
                      the sizes of collections need more than 67108864 pattern matching \
                      steps. Severity: error.",
    },
    CodeInfo {
        code: SDC0010,
        summary: "SDC required argument or option missing",
        explanation: "A command or option is missing something it requires, such as the \
                      pattern of `get_ports`, the value of `-clock`, a clock name list that \
                      is empty, the value of `set`, the separator of `set_hierarchy_separator` or `-hsc`, `-name` with `-add`, or the clock of an \
                      I/O delay. The message names it. Severity: \
                      error.",
    },
    CodeInfo {
        code: SDC0011,
        summary: "SDC options exclude each other",
        explanation: "Two options of one command, or an option and an argument, cannot be \
                      used together, such as `-cells` and `-data_pins` on `all_registers`. The \
                      message names both. Severity: error.",
    },
    CodeInfo {
        code: SDC0012,
        summary: "unknown SDC version",
        explanation: "`set sdc_version` names a version outside 1.1 to 2.2. The reader goes \
                      on as if the version were 2.2. Severity: warning.",
    },
    CodeInfo {
        code: SDC0013,
        summary: "bracket command not allowed in SDC",
        explanation: "A bracket holds something other than one object query (`get_ports`, \
                      `get_pins`, `get_cells`, `get_nets`, `get_clocks`, `all_inputs`, \
                      `all_outputs`, `all_registers`), `list`, `expr`, `sizeof_collection` or \
                      `add_to_collection`. Tcl commands such as `foreach`, \
                      `lindex` or `proc` are not supported. An empty bracket, or a bracket \
                      with more than one command, is an error too. Severity: error.",
    },
    CodeInfo {
        code: SDC0014,
        summary: "SDC unexpected argument",
        explanation: "A command or option has an argument it does not take, such as a pattern \
                      for `all_inputs`, a third word for `set`, a second instance for `current_instance`, or an option that is given twice. The \
                      message names it. Severity: error.",
    },
    CodeInfo {
        code: SDC0015,
        summary: "command not supported yet; timing may be optimistic",
        explanation: "The SDC file uses a command the reader skips, and skipping it can make \
                      timing results optimistic, because the command would add a constraint or \
                      change a model that the timing does not apply yet. The message says what \
                      is not applied or not done. One warning per command, at its first use, with the number \
                      of uses in the message and in the payload `count`. Severity: warning.",
    },
    CodeInfo {
        code: SDC0016,
        summary: "SDC object cannot be resolved relative to the current instance",
        explanation: "`current_instance` names an instance below the top, and an object in the \
                      file would be resolved relative to it, but the reader cannot express that \
                      for this object: a port or clock query, `all_inputs`, `all_outputs` or \
                      `all_registers`, `current_design`, a bare name whose kind is not known when it is read, a \
                      `-regexp`, `-nocase` or `-hierarchical` query, or a pattern that begins with \
                      the hierarchy separator. The constraint model holds no current instance, \
                      so the reader rewrites names of cells, pins and nets to start at the top \
                      and rejects the rest instead of reading them as top level objects. Use \
                      `current_instance` with no argument first, or write the full path. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0017,
        summary: "SDC name depends on a hierarchy separator the model cannot hold",
        explanation: "`set_hierarchy_separator` or `-hsc` made a character other than `/` the \
                      hierarchy separator, and a name or pattern cannot be rewritten to the \
                      model's form, which splits levels at `/`: it contains a `/`, which would \
                      then be part of a level name, or a backslash, which may escape the separator, or \
                      it is a `-regexp` pattern, or it is a bare name, port or clock name that \
                      contains the separator. The reader refuses it \
                      instead of guessing where the levels split. Write the name with the default \
                      separator. Severity: error.",
    },
    CodeInfo {
        code: SDC0018,
        summary: "size of a collection not known when the file is read",
        explanation: "`sizeof_collection` needs a number while the file is read, and the \
                      reader cannot give one: the collection holds cells, pins, nets, clocks \
                      or registers, or a `-regexp`, `-nocase` or `-hierarchical` query, or it \
                      is a `get_ports`, `all_inputs` or `all_outputs` query and the caller gave \
                      no list of the top module ports, or it holds a bare name, or two parts of the collection name the \
                      same port, so the size depends on how duplicates are counted. Write the \
                      condition without the size, or name each port once. Severity: error.",
    },
    CodeInfo {
        code: SDC0019,
        summary: "driving cell not found in the libraries the command names",
        explanation: "`set_driving_cell -lib_cell` names a library cell that no loaded library \
                      has, or that is not in the library `-library` names. The command is \
                      stored as written. It is a warning because only the timer uses a \
                      driving cell, and it gives `TIM0205` (error) when it resolves the \
                      command; flows that never time, such as synthesis, read the file \
                      unchanged. With no library loaded nothing is checked. The message names \
                      the file, the line and the cell. Correct the name, or use the library \
                      the file is written for. Severity: warning.",
    },
    CodeInfo {
        code: SDC0020,
        summary: "set_case_analysis value that is not 0 or 1",
        explanation: "`set_case_analysis` takes 0, 1, `rising` or `falling` in SDC 2.2. The \
                      reader stores a constant, so `rising`, `falling` and any other text are \
                      refused: an edge is not a constant, and dropping the command would time \
                      paths that the file makes false. The message names the value. Use 0 or \
                      1. Severity: error.",
    },
    CodeInfo {
        code: SDC0021,
        summary: "reference pin with a latency inclusion flag",
        explanation: "`set_input_delay` or `set_output_delay` has `-reference_pin` and also \
                      `-source_latency_included` or `-network_latency_included`. The delay \
                      then counts from the clock arrival at the pin, which already says \
                      what latency is in it, so the flag has no meaning; another tool \
                      ignores the flag with a warning and the result would differ from the \
                      file's intent. The message names the flag. Use one or the other. \
                      Severity: error.",
    },
    CodeInfo {
        code: SDC0022,
        summary: "SDC option written as the start of its name",
        explanation: "The SDC file writes an option as the first letters of its name, such as \
                      `-async` for `-asynchronous`, and no other option of the command starts \
                      with those letters, so the reader reads the whole option. The note names \
                      the text, the option and the command. An option that several options \
                      start with is `SDC0006`. Write the whole name to remove the note. \
                      Severity: note.",
    },
    CodeInfo {
        code: SDC0023,
        summary: "SDC flag given more than once",
        explanation: "The SDC file gives a flag, an option without a value, twice in one \
                      command. A flag that is given again says the same as before, so the \
                      reader reads it once. The note names the flag and the command. An \
                      option with a value that is given twice is `SDC0014`. Severity: note.",
    },
    CodeInfo {
        code: SDC0024,
        summary: "SDC command left out by the flow",
        explanation: "The flow that reads the file names a command of it, by file and line, \
                      that is not read: the file stays as the upstream wrote it and the \
                      command has no effect. The message gives the line and the reason of the \
                      flow. It is a warning because the constraint is missing from the \
                      timing. Remove the skip when the reader or the design can handle the \
                      command. Severity: warning.",
    },
    CodeInfo {
        code: SDC0026,
        summary: "SDC option written as the start of several options",
        explanation: "The SDC file writes an option as the first letters of its name, and \
                      more than one option of the command starts with those letters, so the \
                      reader cannot tell which one is meant. The message names the text and \
                      the options. Write the whole name. An option that only one option \
                      starts with is read as that option (`SDC0022`). Severity: error.",
    },
    CodeInfo {
        code: SDC0027,
        summary: "skip of the flow that names a file that is not read",
        explanation: "The flow names a file of an SDC list to leave a command out of, and the \
                      flow does not read that file. Nothing is skipped, so the skip would \
                      hide a change of the file list. The message gives the file, the line and \
                      the reason. Correct the file name or remove the skip. Severity: error.",
    },
    CodeInfo {
        code: SDC0025,
        summary: "skip of the flow that matches no command",
        explanation: "The flow names a line of an SDC file to leave out, and no command of \
                      the file starts on that line (the file changed, the line is inside a \
                      command or in a comment, or the command is in a branch that is not \
                      read). Nothing is skipped, so the skip would hide a change of the file. \
                      The message gives the line and the reason. Correct the line. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0001,
        summary: "Verilog syntax error",
        explanation: "The Verilog text breaks the syntax: an unclosed comment, string or \
                      attribute, a missing `;`, `)` or `endmodule`, a name that is not valid \
                      UTF-8 or a token in the wrong place. The location is the byte range of \
                      the problem. Severity: error.",
    },
    CodeInfo {
        code: VLG0002,
        summary: "Verilog construct not supported",
        explanation: "The Verilog file uses a construct that is not part of the structural subset, \
                      such as behavioural code, `generate`, a primitive gate, a parameter \
                      override, `.*` or an operator. The message names the construct and says why. \
                      Rewrite the netlist in the structural subset. Severity: error.",
    },
    CodeInfo {
        code: VLG0003,
        summary: "Verilog construct ignored",
        explanation: "The Verilog file uses a construct that does not change connectivity, such as \
                      `timescale`, an attribute or a `specify` block, and the reader skips it. The \
                      note says what is lost. One note per construct, with a count. The reader \
                      coverage page lists every construct. Severity: note.",
    },
    CodeInfo {
        code: VLG0004,
        summary: "undefined macro or unknown Verilog directive",
        explanation: "The Verilog file uses a backtick name that the reader does not know. Nothing \
                      is preprocessed, so a macro use is never defined. Preprocess the netlist \
                      first. Severity: error.",
    },
    CodeInfo {
        code: VLG0005,
        summary: "Verilog number or range not valid",
        explanation: "A number in the Verilog file has a digit that its base does not allow, \
                      a size of zero, a value that does not fit its size (a digit that \
                      differs from the extension digit would be cut off), an operation that \
                      overflows or divides by zero, or a range bound or select outside the \
                      32-bit integers or equal to -2147483648, which the database reserves. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0006,
        summary: "Verilog limit exceeded",
        explanation: "The Verilog file nests concatenations or parentheses deeper than \
                      `MAX_DEPTH`, builds more than `MAX_BITS` bits in one declaration, one \
                      expression or one replication, has constants that add up to more \
                      bits than the file can describe, or the design has more net bits, \
                      port rows, pin rows and assign bits than the loader accepts \
                      (`MAX_NET_BITS`). Severity: error.",
    },
    CodeInfo {
        code: VLG0101,
        summary: "master is not a module or a library cell",
        explanation: "An instance names a master that is no module of the loaded files and no cell \
                      of the library set. The message names the instance and the master. Read the \
                      file that defines the module, or load the library that has the cell. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0102,
        summary: "pin or position not on the master",
        explanation: "A named connection uses a pin or port name that the master does not have, or \
                      an ordered connection has more positions than the module has ports. Check \
                      the pin names against the module or the library cell. Severity: error.",
    },
    CodeInfo {
        code: VLG0103,
        summary: "identifier or port not declared",
        explanation: "An identifier is not declared in the module: under `default_nettype none` a \
                      connection uses an undeclared name; elsewhere an undeclared name is used \
                      where only a declared net is allowed, such as the right side of an `assign`. \
                      A port without a direction declaration, or a direction declaration of a name \
                      that is not a port, is also reported here. Declare the name. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0104,
        summary: "width does not match",
        explanation: "A connection has another width than the port it connects to, or the two \
                      sides of an `assign` differ in width. Widths must match exactly: the padding \
                      and truncation of the language standard are not applied. Library cell pins \
                      are one bit wide. Fix the connection. Severity: error.",
    },
    CodeInfo {
        code: VLG0105,
        summary: "ordered connection to a library cell",
        explanation: "An instance of a library cell connects by position. The library formats \
                      define no pin order, so positions have no meaning. Connect by name. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0106,
        summary: "top module missing or ambiguous",
        explanation: "The named top module is not in the loaded files, or no name was given and \
                      the files do not have exactly one module that no other module instantiates. \
                      The message lists the candidates. Name the top module. Severity: error.",
    },
    CodeInfo {
        code: VLG0107,
        summary: "name declared twice",
        explanation: "A module name is defined twice in the loaded files, or a port, net or \
                      instance name is declared twice in a module. Nets and instances share one \
                      namespace. A port may get one net declaration, with the same range. Rename \
                      one of them. Severity: error.",
    },
    CodeInfo {
        code: VLG0108,
        summary: "module instantiates itself",
        explanation: "A module contains an instance of itself, directly or through other modules. \
                      Break the cycle. Severity: error.",
    },
    CodeInfo {
        code: VLG0109,
        summary: "design already has a netlist",
        explanation: "The loader needs an empty netlist and the design has a module already. Load \
                      into a new design. Severity: error.",
    },
    CodeInfo {
        code: VLG0110,
        summary: "assign left side is not a net",
        explanation: "The left side of an `assign` is a constant or a replication, so the `assign` \
                      drives no net. Drive a net. Severity: error.",
    },
    CodeInfo {
        code: VLG0111,
        summary: "design has no library set",
        explanation: "A netlist needs the cells of a library set to resolve its instances and the \
                      design has none. Load the library set first. Severity: error.",
    },
    CodeInfo {
        code: VLG0112,
        summary: "implicit net",
        explanation: "An identifier that is not declared is used in an instance connection \
                      or on the left of an `assign`, so the loader makes a one-bit net of \
                      that name. One note per module, with a count and the first place. \
                      Severity: note.",
    },
    CodeInfo {
        code: VLG0113,
        summary: "nets joined by assign",
        explanation: "An `assign` of a net to another net joins them into one net. The \
                      joined net keeps the name of the first port, or else of the left side. \
                      One note per module, with the count of net bits that lost their name \
                      and the first place. Severity: note.",
    },
    CodeInfo {
        code: VLG0114,
        summary: "constant bit left unconnected",
        explanation: "A constant has an `x` or `z` bit. The pin or net stays unconnected for \
                      that bit. One note per module, with a count and the first place. \
                      Severity: note.",
    },
    CodeInfo {
        code: VLG0115,
        summary: "bad select",
        explanation: "A select names a bit that the net does not have, a part select that runs \
                      against the declared direction of the net, or a select on a scalar net. Fix \
                      the select. Severity: error.",
    },
    CodeInfo {
        code: VLG0116,
        summary: "stub module replaced by a library cell",
        explanation: "A module has the name of a library cell and no instances, assigns or \
                      wires, so it only declares the ports. The loader uses the library cell \
                      and drops the module. Severity: note.",
    },
    CodeInfo {
        code: VLG0117,
        summary: "module has the name of a library cell",
        explanation: "A module with instances, assigns or wires has the name of a library cell, so \
                      an instance of that name would be ambiguous. Rename the module. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0118,
        summary: "reserved net name",
        explanation: "A net, port or connection uses the name `<const0>` or `<const1>`. The \
                      database uses these names for its constant nets. Rename the net. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0119,
        summary: "net tied to both constants",
        explanation: "A net is tied to 0 and to 1, by `supply0`, `supply1` or `assign`, directly \
                      or through nets joined by `assign`. Tie the net to one value. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0120,
        summary: "pin connected twice",
        explanation: "A named connection list of one instance connects the same pin twice. Remove \
                      one connection. Severity: error.",
    },
    CodeInfo {
        code: VLG0121,
        summary: "internal error of the Verilog loader",
        explanation: "The loader could not make a row that its checks should have allowed. This is \
                      a bug of the tool, not of the netlist. Report it with the netlist. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0201,
        summary: "design has no top module",
        explanation: "The Verilog writer writes the modules the top module reaches first, so it \
                      needs a top module. The design has none. Set the top module. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0202,
        summary: "name cannot be written as an identifier",
        explanation: "A module, port, net, instance or pin name is empty or has ASCII white space. \
                      An escaped identifier ends at white space, so the name cannot be written. \
                      Rename the object. Severity: error.",
    },
    CodeInfo {
        code: VLG0203,
        summary: "port rows are not in the order of one range",
        explanation: "The rows of one port name do not step by one in port order, repeat after \
                      another port, or disagree with the bus row of the port, so no single range \
                      declares them. Add the ports in order of the declared range. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0204,
        summary: "cell not in the library set",
        explanation: "An instance names a library cell that is not in the library set of the \
                      design, or the design has no library set. Load the library that has the \
                      cell. Severity: error.",
    },
    CodeInfo {
        code: VLG0205,
        summary: "port rows have different directions",
        explanation: "The rows of one port name have more than one direction. Give the rows one \
                      direction. Severity: error.",
    },
    CodeInfo {
        code: VLG0206,
        summary: "port name shared by a scalar and another row",
        explanation: "A port name is used by a scalar row and by another row, or by two scalar \
                      rows. Rename one of the ports. Severity: error.",
    },
    CodeInfo {
        code: VLG0207,
        summary: "constant net has the wrong value",
        explanation: "A connection uses a net named `<const0>` or `<const1>` whose constant value \
                      is missing or is the other one. The writer would tie the connection to a \
                      different value than the net has. Set the constant on the net. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0208,
        summary: "connection to a net that is not in the module",
        explanation: "A pin or port is connected to a net that is dead or belongs to another \
                      module, so the writer cannot name it. Connect the pin to a net of its \
                      module. Severity: error.",
    },
    CodeInfo {
        code: SPF0001,
        summary: "name cannot be written in SPEF",
        explanation: "A design, net, instance, pin, port or cell name given to the SPEF writer is \
                      empty, has a control character or a character outside ASCII, or ends in a \
                      backslash. The writer escapes other special characters with a backslash, \
                      but it cannot write these. Rename the object. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: SPF0002,
        summary: "SPEF value is not finite",
        explanation: "A capacitance, resistance or coordinate given to the SPEF writer is NaN or \
                      infinite, which SPEF has no text for. Fix the extraction that produced it. \
                      Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0003,
        summary: "two SPEF nets have the same name",
        explanation: "Two nets given to the SPEF writer have the same name after escaping, so a \
                      reader could not tell their parasitics apart. Give each net one entry. \
                      Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0004,
        summary: "SPEF node is not in the net",
        explanation: "A capacitor or resistor of a net names a port or an instance pin that is \
                      not in the connections of the net. The file would not describe a net that \
                      a reader can connect. Add the connection or fix the node. Nothing is \
                      written. Severity: error.",
    },
    CodeInfo {
        code: SPF0005,
        summary: "SPEF pin text equals an internal node",
        explanation: "Without a name map an internal node is written `<net>:<n>` and a pin \
                      `<instance>:<pin>`. An instance named like the net with a pin named by \
                      digits gives the same text for both. Rename the instance or the pin, or \
                      write the name map. Nothing is written. Severity: error.",
    },
    CodeInfo {
        code: SPF0006,
        summary: "SPEF value out of range",
        explanation: "A capacitance or resistance is negative, or a capacitance, resistance or \
                      coordinate is nonzero with a magnitude below 1e-12 or above 1e12. The \
                      writer writes only that range, which a single-precision reader reads \
                      back. Fix the extraction that produced it. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: GDS0001,
        summary: "layer map file cannot be read",
        explanation: "The layer map is a KLayout technology file. The file cannot be read, is not \
                      XML, has no `technology`, `reader-options` and `lefdef` elements in that \
                      nesting, has no `layer-map` string or `dbu`, or a `layer_map` entry is not \
                      `'name : layer/datatype'` with numbers from 0 to 32767. Fix the file. \
                      Severity: error.",
    },
    CodeInfo {
        code: GDS0002,
        summary: "unknown element in the layer map file",
        explanation: "An element of `technology`, `reader-options` or `lefdef` is not in the \
                      construct table of the reader, so its meaning for the layer map is \
                      unknown. The coverage page lists the known elements. The reader never \
                      skips an unknown element. Severity: error.",
    },
    CodeInfo {
        code: GDS0003,
        summary: "elements of the layer map file ignored",
        explanation: "The layer map file has elements that carry no layer map data the writer \
                      uses (what to produce, property names, other formats). One note lists \
                      them with their count. Severity: note.",
    },
    CodeInfo {
        code: GDS0004,
        summary: "layer and purpose without a layer map entry",
        explanation: "The design has a shape, a via, an I/O pin or a label on a layer whose name \
                      with the suffix of the purpose (the message names both) is not in the \
                      `layer_map` string, or the file lacks the element that gives the suffix \
                      of the purpose, or the boundary layer it names is not mapped. Add the \
                      entry to the layer map or use the layer map of the technology. Nothing \
                      is written. Severity: error.",
    },
    CodeInfo {
        code: GDS0005,
        summary: "cell master without a structure",
        explanation: "A library cell the design places has no structure of its name in the cell \
                      stream files, so the output could not be self-contained. Name the stream \
                      file of the cell in `cells`. One diagnostic per cell. Nothing is written. \
                      Severity: error.",
    },
    CodeInfo {
        code: GDS0006,
        summary: "cell stream file is not a valid stream",
        explanation: "A cell stream file has a record shorter than its header, longer than the \
                      file, with an odd length, a structure that does not end, a missing \
                      `UNITS` record or no `ENDLIB`. The message names the file and the byte \
                      offset. Severity: error.",
    },
    CodeInfo {
        code: GDS0007,
        summary: "database units differ from the design",
        explanation: "The `dbu` of the layer map file or the units of a cell stream file give \
                      another number of database units per micron than the loaded library set. \
                      Coordinates would be scaled wrongly, and the writer never rescales. Use \
                      files of the same technology. Severity: error.",
    },
    CodeInfo {
        code: GDS0008,
        summary: "design cannot be written as a stream",
        explanation: "The design has no library set, no top module, a module besides the top \
                      module, an instance of a module, an instance outside the top module, or an \
                      instance that is not placed. The stream holds placed cells only. Flatten \
                      and place the design first. Severity: error.",
    },
    CodeInfo {
        code: GDS0009,
        summary: "coordinate out of range for a stream",
        explanation: "A route segment or an instance gives a shape or origin that leaves the \
                      32-bit coordinate range of a stream when the extension or the cell \
                      origin is applied. Fix the wire or the placement. Severity: error.",
    },
    CodeInfo {
        code: GDS0010,
        summary: "structure name defined twice",
        explanation: "Two cell stream files, or a cell file and a via definition, define a \
                      structure of the same name. The output would hold two structures of one \
                      name and a reader would take one of them. Rename the via or drop the \
                      duplicate. Severity: error.",
    },
    CodeInfo {
        code: GDS0011,
        summary: "I/O pins without a layer or a place not written",
        explanation: "Some I/O pins of the design have no layer or are not placed, so there is \
                      nothing to write for them. The note gives their count. Severity: note.",
    },
    CodeInfo {
        code: GDS0012,
        summary: "via without rectangles",
        explanation: "The routing uses a via definition that has no rectangles (a generated via \
                      with a cut pattern, whose rectangles are not exact) or whose layers the \
                      layer map does not map, so its structure cannot be written. Replace the \
                      via or complete the layer map. Severity: error.",
    },
    CodeInfo {
        code: GDS0013,
        summary: "name a stream cannot hold",
        explanation: "A structure, via or port name is empty, longer than 512 bytes or has a \
                      character outside printable ASCII, which a stream name or label cannot \
                      hold. Rename the object. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn io_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(
                s.starts_with("BKS")
                    || s.starts_with("GDE")
                    || s.starts_with("GDS")
                    || s.starts_with("IGR")
                    || s.starts_with("IO")
                    || s.starts_with("LEF")
                    || s.starts_with("LIB")
                    || s.starts_with("SDC")
                    || s.starts_with("VLG")
                    || s.starts_with("DEF")
                    || s.starts_with("SPF")
            );
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 240);
    }
}
