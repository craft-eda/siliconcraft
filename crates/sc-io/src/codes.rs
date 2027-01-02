//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

pub(crate) use craft_verilog::codes::{VLG0005, VLG0006};
pub(crate) use sc_gds::codes::{GDS0004, GDS0007, GDS0010};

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

/// A net of the file whose connections differ from the netlist takes the file's (warning, folded).
pub const DEF0144: Code = Code::warning("DEF0144");

/// A pin or port that two nets of the file list, with `net_conflict = "file"` (error).
pub const DEF0145: Code = Code::error("DEF0145");

/// Rows that name a site the library set does not have are skipped, with `unknown_site = "skip"`
/// (note, one per file).
pub const DEF0146: Code = Code::note("DEF0146");

/// A pin name with a bus bit names a scalar port whose name is the whole text (note, folded).
pub const DEF0147: Code = Code::note("DEF0147");

/// A netlist net with one connection that `NETS` lacks (note, folded).
pub const DEF0148: Code = Code::note("DEF0148");
/// A net of the file that ties ports of the top module to a netlist constant is skipped (note,
/// folded).
pub const DEF0149: Code = Code::note("DEF0149");
/// A gzip-compressed DEF file does not decompress.
pub const DEF0150: Code = Code::error("DEF0150");
/// A fixed via of the file has other shapes than the library via of its name (warning, folded).
pub const DEF0151: Code = Code::warning("DEF0151");
/// A `MASK` of a wire, a rectangle or a via is above the mask count of its layer.
pub const DEF0152: Code = Code::error("DEF0152");
/// A fixed via of the file has a mask on some of its cuts only.
pub const DEF0153: Code = Code::error("DEF0153");
/// The tracks of a layer have another distance than its pitch in the technology LEF (warning).
pub const DEF0154: Code = Code::warning("DEF0154");
/// Vias of the file have cuts of a size that the technology LEF does not have (warning).
pub const DEF0155: Code = Code::warning("DEF0155");
/// A `TRACKS` mask of 0 or above the mask count of one of its layers.
pub const DEF0156: Code = Code::error("DEF0156");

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
/// Two scan chains given to the DEF writer have one name.
pub const DEF0223: Code = Code::error("DEF0223");
/// A clock net given to the DEF writer is not a live signal net.
pub const DEF0224: Code = Code::error("DEF0224");
/// The DEF writer wrote a design without rows: the file has no `ROW` (warning).
pub const DEF0225: Code = Code::warning("DEF0225");
/// The DEF writer cannot write two vias of one name.
pub const DEF0226: Code = Code::error("DEF0226");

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
/// A gzip-compressed Verilog file whose stream is damaged.
pub const VLG0122: Code = Code::error("VLG0122");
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
/// A cell with a bus port, which a cell model does not declare.
pub const VLG0209: Code = Code::error("VLG0209");
/// A cell with a bidirectional, internal or analog pin, which a cell model does not write.
pub const VLG0210: Code = Code::error("VLG0210");
/// A function that reads a state variable in a cell that stores none.
pub const VLG0211: Code = Code::error("VLG0211");
/// A cell that lacks a function its model needs: an output with no function, or a flop or latch
/// with no clock, enable or data.
pub const VLG0212: Code = Code::error("VLG0212");
/// A flop or latch with a second clock or enable.
pub const VLG0213: Code = Code::error("VLG0213");
/// A flop or latch with both controls and the clear and preset values that an output needs
/// missing or not fitting one stored bit.
pub const VLG0214: Code = Code::error("VLG0214");
/// A clock gate with observability logic.
pub const VLG0215: Code = Code::error("VLG0215");
/// A requested cell name that the library set does not have.
pub const VLG0216: Code = Code::error("VLG0216");
/// Cell models of a design with no library set.
pub const VLG0217: Code = Code::error("VLG0217");
/// Cells written as models with no behaviour.
pub const VLG0218: Code = Code::note("VLG0218");
/// The cell model writer got both a list of cells and `all`.
pub const VLG0219: Code = Code::error("VLG0219");
/// A cell model request that selects no cell.
pub const VLG0220: Code = Code::error("VLG0220");
/// A clock gate whose test pin tag and `clock_gating_integrated_cell` value disagree.
pub const VLG0221: Code = Code::error("VLG0221");
/// A clock gate whose stored latch group does not match the model of its value.
pub const VLG0222: Code = Code::error("VLG0222");
/// Clock gates written from the value alone, with no latch group to check the polarity.
pub const VLG0223: Code = Code::note("VLG0223");
/// The ports of a model are in name order.
pub const VLG0224: Code = Code::note("VLG0224");
/// A cell with an output and no Liberty data.
pub const VLG0225: Code = Code::error("VLG0225");
/// A compiled cell whose record is not consistent.
pub const VLG0226: Code = Code::error("VLG0226");
/// A net with the name of a port that is not bound to it.
pub const VLG0227: Code = Code::error("VLG0227");

/// A design that cannot be written as a stream: not flat, or an unplaced instance.
pub const GDS0008: Code = Code::error("GDS0008");
/// A coordinate that does not fit a stream coordinate.
pub const GDS0009: Code = Code::error("GDS0009");
/// I/O pins without a layer or a place, which are not written (note, folded).
pub const GDS0011: Code = Code::note("GDS0011");
/// A via without rectangles used by the routing.
pub const GDS0012: Code = Code::error("GDS0012");
/// A name a stream cannot hold.
pub const GDS0013: Code = Code::error("GDS0013");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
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
        explanation: "In annotate mode (the design has a netlist) a net of the DEF file has a different set of connections than the net of the same name in the netlist, the netlist has no such net, or the file has `NETS` and lacks a net of the netlist that has two or more connections. The payload has the net, a `kind` (`differs`, `netlist_lacks` or `file_lacks`) and the connections only in the file and only in the netlist. One diagnostic per net. `USE POWER` and `USE GROUND` are not compared with the constants of the netlist. Netlist constant nets and nets with at most one connection are not required in `NETS`. Severity: error.",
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
        code: DEF0144,
        summary: "DEF net takes its connections from the file",
        explanation: "In annotate mode with `net_conflict = \"file\"` (the file wins), nets of the file have other connections than the netlist nets of their names. Each connection the file has and the netlist net lacks moves to the net, and a connection the netlist net has that no net of the file lists leaves it, so each such net keeps exactly the connections of the file, as when a flow reads the DEF into a database without linking the netlist. A connection the netlist has no counterpart for (an unknown component or pin) is still `DEF0104`. One warning; the message names the first nets and the payload lists all of them, in file order. Severity: warning.",
    },
    CodeInfo {
        code: DEF0145,
        summary: "DEF pin or port on two nets",
        explanation: "With `net_conflict = \"file\"` the connections of the file are the connectivity of the design, but the file lists one component pin or I/O pin on two nets. The message names the pin and both nets. Nothing is read. Severity: error.",
    },
    CodeInfo {
        code: DEF0146,
        summary: "DEF rows of an unknown site skipped",
        explanation: "With `unknown_site = \"skip\"` a `ROW` that names a site the library set does not have is not read, for example the rows of a file that a tool wrote with the sites of its own technology file. The message gives the number of such rows and the count for each site name, in file order. The rows of known sites are read; when no row is left the design has a die and no row, which timing with placement-based wires does not need and a step that needs rows refuses with its own code. Severity: note.",
    },
    CodeInfo {
        code: DEF0147,
        summary: "DEF pin bus bit names a scalar port",
        explanation: "In annotate mode a `PINS` entry or a `( PIN name )` connection names a pin that ends in an unescaped bus bit, such as `a[3]`, and the netlist has no bit 3 of a bus port `a` but a scalar port whose name is the whole text (the escaped Verilog identifier `\\a[3] `). DEF writes the bus bit characters of such a name without an escape, so the pin is that scalar port. A bus port bit of that name and number is always taken first. A bit written with a leading zero (`a[03]`) is no bit: the name is the scalar of the file's own text. The note counts the `PINS` entries and the `( PIN name )` connections of `NETS`, each kind on its own. Severity: note.",
    },
    CodeInfo {
        code: DEF0148,
        summary: "netlist net with one connection not in DEF",
        explanation: "In annotate mode the file has `NETS` and lacks a net of the netlist that has exactly one connection, a pin or a port, such as the wire on an unused output that a writer leaves out. One connection joins nothing, so the file has no connectivity that could contradict the netlist, and the net is kept as the netlist has it. A net with two or more connections that `NETS` lacks is `DEF0104`. One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0149,
        summary: "DEF net that ties ports to a netlist constant skipped",
        explanation: "In annotate mode the netlist has no net of the name of a `NETS` entry, and every connection of the entry is a pin or a port of the top module that the netlist ties to the same constant value, at least one of them a port. No one netlist net has exactly these connections; an entry that one net matches is `DEF0143`. A writer names the constant as one net, often with `USE TIEOFF`, where a Verilog netlist has `1'b0` or `1'b1` on each pin and an `assign` of the constant to each port. The entry is skipped and the netlist keeps its constants. An entry whose connections lie on both constant values, or with a connection that is on no constant, is compared as any other net (`DEF0104`). One note, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0150,
        summary: "a gzip-compressed DEF file does not decompress",
        explanation: "The DEF file starts with the gzip magic bytes (1f 8b), so it is read as gzip, and the stream is damaged: a bad header, a failed checksum or length check, bad compressed data, or a file that ends before the end of the stream. The message names the file and what the decoder found. A file is taken as gzip by its first two bytes, never by its name, and all its members are read one after the other. The file is not read as plain text and the design stays as it was. Compress the file again from its source. Severity: error.",
    },
    CodeInfo {
        code: DEF0151,
        summary: "DEF via with other shapes than the library via of its name",
        explanation: "A fixed via of `VIAS` has the name of a via of the technology LEF and other shapes. The name of a fixed via must mean the same via in all LEF and DEF files of a design (LEF/DEF 6.0, Vias), so one of the two files is from another version of the technology, or the tool that wrote the DEF changed the via. The file is read: its wiring uses the via of the file, with the shapes that the file gives, and the via of the library set stays as it is for the tools that use it. A library via without known shapes counts as different; other masks alone do not. A generated via (`+ VIARULE`) has a name that is local to its file, so it does not give this warning. Check that the DEF and the technology LEF belong together. One warning, with a count; the message names the first via. Severity: warning.",
    },
    CodeInfo {
        code: DEF0152,
        summary: "DEF mask above the mask count of its layer",
        explanation: "A wire, a rectangle or a via of the wiring, or a rectangle of a `VIAS` entry, has a `MASK` above the number of masks of its layer. A layer has the number of masks of its `MASK` statement in the technology LEF, and one mask without the statement. The three digits of the `MASK` of a via are for its top, its cut and its bottom layer (LEF/DEF 6.0, Regular Wiring Statement). The message names the mask, the layer and its count. Read the DEF with the technology LEF it was made with. Severity: error.",
    },
    CodeInfo {
        code: DEF0153,
        summary: "DEF fixed via with masks on some cuts only",
        explanation: "A fixed via of `VIAS` gives a `MASK` to some of its cut rectangles and none to others. The cuts of a fixed via are all with a mask or all without one (LEF/DEF 6.0, Vias). The message names the via. The same fault in the technology LEF is `LB0172`. Severity: error.",
    },
    CodeInfo {
        code: DEF0154,
        summary: "DEF tracks not on the pitch of the technology LEF",
        explanation: "The tracks of a routing layer along its direction (`TRACKS`) have another distance than the `PITCH` of the layer in the technology LEF. Metal stacks of one process often have the same layer names with other widths and pitches, so this can be the only sign that the library was built with the LEF of another stack; the widths, the vias and the extraction of the layer are then wrong too. Several patterns on a layer count together, as those of two masks, and the distance is the one that most tracks have to the next, so a layer with a wider gap in each cell row fits. One warning per layer with both values. Some flows use other tracks on purpose; else build the library with the technology LEF of the design. Severity: warning.",
    },
    CodeInfo {
        code: DEF0155,
        summary: "DEF vias with cuts that the technology LEF does not have",
        explanation: "Vias of the `VIAS` section have a cut of a size that no via, generate rule or cut class of the technology LEF has on that cut layer. The file is then often from another metal stack with the same layer names. One warning per cut layer with the number of vias, the first one with its size, and the sizes of the LEF. A cut may be turned, and the metal of the vias is not compared, because flows make vias with more metal on purpose. A layer without a cut size in the LEF is not compared. Build the library with the technology LEF of the design. Severity: warning.",
    },
    CodeInfo {
        code: DEF0156,
        summary: "DEF track mask that the layer does not have",
        explanation: "A `TRACKS` statement has a `MASK` of 0 or above the number of masks of one of its layers. A layer has the number of masks of its `MASK` statement in the technology LEF, and one mask without the statement. The message names the mask, the layer and its count. Read the DEF with the technology LEF it was made with. Severity: error.",
    },
    CodeInfo {
        code: DEF0139,
        summary: "DEF via definition that cannot be stored",
        explanation: "A `VIAS` entry has shapes on other than three layers, layers that are not a cut layer between two routing or masterslice layers, a name that is given twice, or a value the database rejects. The message names the via. Severity: error.",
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
        explanation: "The design holds something that DEF cannot say exactly: a region with no placement rule, a placed I/O pin without a layer shape, a row of several sites whose step is not along the row, a port without a net, a region without a rectangle or a pin shape that does not fit 32 bits. The writer stops instead of changing it. The message names the object. Severity: error.",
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
        explanation: "In annotate mode the netlist has no net of a `SPECIALNETS` or `NETS` entry with wiring: an entry that annotate skips with `DEF0123` or `DEF0149`, such as a supply net or a net that ties pins or ports to a constant. The wiring has no net and is not loaded. In build mode a special net is made. One note per section, with a count. Severity: note.",
    },
    CodeInfo {
        code: DEF0217,
        summary: "wire width cannot be written in DEF 5.8",
        explanation: "A regular wire is not as wide as the default width of its layer and direction. DEF 5.8 gives such a width only through a non-default rule, which the writer does not write; DEF 6.0 writes `WIDTH`. The message names the net. Write DEF 6.0. Severity: error.",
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
        code: DEF0223,
        summary: "two scan chains for the DEF writer have one name",
        explanation: "The caller of the DEF writer gives scan chains to write in `SCANCHAINS`. Two of them have the same name, so the DEF reader would reject the text. The message names the chain. Severity: error.",
    },
    CodeInfo {
        code: DEF0224,
        summary: "a clock net for the DEF writer is not a live signal net",
        explanation: "The caller of the DEF writer gives the nets that carry a clock, written with `+ USE CLOCK` in `NETS`. One of them is not a live net, is tied to a constant or is a supply net. The message gives the net number. Severity: error.",
    },
    CodeInfo {
        code: DEF0225,
        summary: "DEF written without rows",
        explanation: "The design has a die and no row, so the DEF writer writes a file without a `ROW` statement. One way into this state is `io.read_def` or `io.read_placed_def` with `unknown_site = \"skip\"` on a file whose rows all name unknown sites (`DEF0146`): skipped rows are not in the database and are not written. Another is a design whose rows were deleted or never made. A tool that reads the written file gets a die and a placement and no row, and `io.read_def` refuses it (`DEF0107`). The file is written. A design that keeps some rows is written with those rows and without this warning. To write rows, read the DEF with a library set that has the sites of its rows, or make the rows with `floorplan.init`. One warning per file. Severity: warning.",
    },
    CodeInfo {
        code: DEF0226,
        summary: "two vias of one name for the DEF writer",
        explanation: "The routing uses a via of the library set, and the design has a via definition with the same name and other shapes. In the file the name would mean the via of `VIAS` everywhere, so the wiring with the library via would change. One way into this state is to read a DEF whose `VIAS` differ from the technology LEF (`DEF0151`) and then to route with the vias of the library. The message names the via. Read the DEF with the technology LEF it was made with, or route again without the via definition. Severity: error.",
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
        code: VLG0122,
        summary: "a gzip-compressed Verilog file does not decompress",
        explanation: "The Verilog file starts with the gzip magic bytes (1f 8b), so it is read \
                      as gzip, and the stream is damaged: a bad header, a failed checksum or \
                      length check, bad compressed data, or a file that ends before the end of \
                      the stream. The message names the file and what the decoder found. A \
                      file is taken as gzip by its first two bytes, never by its name, and all \
                      its members are read one after the other. Nothing is loaded. Compress \
                      the file again from its source. Severity: error.",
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
        code: VLG0209,
        summary: "cell has a bus port",
        explanation: "A cell has a Liberty bus port, and the writer of cell models declares only \
                      scalar pins, so a netlist connection to the whole bus would not match. The \
                      message names the cell and the bus. Write a model of this cell by hand. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0210,
        summary: "cell has a bidirectional, internal or analog pin",
        explanation: "A cell has a signal pin that is bidirectional, internal or analog. A model \
                      of such a pin needs a resolved net or an analog value, which the writer of \
                      cell models does not write. The message names the cell and the pin. Write \
                      a model of this cell by hand. Severity: error.",
    },
    CodeInfo {
        code: VLG0211,
        summary: "state variable in a cell with no flop or latch",
        explanation: "A function of a cell reads a state variable (`IQ` or `IQN`), and the cell \
                      has no flop or latch that stores it. The message names the cell and the \
                      function. Severity: error.",
    },
    CodeInfo {
        code: VLG0212,
        summary: "cell lacks a function its model needs",
        explanation: "An output pin has no function, or a flop or latch has no clock, enable or \
                      data (or a latch reads no pin). A cell with a statetable that is not \
                      stored as a clock gate has no function on its outputs. The message names \
                      the cell and the pin. Severity: error.",
    },
    CodeInfo {
        code: VLG0213,
        summary: "flop or latch has a second clock or enable",
        explanation: "A flop has `clocked_on_also` or a latch has `enable_also`: a master and \
                      slave pair with two clocks. The writer has no checked reading of it, so it \
                      writes no model. Severity: error.",
    },
    CodeInfo {
        code: VLG0214,
        summary: "clear and preset values do not fit one stored bit",
        explanation: "A flop or latch has both an asynchronous clear and a preset, and its \
                      `clear_preset_var1` and `clear_preset_var2` do not give the stored bit a \
                      value while both are active. An output that reads both state variables \
                      needs one of the pairs (H, L), (L, H) and (N, N); an output that reads \
                      only the first needs `clear_preset_var1` to be H, L or N, and one that \
                      reads only the second needs `clear_preset_var2` to be H, L or N. The \
                      message names the cell and the values. Severity: error.",
    },
    CodeInfo {
        code: VLG0215,
        summary: "clock gate with observability logic",
        explanation: "A clock-gating cell has observability logic (`obs`). The writer of cell \
                      models writes the gate from its clock, enable, test and output pins and has \
                      no reading of the observability output. The message names the cell. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0216,
        summary: "requested cell is not in the library set",
        explanation: "A name in the `cells` list of the cell model writer is not a cell of the \
                      loaded library set. The message names it. Severity: error.",
    },
    CodeInfo {
        code: VLG0217,
        summary: "cell models need a library set",
        explanation: "The design has no library set, so there are no cells to write models of. \
                      Load a library first. Severity: error.",
    },
    CodeInfo {
        code: VLG0218,
        summary: "cells written with no behaviour",
        explanation: "Some cells have no output pin and no flop, latch or clock gate (fill, tap \
                      and decoupling cells), so their model is a module with the pins and no \
                      behaviour. The note gives the count and the first name. Severity: note.",
    },
    CodeInfo {
        code: VLG0219,
        summary: "cells and all are both given",
        explanation: "The cell model command got a list of cells and the choice of every cell. \
                      Give one of them, or neither for the cells that the design uses. \
                      Severity: error.",
    },
    CodeInfo {
        code: VLG0220,
        summary: "the request selects no cell",
        explanation: "The cell model command would write no module: the design has no instance \
                      of a library cell (no netlist is loaded, or it has only modules), `cells` \
                      is empty, or the library set has no cell. The message names the case. Give \
                      `cells` or `all`, or read a netlist first. Severity: error.",
    },
    CodeInfo {
        code: VLG0221,
        summary: "clock gate test tag and value disagree",
        explanation: "A clock-gating cell has a test pin tag and a `clock_gating_integrated_cell` \
                      value that disagree: a test control in the value and no tagged test pin, or \
                      a tagged test pin and no test control in the value. The model would drop \
                      the test pin or its path. The message names the cell, the value and the \
                      tag. Severity: error.",
    },
    CodeInfo {
        code: VLG0222,
        summary: "clock gate latch group does not match its model",
        explanation: "A clock-gating cell stores a latch group, and the group does not match the \
                      model of its value: its enable is not high exactly while the clock is \
                      idle, its `data_in` is not the enable pin (or the enable and test pin for \
                      a test control before the latch), it reads another pin, it has a clear, a \
                      preset or a second enable, or the cell is not latch based. The model reads \
                      the enable and test pins as active high. The message names the cell and \
                      the difference. Severity: error.",
    },
    CodeInfo {
        code: VLG0223,
        summary: "clock gates written from the value alone",
        explanation: "Some clock-gating cells store no latch group (a kit that describes them \
                      with a statetable), so the polarity of their enable and test pins could \
                      not be checked and the models read both as active high. The note gives \
                      the count and the first name. Severity: note.",
    },
    CodeInfo {
        code: VLG0224,
        summary: "model ports are in name order",
        explanation: "The ports of a model are in the name order of the compiled cell, not the \
                      order of the Liberty cell. A netlist must connect the pins of a cell by \
                      name; a positional connection can swap pins. Severity: note.",
    },
    CodeInfo {
        code: VLG0225,
        summary: "cell with an output has no Liberty data",
        explanation: "A cell has an output pin and no Liberty data (it is a LEF macro, for \
                      example a memory), so it has no function to write. The message names the \
                      cell and the pin. Write a model of this cell by hand. Severity: error.",
    },
    CodeInfo {
        code: VLG0226,
        summary: "compiled cell record is not consistent",
        explanation: "A cell of the compiled library names a pin that it does not have, has a \
                      function graph with a literal that no node has, is a clock gate with no \
                      record, or is an id outside the library set. The library validation rules \
                      these out, so the library file is damaged or was written by another \
                      build. Build the library again. Severity: error.",
    },
    CodeInfo {
        code: VLG0227,
        summary: "net has the name of a port it is not on",
        explanation: "A net of a module has the name (and bit) of a port of that module that is \
                      bound to another net, and the net has a pin, a port or a constant of its \
                      own. In Verilog a name is one signal, so the text would \
                      make the net and the port one signal and join their drivers. The message \
                      names the net and the port. Name the net differently, or bind the port to \
                      the net of its name. Severity: error.",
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
                    || s.starts_with("GDS")
                    || s.starts_with("VLG")
                    || s.starts_with("DEF")
            );
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 160);
    }
}
