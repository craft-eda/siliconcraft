//! The diagnostic codes of this crate.
//!
//! `WRD00xx` are builder codes, `WRD01xx` are verifier codes (`WRD0115` is also the
//! constant overflow of the builder), `WRD02xx` are codes of the text form and `WRD03xx` are
//! codes of the evaluator.

use craft_api::diag::{Code, CodeInfo};

/// An op still has users.
pub const WRD0001: Code = Code::error("WRD0001");
/// An op kind does not fit the form of the op spec.
pub const WRD0002: Code = Code::error("WRD0002");
/// The golden copy cannot be edited.
pub const WRD0003: Code = Code::error("WRD0003");
/// A port op cannot be killed.
pub const WRD0004: Code = Code::error("WRD0004");
/// A width rule is violated.
pub const WRD0101: Code = Code::error("WRD0101");
/// An op has the wrong number of operands.
pub const WRD0102: Code = Code::error("WRD0102");
/// A reference to a missing or dead object.
pub const WRD0103: Code = Code::error("WRD0103");
/// A combinational cycle.
pub const WRD0104: Code = Code::error("WRD0104");
/// A port rule is violated.
pub const WRD0105: Code = Code::error("WRD0105");
/// An instance does not match its module.
pub const WRD0106: Code = Code::error("WRD0106");
/// A region tag is not valid.
pub const WRD0107: Code = Code::error("WRD0107");
/// The op order is not canonical.
pub const WRD0108: Code = Code::error("WRD0108");
/// An attribute is not valid.
pub const WRD0109: Code = Code::error("WRD0109");
/// A one-hot assumption is not proven.
pub const WRD0110: Code = Code::note("WRD0110");
/// A one-hot select is not one-hot.
pub const WRD0111: Code = Code::warning("WRD0111");
/// A module name is not unique.
pub const WRD0112: Code = Code::error("WRD0112");
/// A value does not have exactly one driver.
pub const WRD0113: Code = Code::error("WRD0113");
/// The hierarchy is recursive.
pub const WRD0114: Code = Code::error("WRD0114");
/// A constant does not fit its width.
pub const WRD0115: Code = Code::error("WRD0115");
/// An op has the wrong number of results.
pub const WRD0116: Code = Code::error("WRD0116");
/// A string reference is out of range.
pub const WRD0117: Code = Code::error("WRD0117");
/// A library module holds an op other than its ports.
pub const WRD0118: Code = Code::error("WRD0118");
/// A port form does not fit the kind of its module.
pub const WRD0119: Code = Code::error("WRD0119");
/// A port op is killed.
pub const WRD0120: Code = Code::error("WRD0120");
/// The name of a register, latch or clock gate is not valid.
pub const WRD0121: Code = Code::error("WRD0121");
/// A synchronous reset under the enable without an enable.
pub const WRD0122: Code = Code::error("WRD0122");
/// A wire of an attach list is also read or driven by logic.
pub const WRD0123: Code = Code::error("WRD0123");
/// A wire has more than one driver pin.
pub const WRD0124: Code = Code::error("WRD0124");
/// The members of a wire do not have one width.
pub const WRD0125: Code = Code::error("WRD0125");
/// A bit of an inout port is in no attach entry.
pub const WRD0126: Code = Code::error("WRD0126");
/// A bit is in two attach entries.
pub const WRD0127: Code = Code::error("WRD0127");
/// An instance named by a wire shares its name with another instance.
pub const WRD0128: Code = Code::error("WRD0128");
/// A load pin on a wire is not an input of a cell with a placeholder operand.
pub const WRD0129: Code = Code::error("WRD0129");
/// A flat wire has more than one driver pin.
pub const WRD0130: Code = Code::error("WRD0130");
/// A `word.onehot_mux` has an attribute other than the array-read mark.
pub const WRD0131: Code = Code::error("WRD0131");
/// An op or type is not legal at a stage of the pipeline.
pub const WRD0140: Code = Code::error("WRD0140");
/// An `undef` has more than one use.
pub const WRD0141: Code = Code::error("WRD0141");
/// An array where an op reads or makes integers only.
pub const WRD0142: Code = Code::error("WRD0142");
/// An array type is not valid.
pub const WRD0143: Code = Code::error("WRD0143");
/// The value of a memory is read by an op that is no port op, or not as its memory operand.
pub const WRD0150: Code = Code::error("WRD0150");
/// The memory operand of a port op is not the value of a memory.
pub const WRD0151: Code = Code::error("WRD0151");
/// The write ports of one memory have different clocks.
pub const WRD0152: Code = Code::error("WRD0152");
/// A memory has no name, or a name that another memory of its module has.
pub const WRD0153: Code = Code::error("WRD0153");
/// The result of a memory is not an array type.
pub const WRD0154: Code = Code::error("WRD0154");
/// The priorities of the write ports of one memory do not rise in the order of the ops.
pub const WRD0155: Code = Code::error("WRD0155");
/// An op that is no source of undefined bits has an anchor.
pub const WRD0156: Code = Code::error("WRD0156");
/// Two live ops of one module have one anchor.
pub const WRD0157: Code = Code::error("WRD0157");
/// The name of a memory does not name its bits, or shares a bit with another name.
pub const WRD0158: Code = Code::error("WRD0158");
/// A `word.macc` has fewer than two terms.
pub const WRD0160: Code = Code::error("WRD0160");
/// An operand of a `word.macc` term is wider than the result.
pub const WRD0161: Code = Code::error("WRD0161");
/// An operand of a `word.macc` term is narrower than the result and the term has no extension.
pub const WRD0162: Code = Code::error("WRD0162");
/// A `word.macc` term has an extension and no operand narrower than the result.
pub const WRD0163: Code = Code::error("WRD0163");
/// The shift of a `word.macc` term is not below the result width.
pub const WRD0164: Code = Code::error("WRD0164");
/// A frozen copy holds a `word.macc`.
pub const WRD0165: Code = Code::error("WRD0165");
/// An import does not say what stands for the callee of an instance.
pub const WRD0166: Code = Code::error("WRD0166");
/// A module of an import and the module to use for it have different ports.
pub const WRD0167: Code = Code::error("WRD0167");
/// The modules of a link do not fit together.
pub const WRD0168: Code = Code::error("WRD0168");
/// A syntax error in the text form.
pub const WRD0201: Code = Code::error("WRD0201");
/// A name in the text form is not defined.
pub const WRD0202: Code = Code::error("WRD0202");
/// A name in the text form is defined twice.
pub const WRD0203: Code = Code::error("WRD0203");
/// The header of the text form is missing or not supported.
pub const WRD0204: Code = Code::error("WRD0204");
/// A budget of the text reader is exceeded.
pub const WRD0205: Code = Code::error("WRD0205");
/// A type width in the text form is out of range.
pub const WRD0206: Code = Code::error("WRD0206");
/// The size of an array type in the text form is out of range.
pub const WRD0208: Code = Code::error("WRD0208");
/// A region is declared in the text form and no op uses it.
pub const WRD0207: Code = Code::error("WRD0207");
/// The evaluator reads a value that its caller does not give.
pub const WRD0301: Code = Code::error("WRD0301");
/// A free value of the evaluator does not fit the module.
pub const WRD0302: Code = Code::error("WRD0302");
/// A next-state helper of the evaluator is given an op of another kind.
pub const WRD0303: Code = Code::error("WRD0303");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: WRD0001,
        summary: "op still has users",
        explanation: "An op cannot be killed while a live op reads one of its results. The \
                      message names the op and the user. Redirect the users first, or kill \
                      them. Severity: error.",
    },
    CodeInfo {
        code: WRD0002,
        summary: "op kind does not fit the op spec",
        explanation: "The op spec names an op kind that its form does not build, such as an \
                      n-ary spec with the kind `word.mux`. Use the spec form that belongs to the kind. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0003,
        summary: "the golden copy cannot be edited",
        explanation: "A Word IR with the role golden is a frozen copy, kept to check later \
                      results against. A builder or edit call on it changed nothing. Edit \
                      the working value instead. Severity: error.",
    },
    CodeInfo {
        code: WRD0004,
        summary: "port op cannot be killed",
        explanation: "An `input` or `output` op stays alive. The port index of an input is the position of its operand in every instance of the module, and the index of an output is the position of its result, so a killed port would shift them. The message names the op. Build the module again without the port. Severity: error.",
    },
    CodeInfo {
        code: WRD0101,
        summary: "width rule violated",
        explanation: "The widths of the operands or the result break the rule of the op, or a \
                      width is zero or above the maximum. The message names the rule. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0102,
        summary: "wrong number of operands",
        explanation: "The op has fewer or more operands than its kind takes. The message \
                      gives the count that the kind takes. Severity: error.",
    },
    CodeInfo {
        code: WRD0103,
        summary: "reference to a missing or dead object",
        explanation: "An operand, an operand position, a module or an op that the call names \
                      does not exist, was killed, or (for an operand) belongs to another \
                      module. The message names it. Severity: error.",
    },
    CodeInfo {
        code: WRD0104,
        summary: "combinational cycle",
        explanation: "A loop of ops has no register, latch or clock gate enable on it, so the value has no defined order. The message lists the ops of one cycle in ID order. The search is by bit: bits of one vector that depend on each other in a line, such as the fields of a struct port, are not a loop, and an instance counts as the bit paths of its module. Break the loop with a register. Severity: error.",
    },
    CodeInfo {
        code: WRD0105,
        summary: "port rule violated",
        explanation: "Two live ports of one module have the same name, as inputs or outputs. \
                      The message names the two ops. Severity: error.",
    },
    CodeInfo {
        code: WRD0106,
        summary: "instance does not match its module",
        explanation: "An instance does not match the ports of its module: the callee is not \
                      live, the number of arguments differs from the number of inputs, an \
                      argument has another width than its input, the number of results differs \
                      from the number of outputs, or a result has another width than its \
                      output. The message names the instance and the port. Severity: error.",
    },
    CodeInfo {
        code: WRD0107,
        summary: "region tag not valid",
        explanation: "A datapath region tag names a region outside the region table, or a dissolved region (not checked in a golden copy), or ops of one region sit in more than one module. Severity: error.",
    },
    CodeInfo {
        code: WRD0108,
        summary: "op order not canonical",
        explanation: "The result values of the ops do not follow the op order without gaps, or the port indices of a module are not 0 to n-1 in op order for each direction. Severity: error.",
    },
    CodeInfo {
        code: WRD0109,
        summary: "attribute not valid",
        explanation: "An attribute of an op is not valid for its kind: an extract outside its \
                      operand, a replicate count of zero, reset flags that name an \
                      asynchronous reset without a reset or set a bit above bit 3, or an \
                      asynchronous reset value that is not the result of a `word.const` op, or the \
                      vector mark on a port that is not one bit wide. Severity: error.",
    },
    CodeInfo {
        code: WRD0110,
        summary: "one-hot assumption not proven",
        explanation: "The prover could not show that the select of a `word.onehot_mux` has exactly one bit set. The verifier lists the op as assumed. Severity: note.",
    },
    CodeInfo {
        code: WRD0111,
        summary: "one-hot select is not one-hot",
        explanation: "The select of a `word.onehot_mux` is a constant with zero or two or more bits set, so the result is `undef`. Severity: warning.",
    },
    CodeInfo {
        code: WRD0112,
        summary: "module name not unique",
        explanation: "Two live modules have the same name. Severity: error.",
    },
    CodeInfo {
        code: WRD0113,
        summary: "value does not have exactly one driver",
        explanation: "A value is not in the result range of exactly one live op, or the value table and the result ranges of the ops disagree. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: WRD0114,
        summary: "hierarchy is recursive",
        explanation: "A module instantiates itself, directly or through other modules. The message lists the modules of the loop. Severity: error.",
    },
    CodeInfo {
        code: WRD0115,
        summary: "constant does not fit its width",
        explanation: "A constant has a bit set above its width. The message gives the value \
                      and the width. Widen the constant or reduce the value. Severity: error.",
    },
    CodeInfo {
        code: WRD0116,
        summary: "op has the wrong number of results",
        explanation: "An op other than an instance or an output has a number of results other \
                      than one. The message names the op and the counts. Severity: error.",
    },
    CodeInfo {
        code: WRD0117,
        summary: "string reference out of range",
        explanation: "The name of a module or of a port is the ID of a string that is not in \
                      the string table. The message names the object and the ID. Severity: \
                      error.",
    },
    CodeInfo {
        code: WRD0118,
        summary: "library module holds a body op",
        explanation: "A library module stands for a cell of a library and has ports and no body. It holds an op other than `word.input` and `word.output`. The message names the module and the op. Build the body in an ordinary module. Severity: error.",
    },
    CodeInfo {
        code: WRD0119,
        summary: "port form does not fit its module",
        explanation: "A `word.output` has the form of the other kind of module. In a library module an output has no driver, one result that gives its width, and as operands only inputs of the module, each once and in input order; an output of an ordinary module has one operand and no result. The message names the module and the port. Severity: error.",
    },
    CodeInfo {
        code: WRD0120,
        summary: "port op is killed",
        explanation: "An `input` or `output` op of a module is dead. Port indices count the ports of a module, and input `i` must be operand `i` of every instance, so a port cannot leave the module while its row stays. The message names the port. Build the module again without the port. Severity: error.",
    },
    CodeInfo {
        code: WRD0121,
        summary: "sequential name not valid",
        explanation: "A `word.reg`, `word.latch` or `word.clock_gate` has a name that is not a string of the pool, is empty, does not name exactly the bits of the op (`bit_names`: pieces such as `q[7:4]` or `m[3:0][7:0]`), or is the name of another live register, latch or clock gate of the same module. The names of the bits are the names of the elements in the Bit IR, and later passes pair elements by them, so they must be unique in a module. The message names the op, and for a repeated name the first op. Severity: error.",
    },
    CodeInfo {
        code: WRD0128,
        summary: "an instance on a wire shares its name",
        explanation: "The attach entries of the text form name an instance by its name, so an instance that is a member of an entry has a name that no other instance of its module has. The message names the wire and the instance. Rename one of the instances. Severity: error.",
    },
    CodeInfo {
        code: WRD0129,
        summary: "a load on a wire has a value from the graph",
        explanation: "A member of an attach entry is an input pin of an instance (a load, such as an analog input on a pad wire) and it is not an input of a library module (a cell), or its operand is neither a `word.undef` nor the constant 0. The bits of a load come from the wire, not from the graph, so its operand is a placeholder that no logic fills (the pass `refine_undef` turns an `undef` into the constant 0, and before it a constant operand is `WRD0140`); a value from the graph would put the bit in the graph and on the wire. The message names the wire and the pin. Severity: error.",
    },
    CodeInfo {
        code: WRD0130,
        summary: "a flat wire has several drivers",
        explanation: "The wires of a module that nothing instantiates, merged through the `inout` ports of the modules below it, have a wire with more than one driver: output pins of cells, or of instances, in different modules that a parent joins. An entry of one module has at most one driver (`WRD0124`), but two entries that a parent joins make one flat wire with two. The message names the drivers by their path from the top. Remove all but one of the drivers. Severity: error.",
    },
    CodeInfo {
        code: WRD0131,
        summary: "attribute of a onehot_mux is not the array-read mark",
        explanation: "A `word.onehot_mux` carries one attribute, the array-read mark: its first attribute word is 0 (no mark) or 1 (the op is the decoded read of an array) and its second is 0. Any other value is not a mark the format knows. The message names the two words. Severity: error.",
    },
    CodeInfo {
        code: WRD0140,
        summary: "op or type not legal at this stage",
        explanation: "A stage of the pipeline lists the ops and types that may still exist after it (`verify::check_stage`): after `memory_map` there is no `memory`, `read_port` or `write_port`; after `sroa` an array value exists only as the array operand of an `array_get` (made by `array_create`, a constant of array type or a `bitcast`), and there is no `array_inject` and no `reg` of array type; after the expand passes there is no array type, no array op and no `bitcast` to or from an array; after `refine_undef` there is no `undef` and no `freeze`. The message names the op, the stage and the rule. Run the pass of the stage, or remove the op. Severity: error.",
    },
    CodeInfo {
        code: WRD0141,
        summary: "an undef has more than one use",
        explanation: "A `word.undef` is read by more than one operand slot of live ops, or by none (`verify::check_undef_single_use`). Each use of a free value is one choice, so a pass that would give one a second use makes a new op, and `gvn` and `canonicalize` never merge two of them. The message names the op and the number of uses. Severity: error.",
    },
    CodeInfo {
        code: WRD0142,
        summary: "array where the op takes integers",
        explanation: "An op other than `array_get`, `array_inject`, `bitcast`, `freeze`, `mux` and `reg` reads an operand of array type or makes a result of array type: only those ops take or make arrays, and `array_create` takes integer elements. A port has an integer type. The message names the op and says whether the operand or the result is the array. Read the element with `array_get` or cast the array with `bitcast` first. Severity: error.",
    },
    CodeInfo {
        code: WRD0143,
        summary: "array type not valid",
        explanation: "An array type `!array<N x iW>` has no element (`N` or `W` is 0), has more than 16777216 bits in all (`N * W`), or a value whose element width does not divide its width. The message names the op and the sizes. Severity: error.",
    },
    CodeInfo {
        code: WRD0150,
        summary: "a memory is read by an op other than a port op",
        explanation: "The value of a `word.memory` is a handle that names the memory: its type is `!array<N x iW>` for `N` rows of `W` bits, and only the first operand of a `word.read_port` or a `word.write_port` may read it (`verify`, `WordIr::add_op`). A port op takes it in no other place. Any other op (an `array_get`, a `mux`, a `reg`, an `output`) cannot read the contents of a memory; read a row with a `read_port`. The message names the op and the value. Severity: error.",
    },
    CodeInfo {
        code: WRD0151,
        summary: "the memory operand of a port op is not a memory",
        explanation: "The first operand of a `word.read_port` or `word.write_port` is the value of a `word.memory` of the same module. The message names the port op and the operand. Severity: error.",
    },
    CodeInfo {
        code: WRD0152,
        summary: "write ports of one memory have different clocks",
        explanation: "The `word.write_port` ops of one memory all take the same clock value (the same value of the module, not merely the same clock net), so the state of the memory is one set of rows that one clock updates, and the priorities of the ports are one order. A memory written at two clocks needs two memories. The message names the memory and the two ports. Severity: error.",
    },
    CodeInfo {
        code: WRD0153,
        summary: "memory name empty or used twice",
        explanation: "A `word.memory` has a name that is not empty and that no other memory of its module has: a memory is paired by its name when two designs are compared. The message names the memory and, for a repeated name, the first memory with it. Severity: error.",
    },
    CodeInfo {
        code: WRD0154,
        summary: "the result of a memory is not an array",
        explanation: "A `word.memory` has one result, of the type `!array<N x iW>`: `N` rows of `W` bits, at least one row, at most 2^24 bits in all. The text form `%m = memory \"name\" : i8` gives the type of an integer, which has no rows. The message names the memory and the type. Severity: error.",
    },
    CodeInfo {
        code: WRD0155,
        summary: "write port priorities do not rise in op order",
        explanation: "Each `word.write_port` carries a priority, its first attribute word, and the ports of one memory apply in the order of their priorities: the higher one wins where two write one bit. The priorities of a memory rise strictly in the order of its ports in the module, so an edit that moves or rebuilds a port out of its place, or gives two ports one priority, is found. The message names the memory and the two ports. Severity: error.",
    },
    CodeInfo {
        code: WRD0156,
        summary: "an anchor on an op that is no source of undefined bits",
        explanation: "An anchor names an op that makes a choice about undefined bits, so only `word.undef`, `word.array_get` and `word.read_port` carry one (`word.undef` also for the padding ops of an expansion). An anchor on any other op names nothing that a record can refine. The message names the op and its kind. Severity: error.",
    },
    CodeInfo {
        code: WRD0157,
        summary: "two ops of one module have the same anchor",
        explanation: "The key of an anchor, its base and its leaf, is unique among the live ops of a module, so a record names one op. Two live ops with one key mean that a pass copied an anchor instead of moving it; `gvn` keeps the smaller anchor on the survivor of a merge and the dead op is gone. The message names the module and the two ops. Severity: error.",
    },
    CodeInfo {
        code: WRD0158,
        summary: "memory name not valid",
        explanation: "A `word.memory` of `N` rows of `W` bits has a name that does not name exactly its `N * W` bits (`bit_names`: `m[0:15][7:0]` names 128 bits), or that names a bit that the name of another memory, register, latch or clock gate of the module names too. The register that replaces a memory has its name and the registers of its rows are named from it, so the bits must be named and unique. An empty name, and the same name on two memories, are `WRD0153`. The message names the op, and for a shared bit the other op. Severity: error.",
    },
    CodeInfo {
        code: WRD0160,
        summary: "macc has no term",
        explanation: "A `word.macc` is a sum of at least one term (one term is a value, a negation or a product, so `csa_merge` makes a `macc` of a negated product, as the lowering always did); with no term the sum has no meaning. The message names the op. Severity: error.",
    },
    CodeInfo {
        code: WRD0161,
        summary: "macc operand wider than the result",
        explanation: "Every operand of a `word.macc` term is extended to the result width, so no operand is wider than the result. The message names the op, the term and the two widths. Severity: error.",
    },
    CodeInfo {
        code: WRD0162,
        summary: "macc operand narrower than the result without an extension",
        explanation: "A term of a `word.macc` with an operand narrower than the result names how it is extended, `zext` or `sext`, for both factors of a product. The message names the op, the term and the two widths. Severity: error.",
    },
    CodeInfo {
        code: WRD0163,
        summary: "macc extension on a term whose operands fill the result",
        explanation: "A term of a `word.macc` names an extension only when an operand is narrower than the result, so a text has one form for a term. The message names the op and the term. Severity: error.",
    },
    CodeInfo {
        code: WRD0164,
        summary: "macc shift not below the result width",
        explanation: "The constant left shift of a `word.macc` term is below the result width; a term shifted by the width or more is zero and has no place in the sum. The message names the op, the term and the shift. Severity: error.",
    },
    CodeInfo {
        code: WRD0165,
        summary: "macc in a frozen copy",
        explanation: "A frozen copy (the golden value that `elaborate` keeps for the equivalence check) holds the ops that `elaborate` makes, and `word.macc` is made by passes after it. The message names the op. Severity: error.",
    },
    CodeInfo {
        code: WRD0166,
        summary: "import without the callee of an instance",
        explanation: "An import of modules from another Word IR says for each module what stands for it in the value that imports it: a copy or a module that is there already. An instance in a copied module calls a module that has no such entry, so the copy of the instance would call nothing. The message names the instance, its module and the callee. Add the callee to the modules of the import. Severity: error.",
    },
    CodeInfo {
        code: WRD0167,
        summary: "module of an import cannot stand for another",
        explanation: "An import of modules from another Word IR uses a module that is there already in place of a module of the source, and the two have different ports. The instances in the copied modules call the one in place of the other, so the inputs, the outputs and the `inout` ports have the same names and widths in the same order. The message names the two modules and the first port that differs. Severity: error.",
    },
    CodeInfo {
        code: WRD0168,
        summary: "modules of a link do not fit together",
        explanation: "A link makes one Word IR of modules of several ones that call each other. Each module is copied once, or a copied module stands for it; then the caller says which port is which. The link fails when a module has two places in it, when an instance calls a module that is neither copied nor stood for, when an instance does not have the number of ports of its module, or when the ports that are given do not fit: an input of the module that is called that has no operand, two ports for one, other widths or other `inout` ports. The message names the modules and the port. It is a fault of the frontend and not of the sources. Severity: error.",
    },
    CodeInfo {
        code: WRD0122,
        summary: "reset under the enable without an enable",
        explanation: "A `word.reg` has a synchronous reset that acts only while the enable is 1 (`rst sync_en`), and no enable, or an asynchronous reset. Such a reset needs an enable to act under; a register without one has a plain synchronous reset (`rst sync`). The message names the flags. Severity: error.",
    },
    CodeInfo {
        code: WRD0123,
        summary: "a wire is read or driven by logic",
        explanation: "A bit of an output pin of an instance is on a wire of the attach list of its module and an op of the graph also reads it. A bit is in the graph or on a wire, never in both, so no logic reads or drives a pad wire. The message names the wire, the instance, the output and the first op that reads it. Remove the read, or take the bit off the wire. Severity: error.",
    },
    CodeInfo {
        code: WRD0124,
        summary: "a wire has more than one driver",
        explanation: "An attach entry has more than one member that is an output pin of an instance. A wire has at most one driver pin; the other members are `inout` ports of the module and `inout` pins of instances, which only connect. The message names the wire and the drivers. Severity: error.",
    },
    CodeInfo {
        code: WRD0125,
        summary: "the members of a wire have different widths",
        explanation: "The members of an attach entry are ranges of ports and pins, and all of them have the same number of bits: bit k of each member is bit k of the wire. The message names the wire and the widths. Severity: error.",
    },
    CodeInfo {
        code: WRD0126,
        summary: "an inout port is in no attach entry",
        explanation: "A bit of an `inout` port of a module is in no entry of the attach list of its module. An `inout` port has no value in the graph, so a bit that is on no wire connects to nothing and has no meaning. Put the port on a wire of its own (an entry with the port as its only member, named like the port) when nothing else uses it. The message names the port and the first bit. Severity: error.",
    },
    CodeInfo {
        code: WRD0127,
        summary: "a bit is in two attach entries",
        explanation: "A bit of a port or pin is a member of two entries of the attach list, or twice of one. A bit is on one wire. The message names the two wires and the bit. Severity: error.",
    },
    CodeInfo {
        code: WRD0201,
        summary: "syntax error in the text form",
        explanation: "The text does not follow the grammar of the Word IR text form: a stray \
                      character, a missing token, a bad string escape, a bad number, or a line \
                      whose result names and types do not match its op. The span marks the \
                      token. Severity: error.",
    },
    CodeInfo {
        code: WRD0202,
        summary: "name not defined in the text form",
        explanation: "A `%name` that no line of the module defines, a callee that no module \
                      has, or a `#k` region that no `dp_region` line declares. The span marks \
                      the name. Severity: error.",
    },
    CodeInfo {
        code: WRD0203,
        summary: "name defined twice in the text form",
        explanation: "Two lines of one module define the same `%name`, or two `dp_region` \
                      lines declare the same `#k`. The span marks the second definition. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0204,
        summary: "header missing or not supported",
        explanation: "The text does not start with `sc.word 1`, or it names a version other \
                      than 1. The span marks the token. Severity: error.",
    },
    CodeInfo {
        code: WRD0205,
        summary: "text reader budget exceeded",
        explanation: "The text is longer than `MAX_TEXT_BYTES`, or its constants hold together \
                      more than `MAX_CONST_WORDS` 32-bit words. The reader stops before it \
                      allocates. The message names the budget. Severity: error.",
    },
    CodeInfo {
        code: WRD0206,
        summary: "type width out of range",
        explanation: "A type `iN` of the text form has a width of 0 or above `MAX_WIDTH`, or a \
                      width that does not fit 32 bits. The span marks the type. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0207,
        summary: "region declared and not used",
        explanation: "A `dp_region` line of the text form declares a region that no op uses. \
                      The printer lists only the regions that live ops use, so the reader \
                      takes no others. The span marks the region. Severity: error.",
    },
    CodeInfo {
        code: WRD0208,
        summary: "array size in the text form out of range",
        explanation: "The type `!array<N x iW>` of the text form has `N` or `W` equal to 0 or out of the range of a type width, or `N * W` above 16777216 (2^24). The reader checks the limit before it builds anything from the numbers. The message names the sizes. Severity: error.",
    },
    CodeInfo {
        code: WRD0301,
        summary: "evaluator reads a value that is not given",
        explanation: "The evaluator needs a value that its caller does not give: \
                      `eval_comb` reached an op whose operand is a module input or the result \
                      of a `reg`, `latch`, `clock_gate` or `inst` that the free values do not \
                      give, or `reg_next`, `latch_next` or `clock_gate_next` reads an operand \
                      or present value that the values passed to it do not hold. The \
                      evaluator holds no state and does not cross instances, so the caller \
                      gives these values. The message names the op and the value. \
                      Severity: error.",
    },
    CodeInfo {
        code: WRD0302,
        summary: "free value does not fit the module",
        explanation: "An entry of the free values of `eval_comb` names a value that does not \
                      exist, that is not a module input or the result of a `reg`, `latch`, \
                      `clock_gate` or `inst` of the module, whose width is not the width of \
                      the value, or that an earlier entry names already. The message names \
                      the value and the reason. Severity: error.",
    },
    CodeInfo {
        code: WRD0303,
        summary: "next-state helper given another op kind",
        explanation: "`reg_next` takes a `reg`, `latch_next` a `latch` and `clock_gate_next` a \
                      `clock_gate`; the op passed is of another kind. The message names the \
                      helper and the op. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_valid_and_documented() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(seen.insert(c.code.as_str().to_owned()));
            assert!(
                ["Severity: error.", "Severity: warning.", "Severity: note."]
                    .iter()
                    .any(|e| c.explanation.ends_with(e)),
                "{}",
                c.code.as_str()
            );
        }
        assert_eq!(seen.len(), 68);
    }
}
