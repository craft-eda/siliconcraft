//! The diagnostic codes of this crate (`EQV0400` to `EQV0499`).

use craft_api::diag::{Code, CodeInfo};

/// The top module is not in the netlist.
pub const EQV0401: Code = Code::error("EQV0401");
/// The netlist defines a module name twice.
pub const EQV0402: Code = Code::error("EQV0402");
/// A name is used that no declaration of the module declares.
pub const EQV0403: Code = Code::error("EQV0403");
/// The declarations of a module contradict each other or its port list.
pub const EQV0404: Code = Code::error("EQV0404");
// `EQV0405` (a port of a module is bidirectional) is retired and never reused: an `inout` port
// is a wire port, and logic on a wire is `EQV0416`.
/// A select reaches outside the declared range of its net, or runs against it.
pub const EQV0406: Code = Code::error("EQV0406");
/// Two operands of a connection or an assignment have different widths.
pub const EQV0407: Code = Code::error("EQV0407");
/// An instance names a master that is neither a module of the netlist nor a library cell.
pub const EQV0408: Code = Code::error("EQV0408");
/// An instance binds a pin that its master does not have, or binds a pin twice.
pub const EQV0409: Code = Code::error("EQV0409");
/// A net bit has two drivers.
pub const EQV0410: Code = Code::error("EQV0410");
/// A constant is connected to an output pin or stands on the driven side of an assignment.
pub const EQV0411: Code = Code::error("EQV0411");
/// An instance of a clock gate cell does not bind the pins of the gate.
pub const EQV0412: Code = Code::error("EQV0412");
/// A connection of a library cell that is not modelled has another width than its pin or bus.
pub const EQV0413: Code = Code::error("EQV0413");
/// A bit bound one by one is outside the bus of a library cell that is not modelled.
pub const EQV0414: Code = Code::error("EQV0414");
/// A bus of a library cell bound bit by bit is wider than the mapping accepts.
pub const EQV0415: Code = Code::error("EQV0415");
/// Logic reads or drives a bit of a wire.
pub const EQV0416: Code = Code::error("EQV0416");
/// An input pin takes wire bits and other bits.
pub const EQV0417: Code = Code::error("EQV0417");
/// An `inout` pin or port is connected to a constant.
pub const EQV0418: Code = Code::error("EQV0418");
/// A net or an expression is wider than the mapping accepts.
pub const EQV0419: Code = Code::error("EQV0419");
/// An instance of a library cell binds its pins by position.
pub const EQV0420: Code = Code::error("EQV0420");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0401,
        summary: "top module not found in the netlist",
        explanation: "No module of the netlist has the name given as the top. The message \
                      names the module that was asked for. Name a module that the file \
                      defines. Severity: error.",
    },
    CodeInfo {
        code: EQV0402,
        summary: "module defined twice in the netlist",
        explanation: "Two modules of the netlist have the same name, so an instance of that \
                      name does not say which one it means. The message names the module. \
                      Remove or rename one of them. Severity: error.",
    },
    CodeInfo {
        code: EQV0403,
        summary: "net used but not declared",
        explanation: "A connection or an assignment names a net that no declaration of the \
                      module declares. The mapping does not create implicit nets: a name \
                      that is a typing error would otherwise become a new undriven net. The \
                      message names the module and the net. Declare the net. Severity: error.",
    },
    CodeInfo {
        code: EQV0404,
        summary: "contradicting declarations in a module",
        explanation: "One name is declared twice with different ranges or directions, a name \
                      of the port list has no `input` or `output` declaration, a port \
                      declaration names something that the port list does not, or the port \
                      list repeats a name. The message names the module and the name. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0406,
        summary: "select outside the net range",
        explanation: "A bit or part select names an index outside the declared range of the \
                      net, selects a part of a scalar net, or runs in the direction opposite \
                      to the declaration (`a[0:3]` of a net declared `[3:0]`). The message \
                      names the module, the net and the select. Severity: error.",
    },
    CodeInfo {
        code: EQV0407,
        summary: "operand widths differ",
        explanation: "The two sides of an assignment, or the expression of a connection and \
                      the port of the module it binds, have different widths. The mapping \
                      does not extend or truncate: the netlist must state the width it \
                      means. The message names the module and both widths. Severity: error.",
    },
    CodeInfo {
        code: EQV0408,
        summary: "unknown instance master",
        explanation: "An instance names a master that is neither a module of the netlist nor \
                      a cell of the library given to the run: a cell of the Liberty files, or \
                      a tap, a filler or an end cap of the LEF files (`cell_lefs`) that has \
                      supply pins only. Without the cell the mapping does not know the \
                      directions of its pins. The message names the module, the instance and \
                      the master. Give the Liberty file that the netlist was made with, or the \
                      LEF of the cell when no Liberty file has it. Severity: error.",
    },
    CodeInfo {
        code: EQV0409,
        summary: "instance pin not matched by its master",
        explanation: "An instance binds a port that its module does not have, or a pin that \
                      its cell does not list as an input or output (a pin with another \
                      direction is not listed), binds one pin twice, or binds more pins by \
                      position than the module has ports. The message names the module, the \
                      instance and the pin, or the two counts. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0410,
        summary: "two drivers on one net bit",
        explanation: "A net bit is driven twice: by two output pins, by an output pin and an \
                      assignment, by an input port, by a supply net, or by two assignments. \
                      The netlist is not structural in the sense of the mapping, which joins \
                      no drivers (a three-state bus is a driver pair that the netlist writes \
                      as cells, not as shared nets). The message names the module, the net \
                      and bit and the later driver. Severity: error.",
    },
    CodeInfo {
        code: EQV0411,
        summary: "constant on a driven side",
        explanation: "An output pin is connected to a constant, or the left side of an \
                      assignment holds a constant. Nothing is driven by that. The message \
                      names the module and the instance or assignment. Severity: error.",
    },
    CodeInfo {
        code: EQV0412,
        summary: "clock gate instance without the pins of the gate",
        explanation: "An instance of a cell that the Liberty library marks as an integrated \
                      clock gate does not bind its clock, its enable or its gated clock pin \
                      with the direction of the library. The message names the module, the \
                      instance and the pin. Severity: error.",
    },
    CodeInfo {
        code: EQV0413,
        summary: "connection width differs from the pin of a library cell",
        explanation: "An instance of a library cell that is not modelled (a cell without a \
                      function, such as a memory view) binds a pin or a whole bus to an \
                      expression of another width than the pin or bus has in the Liberty \
                      library, or binds one bit of a bus to more than one bit. The mapping \
                      does not extend or truncate. The message names the module, the \
                      instance, the pin and both widths. Severity: error.",
    },
    CodeInfo {
        code: EQV0414,
        summary: "bus bit outside the bus of a library cell",
        explanation: "An instance of a library cell that is not modelled binds a bit of a bus \
                      one by one (`.\\d[9] (x)`) whose index the bus of the Liberty library \
                      does not have. The message names the module, the instance, the bus, the \
                      bit and the width of the bus. Severity: error.",
    },
    CodeInfo {
        code: EQV0415,
        summary: "bus of a library cell too wide",
        explanation: "An instance binds a bus of a library cell bit by bit, and the `type` \
                      group of the bus in the Liberty library gives it more bits than the \
                      widest net the mapping accepts (2^24). The message names the module, \
                      the instance, the bus and its width. Severity: error.",
    },
    CodeInfo {
        code: EQV0416,
        summary: "logic on a wire",
        explanation: "A bit of a wire (a net that touches an `inout` port of a module or an \
                      `inout` pin of an instance) is read or driven by logic: an `assign`, a \
                      port of an instance of a module, or a pin of a library cell that has a \
                      function. A wire joins `inout` ports and pins, the output pin of a \
                      cell that is not modelled drives it and the input pins of such cells \
                      read it; anything else is a tri-state bus, which the mapping does not \
                      read. The message names the module, the instance, the pin and the bit. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0417,
        summary: "pin of a cell takes wire bits and other bits",
        explanation: "An input pin of a library cell that is not modelled is connected to \
                      bits of a wire and to bits that are not on a wire. The pin is a load \
                      of the wire and is no observation point of the logic check, so a pin \
                      that also carries logic bits would leave them unchecked. The message \
                      names the module, the instance and the pin. Severity: error.",
    },
    CodeInfo {
        code: EQV0418,
        summary: "constant on an inout pin",
        explanation: "An `inout` pin of a library cell, or an `inout` port of an instance of a module, is connected to a constant or to a concatenation with a constant bit. A wire joins `inout` ports and pins only: a constant has no wire, so the bit would be left out of the comparison of the wires. The message names the module, the instance and the pin. Severity: error.",
    },
    CodeInfo {
        code: EQV0419,
        summary: "net or expression too wide",
        explanation: "A net is declared with more than 2^24 bits, or an expression (a \
                      select, a constant, a concatenation or a replication) has more. The \
                      mapping keeps one entry for each bit, so it refuses the width before \
                      it allocates by it. The message names the module, the net or the \
                      place of the expression, and the limit. Severity: error.",
    },
    CodeInfo {
        code: EQV0420,
        summary: "library cell bound by position",
        explanation: "An instance of a library cell connects its pins by position. A \
                      Liberty cell has no pin order, so a position names no pin. The \
                      message names the module and the instance. Bind the pins by name \
                      (`.A(a)`). Severity: error.",
    },
];
