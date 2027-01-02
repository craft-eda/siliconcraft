//! The diagnostic codes of this crate (`EQV0300` to `EQV0399`).

use craft_api::diag::{Code, CodeInfo};

/// A width does not fit.
pub const EQV0301: Code = Code::error("EQV0301");
/// A signal has two drivers.
pub const EQV0302: Code = Code::error("EQV0302");
/// A combinational loop.
pub const EQV0303: Code = Code::error("EQV0303");
/// A signal is read but not driven.
pub const EQV0304: Code = Code::error("EQV0304");
/// An id names nothing.
pub const EQV0305: Code = Code::error("EQV0305");
/// The hierarchy is recursive.
pub const EQV0306: Code = Code::error("EQV0306");
/// An op has the wrong number of operands.
pub const EQV0307: Code = Code::error("EQV0307");
/// An instance connection does not match the ports of its callee.
pub const EQV0308: Code = Code::error("EQV0308");

/// A module has two ports with the same name.
pub const EQV0309: Code = Code::error("EQV0309");
/// A declared name holds another number of bits than its signal, register or latch.
pub const EQV0310: Code = Code::error("EQV0310");
/// An x or z is used where IEEE 1364.1-2002 clause 5.5 does not allow it.
pub const EQV0311: Code = Code::error("EQV0311");

/// A select form does not fit its op.
pub const EQV0312: Code = Code::error("EQV0312");

/// A select with overlapping wildcard labels tests too many possibly-x selector bits.
pub const EQV0313: Code = Code::error("EQV0313");

/// The loop check passed a bound before it could decide a cycle through an instance.
pub const EQV0321: Code = Code::error("EQV0321");

/// A latch is not in the standard clock gate form.
pub const EQV0314: Code = Code::error("EQV0314");

/// Clock `none`, but the design has a register, a latch or a clock gate.
pub const EQV0315: Code = Code::error("EQV0315");

// `EQV0316` (a clock is read as data) is retired and never reused: such a clock has a level.

/// A register or a clock gate is on another clock or another edge.
pub const EQV0317: Code = Code::error("EQV0317");

/// In a design that is encoded alone a clock reaches a clock input through logic other than a recognised clock gate.
pub const EQV0318: Code = Code::error("EQV0318");

/// The clock port is not a one-bit input port of the top module.
pub const EQV0319: Code = Code::error("EQV0319");

/// The encoder gave up on a design (a bug or a missing piece).
pub const EQV0320: Code = Code::error("EQV0320");

/// The asynchronous reset of a register depends on the register's own output.
pub const EQV0322: Code = Code::error("EQV0322");

/// A port of the top module, or a pin of a paired library cell instance, is on one side only.
pub const EQV0323: Code = Code::error("EQV0323");

/// A port or a pin has another width on the two sides.
pub const EQV0324: Code = Code::error("EQV0324");

/// A library cell instance cannot be paired by name.
pub const EQV0325: Code = Code::error("EQV0325");

/// A reset port is not a one-bit input of a top module.
pub const EQV0326: Code = Code::error("EQV0326");

/// Paired library cell instances are different cells.
pub const EQV0327: Code = Code::error("EQV0327");

/// An instance name is bound twice on one side.
pub const EQV0328: Code = Code::error("EQV0328");

/// Resets are given, but the clock is `none`.
pub const EQV0329: Code = Code::error("EQV0329");

/// A reset names the clock port.
pub const EQV0330: Code = Code::error("EQV0330");

/// A reset is named twice.
pub const EQV0331: Code = Code::error("EQV0331");

/// Two instances of a module share a name.
pub const EQV0332: Code = Code::error("EQV0332");

/// A three-state driver is on a net that also has a plain driver.
pub const EQV0333: Code = Code::error("EQV0333");
/// A clock gate cell whose Liberty lacks the clock, enable or out pin attribute.
pub const EQV0334: Code = Code::error("EQV0334");
/// The pin directions of a cell differ between gold and impl.
pub const EQV0335: Code = Code::error("EQV0335");
/// The function of a library cell cannot be blasted into a model module.
pub const EQV0336: Code = Code::error("EQV0336");
/// A sequential element of a library cell has no form in the model.
pub const EQV0337: Code = Code::error("EQV0337");
/// A flip-flop of a library cell has both clear and preset.
pub const EQV0338: Code = Code::error("EQV0338");
/// A gold register bit is in more than one start pair.
pub const EQV0339: Code = Code::error("EQV0339");
/// A start pair names a register bit without a free start.
pub const EQV0340: Code = Code::error("EQV0340");
/// A cycle without instances passed a bound of the loop check.
pub const EQV0341: Code = Code::error("EQV0341");
/// A latch of a library cell has no model form.
pub const EQV0342: Code = Code::error("EQV0342");
/// A flip-flop of a library cell needs its second state variable to hold its own value.
pub const EQV0343: Code = Code::error("EQV0343");
/// A clock pin of a library cell that is not modelled is not on the clock of the run.
pub const EQV0344: Code = Code::error("EQV0344");
/// A clock pin of a library cell that is not modelled is not bound.
pub const EQV0345: Code = Code::error("EQV0345");
/// The clock is `none`, but a library cell that is not modelled has a clock pin.
pub const EQV0346: Code = Code::error("EQV0346");
/// A bus of a library cell that is not modelled does not run down to bit 0.
pub const EQV0347: Code = Code::error("EQV0347");
/// The `type` group of a bus of a library cell that is not modelled does not number its members.
pub const EQV0349: Code = Code::error("EQV0349");
/// The wires of the two designs differ.
pub const EQV0350: Code = Code::error("EQV0350");
/// A wire of the model is not valid.
pub const EQV0351: Code = Code::error("EQV0351");
/// A flat wire of a design has more than one driver.
pub const EQV0352: Code = Code::error("EQV0352");
/// An instance name of an RTL or Word IR design contains the hierarchy separator `/`.
pub const EQV0353: Code = Code::error("EQV0353");
/// An instance name is empty or has an empty part.
pub const EQV0354: Code = Code::error("EQV0354");
/// A port is named twice in the constants or in the ignored outputs of a miter.
pub const EQV0355: Code = Code::error("EQV0355");
/// A constant port is the clock or a reset port.
pub const EQV0356: Code = Code::error("EQV0356");
/// A constant port is an input of neither top module.
pub const EQV0357: Code = Code::error("EQV0357");
/// A constant port is wider than one bit.
pub const EQV0358: Code = Code::error("EQV0358");
/// An ignored output is not an output of the implementation only.
pub const EQV0359: Code = Code::error("EQV0359");
/// An input of the implementation only is free and a compared output depends on it.
pub const EQV0360: Code = Code::error("EQV0360");
/// A clock pin of a paired library cell instance is on two clock ports in the two designs.
pub const EQV0365: Code = Code::error("EQV0365");
/// A clock pin of a paired library cell instance is on two waves of one clock port in the two designs.
pub const EQV0366: Code = Code::error("EQV0366");
/// A bit of an output port is not the same clock in the two designs.
pub const EQV0367: Code = Code::error("EQV0367");
/// The enable of a clock gate reads the clock that the gate is on.
pub const EQV0369: Code = Code::error("EQV0369");
/// A clock pin of a cell or an output port is on a clock behind a gate that is on the closing edge of a gated clock.
pub const EQV0370: Code = Code::error("EQV0370");
/// A pin of a library cell instance is not a pin of the function of the cell.
pub const EQV0371: Code = Code::error("EQV0371");
/// A library cell with a function is on a wire of `inout` ports.
pub const EQV0372: Code = Code::error("EQV0372");
// `EQV0364` (a register on the falling edge of a gated clock) and `EQV0368` (a clock gate on a clock that rises
// when a gated clock falls) are retired and never reused: both are encoded.

/// Two occurrences of one netlist content have Gold modules of different content.
pub const EQV0361: Code = Code::error("EQV0361");
/// An occurrence of a netlist module has no Gold module at its path.
pub const EQV0362: Code = Code::error("EQV0362");
// `EQV0363` (the module hierarchy of a model cannot be walked) is retired and never reused: a
// module id that names nothing is `EQV0305` and a recursive hierarchy is `EQV0306`.

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EQV0301,
        summary: "width mismatch in the model",
        explanation: "A signal, an operand, a register field, a constant or an instance \
                      connection has a width that the model rules do not allow, such as the two \
                      operands of an add with different widths, a register whose data input is \
                      narrower than its stored value, or a signal of width 0. The message \
                      names the module, the item and both widths. Fix the mapping that built the model. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0302,
        summary: "signal with two drivers",
        explanation: "A signal of a module is driven twice: by input ports, node results, \
                      register or latch outputs, gated clocks or instance outputs. Every signal \
                      has exactly one driver. The message names the module, the signal and the \
                      drivers. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0303,
        summary: "combinational loop in the model",
        explanation: "The signals of a module depend on each other through nodes, gated clocks \
                      and instances without passing a register or a latch, and a cycle of bits \
                      exists: every cycle of words is decided at bit level, by the bit \
                      dependencies of each node and of the callee of each instance (of a \
                      library cell, its listed dependencies, else every input). A cycle of \
                      words that is not a cycle of bits is no loop. The message lists the bits \
                      of the loop. A loop has no value in a step, so the model is refused. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0304,
        summary: "signal read but not driven",
        explanation: "A signal that an operand, a register field, an output port or an instance \
                      input reads has no driver. The message names the module, the signal and \
                      its first reader. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0305,
        summary: "model id names nothing",
        explanation: "A signal id, a module id or the top module of a model is outside the \
                      table it indexes. The message names the module, the item and the id. This \
                      is a bug in the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0306,
        summary: "recursive module hierarchy",
        explanation: "A module instantiates itself, directly or through other modules. The \
                      message gives the chain of module names. A model has a finite hierarchy. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0307,
        summary: "wrong operand count in the model",
        explanation: "An op has a number of operands that its rule does not allow, such as an \
                      add with three operands or a concat with none. The message names the \
                      module, the node, the op and both counts. Fix the mapping that built the \
                      model. Severity: error.",
    },
    CodeInfo {
        code: EQV0308,
        summary: "instance connection does not match the callee",
        explanation: "An instance of a module of the model binds a port that the callee does \
                      not have, binds a port twice, leaves a port of the callee unbound or binds \
                      it with the other direction. The message names the module, the instance \
                      and the port. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0309,
        summary: "two ports of a module share a name",
        explanation: "Two ports of a module, inputs or outputs, have the same declared name. \
                      Instances and the pairing of the top ports bind by name, so a name must \
                      name one port. The message names the module, the name and both port \
                      positions. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0310,
        summary: "declared name holds another number of bits than its item",
        explanation: "The declared name of a signal, a register or a latch holds a number of \
                      bits that differs from the width of the item, or more than 2^64 bits. The \
                      message names the module, the item, its width and the number of bits of \
                      the name. Fix the mapping that built the model. Severity: error.",
    },
    CodeInfo {
        code: EQV0311,
        summary: "z reaches logic other than a three-state driver, or an x or z label bit \
                  has no wildcard",
        explanation: "The model has no z rail (IEEE 1364.1-2002 5.5, p. 13): a z may only be a \
                      primary that infers a three-state driver or, as a wildcard, a bit of a \
                      `casez`, `casex` or `case inside` label or of the constant right operand \
                      of `==?` and `!=?`. Two uses are refused. First, a z reaches an operand of \
                      logic other than a three-state driver: an operator, a condition, the \
                      data of a conditional or a select, a select selector, a dynamic slice \
                      index, the enable or data of a three-state driver, the input of a \
                      library cell, or the data or a control of a register, a latch or a clock \
                      gate. A z comes from a three-state driver, which is followed exactly \
                      through copies, concatenations and slices of its net, or from a constant \
                      with a z bit that reaches more than wildcard label bits; when the design \
                      has such a constant, every input of a module counts as a z source. \
                      Second, a bit of a select label that a constant x or z reaches is \
                      not covered by the wildcard mask of its item. The message names the \
                      module node, the op, the operand or the item and the lowest bit; for \
                      the data or a control of a register, a latch or a clock gate it names \
                      that item, the input and the lowest bit. Rewrite \
                      the source without the z, or cover the label bit with a wildcard. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0312,
        summary: "select form does not fit the op",
        explanation: "A two-way mux has the Case form, or an n-way select has the Cond or If \
                      form. A `case` is one n-way select, never a chain of two-way muxes: the \
                      chain merges branches that the selector cannot reach. The message names \
                      the module, the node and the form. Fix the mapping that built the model. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0313,
        summary: "select with too many overlapping wildcard labels and possibly-x bits",
        explanation: "A `casez`, `casex` or `case inside` has a group of labels that may \
                      overlap (labels that are not constant, or constant labels that agree on \
                      every bit that both test). The blaster decides such a group for each value \
                      of the possibly-x selector bits that it tests, or from the sets of labels \
                      that overlap, and the group has more of both than it takes. Labels that do \
                      not overlap have no limit. The message names the module node, the number \
                      of labels in the group, the number of bits and the two limits. Make the \
                      labels disjoint or reset the selector so that it is never x. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0321,
        summary: "loop check bound exceeded",
        explanation: "A signal of a module depends on itself through an instance at word \
                      level, and the check for a cycle of bits passed a bound before it could \
                      decide: a bit graph of more than 2^27 nodes or 2^27 edges, or the \
                      summary of a callee (the output bits that each input bit reaches) of \
                      more than 2^26 words of 8 bytes. An instance whose callee has no exact \
                      summary is read as every input in every output; a cycle that passes such \
                      an instance is undecided, and a cycle that does not is decided as usual. \
                      The model may or may not have a loop. The message names the module, the \
                      bound that was passed and the signals or bits of the cycle. Split the \
                      module or the callee, or cut the cycle with a register. Severity: error.",
    },
    CodeInfo {
        code: EQV0314,
        summary: "latch is not in the standard clock gate form",
        explanation: "The check accepts a latch only as the latch of a clock gate: it is transparent \
                      while its clock is low, its data is the gate enable, and its output is read \
                      only by `and` nodes whose other operand is that same clock; each such `and` \
                      output is a gated clock. The clock can be a clock of the run, a gated clock or \
                      the inverse of one, and it has to rise at an edge that the run has. Any other \
                      latch is refused, including a latch that is transparent while its clock is \
                      high, a latch whose output is read as data, and a data latch. The message \
                      names the latch, its module (for a latch of a library cell, the cell) and the \
                      module path (for a library cell, the instance). Write the gate in the standard \
                      form or use a clock gate cell. Severity: error.",
    },
    CodeInfo {
        code: EQV0315,
        summary: "clock none, but the design has sequential items",
        explanation: "The clock was given as `none`, which means the design is purely \
                      combinational, but the design (with its instances) has a register, a \
                      latch or a clock gate. The message names the first of each kind and \
                      their numbers. Name the clock port, or remove the sequential items. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0317,
        summary: "register or clock gate on another clock or edge",
        explanation: "A register or a clock gate is not clocked by a clock of the run or \
                      by a clock gated from it, or a register is clocked on another edge \
                      than those given for its clock. The message names the module path, the \
                      first item on the net, the input port that clocks it when there is one, and \
                      the reason. Name every clock port and edge that the design uses. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0318,
        summary: "clock reaches a clock input through logic other than a clock gate",
        explanation: "A node other than wiring, an inverter or the `and` of a standard clock gate \
                      reads the clock or a gated clock, and its result clocks a register, a clock \
                      gate or a latch. One design encoded alone has no edges for a clock that its \
                      logic makes. The check of two designs has them. The message names the module \
                      path and the node. Severity: error.",
    },
    CodeInfo {
        code: EQV0319,
        summary: "clock port not found or not one bit",
        explanation: "The port named as the clock is not an input port of the top module or a \
                      bit of one (`port[2]`, where bit 0 is the least significant bit), or \
                      it is not one bit wide. The message names the port and the reason. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0320,
        summary: "the encoder gave up on the design",
        explanation: "A blaster or the sequential encoder returned an internal refusal: a \
                      bug or a part of the encoder that is not written yet, never a property \
                      of the design that the user can fix. The message names the stage and \
                      what happened. Severity: error.",
    },
    CodeInfo {
        code: EQV0322,
        summary: "asynchronous reset depends on its own register",
        explanation: "The asynchronous reset of a register is computed from the output of \
                      the same register, or of registers whose resets depend on each other, \
                      through combinational logic only. The output of a register with an \
                      asynchronous reset shows the reset value while the reset is \
                      active, so such a path is a combinational loop that the verifier does \
                      not see (it takes a register as a cut). The message names the \
                      registers and the number of nodes in the loop. Break the loop with a \
                      register in the reset path. Severity: error.",
    },
    CodeInfo {
        code: EQV0323,
        summary: "port or pin on one side only",
        explanation: "The miter pairs the ports of the two top modules by the text of the \
                      port name and its direction, and the input pins of a library cell \
                      instance that both sides have by the text of the pin name. A \
                      port or an input pin of one side has no partner on the other. The clock \
                      port is not paired, and an output pin of a cell may be open on one \
                      side. The message names the port or the pin, the instance for \
                      a pin, and the side that has it. Make both sides declare the same \
                      ports. Severity: error.",
    },
    CodeInfo {
        code: EQV0324,
        summary: "port or pin width differs between the sides",
        explanation: "A port of the top module, or a pin of a library cell instance, has \
                      another number of bits in gold than in impl. Ports are paired by name \
                      and by value-bit position, so a width difference has no meaning and is \
                      refused. The message names the port or the pin and both widths. Make \
                      both sides declare the same width. Severity: error.",
    },
    CodeInfo {
        code: EQV0325,
        summary: "library cell instance has no partner",
        explanation: "Library cell instances of the two sides are paired by the instance \
                      name with its path. An instance of one side has no instance of that \
                      name on the other side, so the shared cell outputs would not mean one \
                      cell. The message names the instance and the side that has it. Give \
                      both sides the same cell instances. A cell that cannot change a logic \
                      value (`EQV0042`) needs no partner. A cell whose function the check \
                      cannot model needs one, and the reason follows as an error of its own \
                      (`EQV0336` to `EQV0338`, `EQV0342`, `EQV0343`). Severity: error.",
    },
    CodeInfo {
        code: EQV0326,
        summary: "reset port is not a one-bit input of a top module",
        explanation: "A reset of the run names a port that is not an input port of the top \
                      module of one side, or whose width is not one bit on one side. The \
                      message names the port, the side and the reason. Name an existing \
                      one-bit input. Severity: error.",
    },
    CodeInfo {
        code: EQV0327,
        summary: "paired instances are different cells",
        explanation: "Two library cell instances with the same name and path on the two \
                      sides stand for different library cells, such as an `AND2` in gold \
                      and an `OR2` in impl. Their outputs would be shared as one free \
                      input, which would hide the difference. The message names the \
                      instance and both cells. Make both sides use the same cell. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0328,
        summary: "instance name bound twice on one side",
        explanation: "Two library cell instances of one side have the same name and path, \
                      whatever pins they connect, or one instance binds a pin twice, so the \
                      instance cannot be paired by name. The message names the side and the \
                      instance, and the pin that is bound twice. Give the instances unique \
                      names. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0329,
        summary: "resets given, but the clock is none",
        explanation: "The run has resets, but its clock is `none`. A reset is forced active \
                      in step 0 by the first-step latch, and a run without a clock has no \
                      step 0 and no latch. Name the clock port, or drop the resets. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0330,
        summary: "reset names the clock port",
        explanation: "A reset of the run names the clock port. The clock is the step and is \
                      not an input, so it cannot be forced. The message names the port. \
                      Name another port. Severity: error.",
    },
    CodeInfo {
        code: EQV0331,
        summary: "reset named twice",
        explanation: "The same port is named twice in the resets of the run, possibly with \
                      two active levels, so its forced level would be ambiguous. The \
                      message names the port. Name each reset port once. Severity: error.",
    },
    CodeInfo {
        code: EQV0332,
        summary: "two instances of a module share a name",
        explanation: "Two instances of one module, of modules or of library cells, have the \
                      same instance name. The flattened paths and the pairing of library \
                      cell instances in the miter are built from instance names, so a name \
                      must name one instance. The message names the module, the name and \
                      both instance positions. Fix the mapping that built the model. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0333,
        summary: "three-state driver on a net with a plain driver",
        explanation: "A net is driven by a three-state driver and by a driver that is not \
                      one (a continuous assignment, a gate or a port that is always \
                      driven). IEEE 1800-2023 6.6.1 resolves the drivers of a net, but a \
                      plain driver has no off state, so the net is a bus conflict whenever \
                      the three-state driver is on with another value, and the model does \
                      not decide which tool resolves it. The message names the module, the \
                      resolution node and the operand. Give every driver of the net a \
                      three-state enable. Severity: error.",
    },
    CodeInfo {
        code: EQV0334,
        summary: "clock gate cell without its clock, enable or out pin",
        explanation: "A cell of the Liberty library has `clock_gating_integrated_cell` in a \
                      style the checker models (`latch_posedge` or `latch_posedge_precontrol`, \
                      with an optional `_obs` suffix), but it does not mark exactly one input \
                      with `clock_gate_clock_pin`, one input with `clock_gate_enable_pin` and \
                      one output with `clock_gate_out_pin`, or it marks several inputs with \
                      `clock_gate_test_pin`. The gated clock cannot be built from the cell. \
                      The message names the cell and the pin attribute. Fix the library. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0335,
        summary: "cell pin directions differ between gold and impl",
        explanation: "Two paired instances of one library cell have a pin of the same name \
                      that is an input on one side and an output on the other. Gold takes the \
                      directions from the Liberty library and impl from the library module of \
                      the Word IR text, so one of them describes another cell. The message \
                      names the instance and the pin. Make both sides use the same library. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0336,
        summary: "library cell function cannot be blasted",
        explanation: "The checker builds a model module from the `function` and \
                      `three_state` attributes of a library cell, and cannot do it for this \
                      cell: the library has no such cell, an expression does not parse, the \
                      cell has a function (on a pin or a bus) and a bus or bundle group, or a \
                      statetable group (a cell without any function, bus or not, is a black \
                      box and needs no module), a function names something that is not an \
                      input pin or a state variable it may read, or an output pin has no \
                      function next to outputs that have one. An instance of such a cell is \
                      a black box that is paired by its name, and it has no partner in the \
                      other design (`EQV0325`) or another cell as its partner (`EQV0327`). The \
                      message names the cell and the reason. Fix the library, or keep the \
                      instance in both designs. Severity: error.",
    },
    CodeInfo {
        code: EQV0337,
        summary: "library cell flip-flop has no model form",
        explanation: "The `ff` group of a library cell is not one the model holds: a \
                      two-stage flip-flop with `clocked_on_also`, a `clocked_on` that is neither a pin \
                      nor the inverse of a pin, a missing `clocked_on` or `next_state`, or a \
                      second state variable read in `next_state`, `clear` or `preset`. The \
                      message names the cell and the reason. Severity: error.",
    },
    CodeInfo {
        code: EQV0338,
        summary: "flip-flop with clear and preset has no buildable override value",
        explanation: "A flip-flop of a library cell has both `clear` and `preset`, and the \
                      value it takes while both are active is not one the model can build: \
                      `clear_preset_var1` is missing (it is always needed, since variable1 is \
                      the register's own stored output); `clear_preset_var1`, or \
                      `clear_preset_var2` when an output reads the second state variable, is \
                      `N` or `T`, which needs the register's own current value from inside its \
                      own asynchronous override; or `clear_preset_var2` is missing while an \
                      output reads the second state variable. The message names the cell and \
                      the attribute. Fix the Liberty cell, or keep the instance in both designs. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0339,
        summary: "gold register bit paired twice",
        explanation: "A gold register bit is in more than one start pair of the miter. A gold \
                      bit starts at the start of one impl bit (rule \"paired start\"); two \
                      impl bits would tie their starts together, which the claim does not \
                      allow. The message names the bit. Two gold bits may share one impl bit. \
                      This is a bug of the caller that made the pairs. Severity: error.",
    },
    CodeInfo {
        code: EQV0340,
        summary: "start pair on a register without a free start",
        explanation: "A start pair names a bit of a register that has an initial value (a \
                      two-state register starts at 0), or a bit that the design does not \
                      have. Only a free start can be shared. The message names the register \
                      and the bit. This is a bug of the caller that made the pairs. \
                      Severity: error.",
    },
    CodeInfo {
        code: EQV0341,
        summary: "loop check bound exceeded on a cycle without instances",
        explanation: "A signal of a module depends on itself at word level through nodes \
                      and gated clocks, with no instance on the cycle, and the bit graph of the \
                      cycles of the module passed a bound before the check could decide: more \
                      than 2^27 nodes or 2^27 edges. The model may \
                      or may not have a loop. The message names the module, the bound that was \
                      passed and the signals of the cycle. Split the module or cut the cycle \
                      with a register. Severity: error.",
    },
    CodeInfo {
        code: EQV0342,
        summary: "library cell latch has no model form",
        explanation: "The `latch` group of a library cell is not one the model holds: a \
                      missing `enable` or `data_in`, an `enable_also`, both `clear` and \
                      `preset`, a state variable read in `enable`, `data_in`, `clear` or \
                      `preset`, or a first state variable that is not a latch name. The model latch is transparent while `enable` is 1 and takes \
                      `data_in`; `clear` and `preset` act at their level (Liberty Reference \
                      Manual, latch group). The message names the cell and the reason. A latch \
                      that builds is still accepted by the one-clock encoder only in the \
                      standard clock gate form (`EQV0314`). Severity: error.",
    },
    CodeInfo {
        code: EQV0343,
        summary: "flip-flop second state variable must hold its own value",
        explanation: "A flip-flop of a library cell has both `clear` and `preset`, an output \
                      reads the second state variable, and the pair (`clear_preset_var1`, \
                      `clear_preset_var2`) is not (H, L) or (L, H). While both controls are \
                      active the two state variables take those values. When both release \
                      with no clock edge, the second variable keeps its own value until the \
                      next event (Liberty Reference Manual, Tables 10 and 11). The model \
                      stores only the first variable and reads the second as its complement, \
                      which is the held value only for (H, L) and (L, H). The message names \
                      the cell and the pair. Fix the Liberty cell, or keep the instance in \
                      both designs. Severity: error.",
    },
    CodeInfo {
        code: EQV0344,
        summary: "clock pin of a library cell is not on a clock of the run",
        explanation: "A clock pin (`clock : true`) of a library cell that is not modelled, such as a \
                      memory view, is not one bit that is a clock of the run, a clock gated from it \
                      or the inverse of one. Such a pin takes no value in a step; it stands for the \
                      edges of the clock, so both sides must give the cell those edges. The message \
                      names the instance and the pin. Connect the pin to a clock of the run, or name \
                      its clock. Severity: error.",
    },
    CodeInfo {
        code: EQV0345,
        summary: "clock pin of a library cell is not bound",
        explanation: "A clock pin (`clock : true`) of a library cell that is not modelled, \
                      such as a memory view, is left open by its instance. The pin is no \
                      property, so an open pin would let one side give the cell no edge at all \
                      while the other does. The message names the instance and the pin. Bind \
                      the pin to a clock of the run. Severity: error.",
    },
    CodeInfo {
        code: EQV0346,
        summary: "library cell with a clock pin under clock none",
        explanation: "The clock of the run is `none`, but an instance of a library cell that \
                      is not modelled has a clock pin (`clock : true`), so the cell has a state \
                      the run has no step for. The message names the instance and the pin. \
                      Name the clock and its edge. Severity: error.",
    },
    CodeInfo {
        code: EQV0347,
        summary: "bus of a library cell does not run down to bit 0",
        explanation: "A connection binds a bus of a library cell that is not modelled whose \
                      `type` group does not run from the most significant bit down to bit 0 \
                      (`bit_from` = width - 1, `bit_to` = 0; Liberty Reference Manual \
                      R-2020.09, p. 91). \
                      Bit `k` of the value is the member `k`, so only such a bus is read. The \
                      message names the cell and the bus. Severity: error.",
    },
    CodeInfo {
        code: EQV0350,
        summary: "the wires of the two designs differ",
        explanation: "A wire is a pad wire: it joins `inout` ports and pins and, at most, the output pin of a cell that drives it and the input pins of cells that read it (loads). Each side is flattened through the `inout` ports of its modules, and each wire is the set of its leaves: the `inout` ports of the top, and the pins of the cells by instance path, pin and bit, with their role. The names of the wires do not count. The two sets of wires must be equal. The message names the first wire that differs and the leaf that is missing on one side or extra on the other. This check is the checker's own bookkeeping, like the split into claims; the verdict is `different`. Severity: error.",
    },
    CodeInfo {
        code: EQV0352,
        summary: "wire with several drivers",
        explanation: "A wire of a design, flattened through the `inout` ports of its modules, has more than one driver: the output pins of cells in different modules that a parent joins. The wires of one module have at most one each, so only the flat wire shows it. The message names the side, the number and the drivers by their path from the top. The design is refused, because two drivers on a pad wire are tri-state logic. Severity: error.",
    },
    CodeInfo {
        code: EQV0351,
        summary: "wire of the model not valid",
        explanation: "A wire of the model names a module, instance or pin that is not there: the position of an instance past the instances of its module, a member of the kind `pin` on an instance of a module that is not a library cell where a driver or a load is meant, or a wire with no member. The mapping of a design made it, so the mapping is wrong. The message names the module. Severity: error.",
    },
    CodeInfo {
        code: EQV0353,
        summary: "instance name of an RTL or Word IR design contains the separator",
        explanation: "The name of an instance of an RTL or Word IR design contains `/`. A netlist reads `/` as the separator of an instance path, so the name `a/b` of an instance would pair with the instance `b` inside the instance `a` of the other design. The design is refused instead of paired by accident. The message names the instance. Rename the instance. Severity: error.",
    },
    CodeInfo {
        code: EQV0354,
        summary: "instance name has an empty part",
        explanation: "The name of an instance is empty, or the name of an instance of a netlist has an empty part (`/a`, `a//b`, `a/`). A netlist name is read as a path of instance names separated by `/`, and an empty part names nothing. The message names the instance. Severity: error.",
    },
    CodeInfo {
        code: EQV0355,
        summary: "port named twice in a list",
        explanation: "A port is named twice in `equiv.constants` or in \
                      `equiv.ignore_outputs`. The message names the port and the list. Name \
                      each port once. Severity: error.",
    },
    CodeInfo {
        code: EQV0356,
        summary: "constant on the clock or a reset port",
        explanation: "A constant (`equiv.constants`) names the clock port or a reset port of \
                      the run. The clock is the step of the run and a reset is forced by the \
                      reset phase, so neither can be held at a value of its own. The message \
                      names the port. Severity: error.",
    },
    CodeInfo {
        code: EQV0357,
        summary: "constant on a port that is no input",
        explanation: "A constant (`equiv.constants`) names a port that is an input of neither \
                      the top module of gold nor the top module of the implementation, so \
                      nothing would be held. The message names the port. Check the spelling \
                      and that the port is an input, not an output. Severity: error.",
    },
    CodeInfo {
        code: EQV0358,
        summary: "constant on a port wider than one bit",
        explanation: "A constant (`equiv.constants`) names an input port that has more than one \
                      bit on one side. A constant is one value, 0 or 1, and the run does not \
                      choose a value for each bit. The message names the port, the side and \
                      the width. Hold the bits as ports of one bit each. Severity: error.",
    },
    CodeInfo {
        code: EQV0359,
        summary: "ignored output is not an output of the implementation only",
        explanation: "An output named in the ignored outputs (`equiv.ignore_outputs`) is an \
                      output of gold as well, or the implementation has no such output. Only \
                      an output that gold has not may be left out of the comparison, so that \
                      no output that both sides have is hidden by mistake. The message names \
                      the port and which of the two it is. Severity: error.",
    },
    CodeInfo {
        code: EQV0360,
        summary: "input only in the implementation is read",
        explanation: "An input port that only the implementation has is not held by \
                      `equiv.constants`, and a compared output depends on it under the held \
                      inputs. The designs would be compared for every value of the port, and \
                      gold has no such port. The message names the port. Hold the port in \
                      `equiv.constants`, or hold other ports so that it is not read (a scan \
                      in is read only while the scan enable is 1). Severity: error.",
    },
    CodeInfo {
        code: EQV0349,
        summary: "bus type of a library cell does not number its members",
        explanation: "A connection binds a bus of a library cell that is not modelled whose \
                      `type` group does not give the member numbers: `bit_from` or `bit_to` \
                      is missing or not a whole number, `bit_width` differs from the range \
                      they give, or `downto` contradicts their order (Liberty Reference \
                      Manual R-2020.09, p. 91), or the bus names no `type` group the cell or \
                      its file defines. The check takes no default for the numbers. The \
                      message names the cell, the bus and the reason. Severity: error.",
    },
    CodeInfo {
        code: EQV0361,
        summary: "occurrences of one netlist content have Gold modules of different content",
        explanation: "The checker groups the modules of the netlist by content and pairs each group with the Gold module at the path of its first occurrence. Another occurrence of the same netlist content has a Gold module there whose content is not equal to the first one, so one proof of the group would not hold for both. The message names the netlist module, the two paths and the two Gold modules. Severity: error.",
    },
    CodeInfo {
        code: EQV0362,
        summary: "netlist occurrence without a Gold module at its path",
        explanation: "A module of the netlist is instantiated at a path where Gold has no module instance, so the group of the module has no Gold reference there. The message names the module and the path. Severity: error.",
    },
    CodeInfo {
        code: EQV0365,
        summary: "clock pin of a library cell is on two clocks in the two designs",
        explanation: "A clock pin (`clock : true`) of a library cell that is not modelled, \
                      such as a memory view, is on one clock port in gold and on another one in \
                      impl. The check reads the outputs of the cell as one value for both \
                      designs, which is right only when the cell sees the same edges in both. \
                      The message names the instance, the pin and the two ports. Connect the pin \
                      to the clock that gold gives it. Severity: error.",
    },
    CodeInfo {
        code: EQV0366,
        summary: "clock pin of a library cell has another phase or gate in the two designs",
        explanation: "A clock pin (`clock : true`) of a library cell that is not modelled comes from \
                      one clock port in both designs, but not with the same wave: one design inverts \
                      the clock and the other one does not, or the clock gates on the way open at \
                      different edges of the port. The check reads the outputs of the cell as one \
                      value for both designs, which is right only when the cell sees the same edges \
                      in both. Whether the enables of the gates are equal is no part of this code: \
                      that is a compared bit with the name of the pin. The message names the \
                      instance, the pin and the two clocks. Give the pin the clock that gold gives \
                      it. Severity: error.",
    },
    CodeInfo {
        code: EQV0367,
        summary: "output port carries another clock in the two designs",
        explanation: "A bit of an output port of the top module is a clock in one design, and in the \
                      other one it is another clock or no clock: it comes from another clock port, \
                      one design inverts it, the clock gates on the way open at different edges, or \
                      logic drives it. A clock has no value inside a step, so only two outputs with \
                      the same clock can be compared; the bit then stands for the enable of the \
                      gates on the way. The message names the port, the bit and what drives it in \
                      each design. Drive the port with the clock that gold gives it. Severity: \
                      error.",
    },
    CodeInfo {
        code: EQV0369,
        summary: "enable of a clock gate reads the clock of the gate",
        explanation: "Logic reads the level of a clock, and the enable of a clock gate on the same clock \
                      depends on it, or the enable depends on a clock that the design makes and that the gate \
                      is on. The latch of the gate stops to follow its enable at the edge of the \
                      clock, so it holds the enable for the level before the edge, while other readers of \
                      the clock can have the level after it. The check gives all readers of a clock one \
                      level in a step. The message names the gate or its latch. Make the enable from a \
                      register instead of the clock. Severity: error.",
    },
    CodeInfo {
        code: EQV0370,
        summary: "pin or port on a clock that is gated by a clock with a closing edge",
        explanation: "A clock pin of a library cell that is not modelled, or an output port of the top \
                      module, is on a clock behind a gate that opens at the closing edge of another \
                      gated clock. Such a clock goes up and down by two different enables. The check \
                      compares one enable for the clock of a pin or a port, so it cannot say that the clocks \
                      of the two designs are the same there. The message names the instance and the pin, \
                      or the port and the bit. Severity: error.",
    },
    CodeInfo {
        code: EQV0371,
        summary: "library cell instance has a pin that the function of the cell lacks",
        explanation: "The RTL or the Word IR has an instance of a library cell, and the check models \
                      the cell by the function in the Liberty library. The instance binds a pin that \
                      the cell does not have, binds it twice, or binds an input as an output or an \
                      output as an input. This happens when the module that stands for the cell \
                      (`black_boxes`) has other ports than the cell. The message names the instance, \
                      the cell and the pin. Give the module the ports of the cell. Severity: error.",
    },
    CodeInfo {
        code: EQV0372,
        summary: "library cell with a function is on a pad wire",
        explanation: "The RTL or the Word IR has an instance of a library cell that the check models by \
                      its function, such as a buffer or a clock gate, and a pin of it is on a wire of \
                      `inout` ports. Such a wire has no value in the check: only the pins of black boxes, \
                      such as pads, can be on it. The message names the instance and the cell. Connect \
                      the cell to the core side of the pad. Severity: error.",
    },
];
