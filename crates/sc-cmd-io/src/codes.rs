//! The diagnostic codes of the commands of this crate (prefix `APP`, shared with `sc-app`).

use craft_api::diag::{Code, CodeInfo};

/// A net of a SPEF file is not in the design.
pub const SPEF_NET_UNKNOWN: Code = Code::warning("APP1429");
/// A pin or port of a SPEF net does not fit the design.
pub const SPEF_NODE_UNKNOWN: Code = Code::warning("APP1430");
/// A value of a SPEF net is not one the database can store.
pub const SPEF_VALUE: Code = Code::warning("APP1431");
/// Coupling capacitors of a SPEF file are added to the capacitance to ground.
pub const SPEF_COUPLING_FOLDED: Code = Code::note("APP1432");
/// The network of a SPEF net breaks a rule of the database.
pub const SPEF_NET_REFUSED: Code = Code::warning("APP1435");
/// Nets of the RC corner keep the network stored before `io.read_spef`.
pub const SPEF_KEPT: Code = Code::note("APP1436");
/// `io.write_spef` writes the estimate for a net whose stored network the timer cannot use.
pub const SPEF_WRITE_UNUSABLE: Code = Code::note("APP1437");
/// `io.write_spef` writes stored networks, whose coupling is a part of the capacitance to ground.
pub const SPEF_WRITE_NO_COUPLING: Code = Code::note("APP1495");
/// A second net of a SPEF file reaches a net of the design that an earlier net of the file has.
pub const SPEF_NET_TWICE: Code = Code::warning("APP1438");
/// A net of a SPEF file is a net of the design in the other reading of its name: a bus bit of
/// the file is a scalar of the design, or a scalar of the file a bus bit.
pub const SPEF_NET_OTHER_READING: Code = Code::note("APP1469");
/// `io.write_sdc` names a mode the design does not have.
pub const SDC_WRITE_MODE_UNKNOWN: Code = Code::error("APP1442");
/// `io.write_sdc` on a design with several modes, without a mode.
pub const SDC_WRITE_MODE_UNNAMED: Code = Code::error("APP1443");
/// `io.read_def` found supply pins of cells that no `SPECIALNETS` connection of the file names.
pub const DEF_SUPPLY_PINS_UNCONNECTED: Code = Code::note("APP1444");
/// `io.write_sdf` is not told which mode to write and the scenarios of the design are in more
/// than one.
pub const SDF_WRITE_MODES: Code = Code::error("APP1445");
/// `design.block` names a definition that no module of the Word IR or of the design comes from.
pub const BLOCK_UNKNOWN: Code = Code::error("APP1446");

/// `io.write_word` or `io.write_lean` on a design that holds no frozen Word IR.
pub const WORD_NO_GOLDEN: Code = Code::error("APP1470");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SPEF_NET_UNKNOWN,
        summary: "SPEF net is not in the design",
        explanation: "A net of the SPEF file has no net of the design with its name and bit, and the ports of its `*CONN` do not all lie on one net of the design, so `io.read_spef` leaves it out. The message gives the number of such nets and the first. A file of another netlist, or of supply nets the design does not hold, gives this. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_NODE_UNKNOWN,
        summary: "SPEF pin or port does not fit the design",
        explanation: "A net of the SPEF file names an instance pin or a port that the design does not have, or that is on another net of the design, so `io.read_spef` leaves the net out. The message gives the number of such nets and the first, with the pin or port. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_VALUE,
        summary: "SPEF value the database cannot store",
        explanation: "A capacitance or resistance of a net of the SPEF file is not a finite number of at least 0, so `io.read_spef` leaves the net out. The message gives the number of such nets and the first, with the value. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_COUPLING_FOLDED,
        summary: "SPEF coupling added to the capacitance to ground",
        explanation: "The database stores no coupling capacitors, so `io.read_spef` adds each coupling capacitor of a net to the capacitance to ground of its node on that net. The message gives the number of capacitors. Severity: note.",
    },
    CodeInfo {
        code: SPEF_NET_REFUSED,
        summary: "SPEF net with a network the database refuses",
        explanation: "The network of a net of the SPEF file breaks a rule of the database that the file can break: it has no node (an empty `*D_NET`), a resistor joins a node to itself, or it has more nodes than the database indexes. `io.read_spef` leaves the net out and stores the others. The message gives the number of such nets, and the first with its reason. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_KEPT,
        summary: "nets of the RC corner keep their stored network",
        explanation: "`io.read_spef` replaces the network of each net it stores and leaves the other nets of the RC corner as they were, so the nets that the file does not cover (a net left out with a warning, or a net the file does not list) keep the network of `route.extract` or of an earlier read, and the timer uses it. The message gives the number of such nets. Severity: note.",
    },
    CodeInfo {
        code: SPEF_WRITE_UNUSABLE,
        summary: "SPEF written from a stored network that the timer does not use",
        explanation: "`io.write_spef` writes every stored network as it is stored. The timer ignores a stored network that it cannot use (`TIM0423`: a network that does not reach every node, a pin or port without a node) and times the net with the estimate, so the file and the timer differ for that net. The message gives the number of such nets. Severity: note.",
    },
    CodeInfo {
        code: SPEF_WRITE_NO_COUPLING,
        summary: "SPEF without the coupling of stored networks",
        explanation: "The database keeps the coupling of a net to others as a part of the capacitance to ground at each node, so the file that `io.write_spef` writes from stored networks has the whole capacitance and no coupling capacitor. Run `route.extract` with a model file and the parameter `spef` for a file with coupling capacitors. The message gives the number of stored networks in the file. Severity: note.",
    },
    CodeInfo {
        code: SPEF_NET_TWICE,
        summary: "two SPEF nets reach one net of the design",
        explanation: "A net of the SPEF file is found in the design by its name, or by the ports of its `*CONN` when the design names that net after its port. A second net of the file reached the same net of the design, so `io.read_spef` keeps the first and leaves the second out. The message gives the number of such nets, and the first with the two names. Severity: warning.",
    },
    CodeInfo {
        code: SPEF_NET_OTHER_READING,
        summary: "SPEF net found in the other reading of its name",
        explanation: "A name such as `a[3]` is bit 3 of a bus `a` or a scalar whose name is the whole text (an escaped Verilog identifier `\\a[3] `), and tools write it either way: one writes the bus bit `a[3]`, another the scalar `a\\[3\\]` with escaped brackets. `io.read_spef` looks a net up as the bus bit first and then as the scalar of the whole text, each with the bus delimiter of the header and then with `[ ]`, the brackets of the design. A net of the file that is stored on a net of the design in the other reading than the file gives (a bus bit of the file on a scalar of the design, or a scalar of the file on a bus bit) is counted here. When the design has both, the spelling of the file decides: the bus bit for `a[3]`, the scalar for `a\\[3\\]` (the file escaped the delimiters at the end of the name), so neither is counted. The message gives the number of such nets that were stored, and the first with both readings. Severity: note.",
    },
    CodeInfo {
        code: SDC_WRITE_MODE_UNKNOWN,
        summary: "io.write_sdc names a mode the design does not have",
        explanation: "The `mode` parameter of `io.write_sdc` names a mode that no constraint file of the design is in. The message lists the modes of the design. Give one of them. Severity: error.",
    },
    CodeInfo {
        code: SDC_WRITE_MODE_UNNAMED,
        summary: "io.write_sdc needs a mode",
        explanation: "The design has constraint files in more than one mode, and an SDC file holds the constraints of one. The message lists the modes. Name one with the `mode` parameter. Severity: error.",
    },
    CodeInfo {
        code: DEF_SUPPLY_PINS_UNCONNECTED,
        summary: "supply pins of cells that the DEF file leaves unconnected",
        explanation: "The special nets of the DEF file connect the supply pins of the cells by name with `( * pin )`. Some power or ground pins of the placed cells have a name that no such connection gives, for example the bulk pins of a cell. They stay unconnected: the rule checker treats all of them as one floating power or ground group. One note per read, with the count of pins and the pin names. Connect them in the file, or ignore the note when the cell pins are meant to float. Severity: note.",
    },
    CodeInfo {
        code: SDF_WRITE_MODES,
        summary: "io.write_sdf needs a mode",
        explanation: "The scenarios of the design are in more than one mode and `io.write_sdf` was not given a `mode`. One SDF file holds the delays and checks of one mode (the timer times one mode at a time), in the corners that `min_corner`, `typ_corner` and `max_corner` name. The message lists the modes of the scenarios. Name one with `mode` and write one file for each. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_UNKNOWN,
        summary: "design.block names no definition",
        explanation: "`design.block` was given a name that no module of the Word IR and no module of the design comes from. A module comes from a definition when it is named like it, or has a copy link to it (another parameter set in the Word IR, or a copy made by the `uniquify` stage of `synthesize`). The message names the module. Check the spelling: the name is the RTL name of the module, as `read` and `elaborate` have it. The design is as it was. Severity: error.",
    },
    CodeInfo {
        code: WORD_NO_GOLDEN,
        summary: "the design holds no frozen Word IR",
        explanation: "`io.write_word` and `io.write_lean` read the frozen copy of the Word IR that `elaborate` writes, and the design has none. Run `elaborate` first. `io.write_lean` also takes a Word IR text file in `word`. Severity: error.",
    },
];
