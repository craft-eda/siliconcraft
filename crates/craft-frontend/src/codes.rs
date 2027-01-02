//! The diagnostic codes of this crate.
//!
//! Ranges: `RTL00xx` RTL sources, `RTL01xx` the exchange, `RTL02xx` lowering, `RTL03xx`
//! constructs, `RTL04xx` slang diagnostics.

use craft_api::diag::{Code, CodeInfo};

/// An RTL file is not UTF-8.
pub const SOURCE_NOT_UTF8: Code = Code::error("RTL0001");
/// A logical path is given twice.
pub const PATH_TWICE: Code = Code::error("RTL0002");
/// The design already holds RTL sources.
pub const RTL_ALREADY_READ: Code = Code::error("RTL0003");
/// A define name is not valid.
pub const DEFINE_NAME: Code = Code::error("RTL0004");
/// A path is absolute, or has a `..` or `.` segment.
pub const PATH_OUTSIDE_ROOTS: Code = Code::error("RTL0005");
/// A logical path has an empty segment.
pub const PATH_EMPTY_SEGMENT: Code = Code::error("RTL0006");
/// A root is not written `NAME=DIR`.
pub const ROOT_SPEC: Code = Code::error("RTL0007");
/// An elaboration names no top module, or a top module with an empty name.
pub const NO_TOP: Code = Code::error("RTL0008");
/// A parameter override is not written `NAME=VALUE`.
pub const PARAM_OVERRIDE: Code = Code::error("RTL0009");
/// The design holds no RTL sources to elaborate.
pub const NO_RTL: Code = Code::error("RTL0010");
/// A black-box entry of an elaboration is malformed.
pub const BLACK_BOX_ENTRY: Code = Code::error("RTL0011");
/// A black-box entry of an elaboration names a parameter twice.
pub const BLACK_BOX_DUPLICATE: Code = Code::error("RTL0012");
/// A source file is listed more than once and is read once (a warning).
pub const SOURCE_REPEATED: Code = Code::warning("RTL0013");
/// A source file has no extension of an RTL file and `read` has no `extensions` entry for it.
pub const SOURCE_EXTENSION: Code = Code::error("RTL0014");
/// A VHDL library name is not a valid basic identifier.
pub const VHDL_LIBRARY_NAME: Code = Code::error("RTL0015");
/// A `SystemVerilog`/Verilog `read` did not name a `compilation_unit` mode.
pub const NO_COMPILATION_UNIT: Code = Code::error("RTL0016");
/// The exchange is not valid JSON of the schema.
pub const EXCHANGE_INVALID: Code = Code::error("RTL0101");
/// The exchange format or version is not supported.
pub const EXCHANGE_VERSION: Code = Code::error("RTL0102");
/// The exchange is not in canonical form.
pub const EXCHANGE_NOT_CANONICAL: Code = Code::error("RTL0103");
/// An index of the exchange is out of range.
pub const INDEX_RANGE: Code = Code::error("RTL0104");
/// An index of the exchange does not point backwards.
pub const INDEX_FORWARD: Code = Code::error("RTL0105");
/// A width or constant rule of the exchange is violated.
pub const WIDTH_RULE: Code = Code::error("RTL0106");
/// The exchange is too large.
pub const EXCHANGE_TOO_LARGE: Code = Code::error("RTL0107");
/// A module of the exchange is not reachable from a top module.
pub const MODULE_UNREACHABLE: Code = Code::error("RTL0109");
/// An expression or statement has more than one parent.
pub const SHARED_NODE: Code = Code::error("RTL0111");
/// A type width is outside the allowed range.
pub const TYPE_WIDTH: Code = Code::error("RTL0112");
/// An instance has the wrong number of connections.
pub const INST_CONNS: Code = Code::error("RTL0113");
/// A struct field select does not fit its base.
pub const FIELD_SELECT: Code = Code::error("RTL0114");
/// A packed member select does not fit its base.
pub const MEMBER_SELECT: Code = Code::error("RTL0115");
/// A range or part select does not fit its type.
pub const RANGE_SELECT: Code = Code::error("RTL0116");
/// A concatenation or replication does not match its result width.
pub const CONCAT_WIDTH: Code = Code::error("RTL0117");
/// The arguments of a call do not match the subroutine.
pub const CALL_ARGS: Code = Code::error("RTL0118");
/// A span starts after its end.
pub const SPAN_ORDER: Code = Code::error("RTL0119");
/// An element select does not match its base.
pub const INDEX_SELECT: Code = Code::error("RTL0120");
/// A local variable has an initialiser in its declaration entry.
pub const LOCAL_INIT: Code = Code::error("RTL0121");
/// An instance names both or neither of a module and a library cell.
pub const INST_CALLEE: Code = Code::error("RTL0123");
/// An aggregate type has no storage.
pub const EMPTY_AGGREGATE: Code = Code::error("RTL0124");
/// The connection names of an instance do not fit its callee.
pub const INST_CONN_NAMES: Code = Code::error("RTL0125");
/// A library cell has the name of a module of the exchange.
pub const LIB_CELL_DEFINED: Code = Code::error("RTL0126");
/// A connection to a library cell has no pin name.
pub const POSITIONAL_CONN: Code = Code::error("RTL0127");
/// A `break`, `continue` or `return` is outside its construct.
pub const JUMP_OUTSIDE: Code = Code::error("RTL0128");
/// An item of a `case inside` is an `inside` expression.
pub const CASE_INSIDE_ITEM: Code = Code::error("RTL0129");
/// A local variable is used with no declaration in scope.
pub const LOCAL_UNDECLARED: Code = Code::error("RTL0130");
/// Two variables of a module that are not local have one name.
pub const DUP_VAR_NAME: Code = Code::error("RTL0131");
/// The initial value of a struct member does not fit the member.
pub const FIELD_INIT: Code = Code::error("RTL0132");
/// A `case` item that is not of a `case inside` has value ranges.
pub const CASE_RANGE_KIND: Code = Code::error("RTL0133");
/// A `range` expression on an unpacked array does not match its base.
pub const SLICE_SELECT: Code = Code::error("RTL0134");
/// A `reorder` expression has a block of 0 bits.
pub const REORDER_BLOCK: Code = Code::error("RTL0135");
/// The slang worker failed.
pub const SLANG_FAILED: Code = Code::error("RTL0110");
/// A `sys` node names a function that the exchange does not carry.
pub const SYS_NAME: Code = Code::error("RTL0122");
/// A constant has z bits, which are not lowered.
pub const RTL0201: Code = Code::error("RTL0201");
/// Bits have more than one driver.
pub const RTL0202: Code = Code::error("RTL0202");
/// Bits are read and never driven.
pub const RTL0203: Code = Code::warning("RTL0203");
/// A combinational procedure infers a latch.
pub const RTL0204: Code = Code::warning("RTL0204");
/// An edge-sensitive procedure has more than one asynchronous control.
pub const RTL0205: Code = Code::error("RTL0205");
/// An asynchronous reset value is not constant.
pub const RTL0206: Code = Code::error("RTL0206");
/// An edge-sensitive procedure has no clock event.
pub const RTL0207: Code = Code::error("RTL0207");
/// The event list of a level-sensitive `always` misses a variable that the body reads.
pub const RTL0208: Code = Code::warning("RTL0208");
/// A procedure unrolls more loop iterations than `frontend.unroll_limit`.
pub const RTL0209: Code = Code::error("RTL0209");
/// A loop bound is not constant.
pub const RTL0210: Code = Code::error("RTL0210");
/// A subroutine calls itself.
pub const RTL0211: Code = Code::error("RTL0211");
/// An array has more storage than `frontend.array_warn_bits`.
pub const RTL0212: Code = Code::warning("RTL0212");
/// An operand must be constant here.
pub const RTL0213: Code = Code::error("RTL0213");
/// The initial value of a register is ignored.
pub const RTL0215: Code = Code::note("RTL0215");
/// An input port of an instance is not connected.
pub const RTL0216: Code = Code::warning("RTL0216");
/// A combinational loop through assignments only.
pub const RTL0217: Code = Code::error("RTL0217");
/// An `always` procedure has no event control at its top.
pub const RTL0218: Code = Code::error("RTL0218");
/// An event list is not a clock plus asynchronous controls.
pub const RTL0219: Code = Code::error("RTL0219");
/// The reset test does not match the edge of the asynchronous control.
pub const RTL0220: Code = Code::error("RTL0220");
/// A variable has more storage than one Word IR value holds.
pub const RTL0222: Code = Code::error("RTL0222");
/// A form is not a value or a target that the expression lowering accepts.
pub const RTL0223: Code = Code::error("RTL0223");
/// A constant exponent is too large to lower.
pub const RTL0224: Code = Code::error("RTL0224");
/// An unknown value reaches a two-state conversion.
pub const RTL0225: Code = Code::note("RTL0225");
/// An undefined module is not a cell of the loaded library set.
pub const RTL0226: Code = Code::error("RTL0226");
/// The connections of a library cell instance do not match the ports of the cell.
pub const RTL0227: Code = Code::error("RTL0227");
/// The index of a continuous assignment target is not constant.
pub const RTL0229: Code = Code::error("RTL0229");
/// The initial value of a variable is not constant.
pub const RTL0230: Code = Code::error("RTL0230");
/// A module is not lowered because a module that it instantiates failed.
pub const RTL0231: Code = Code::note("RTL0231");
/// A library cell pin that the RTL connects by its bus name is a bus.
pub const RTL0232: Code = Code::error("RTL0232");
/// A cycle that exists by width only is above the limit of the bit split.
pub const RTL0233: Code = Code::note("RTL0233");
/// A subroutine called from a continuous context writes a variable.
pub const RTL0234: Code = Code::error("RTL0234");
/// A local variable is read before it is assigned.
pub const RTL0235: Code = Code::warning("RTL0235");
/// A `foreach` names more loop variables than the array has unpacked and packed dimensions.
pub const RTL0236: Code = Code::error("RTL0236");
/// A write with a computed index needs more ops than the limit.
pub const RTL0237: Code = Code::error("RTL0237");
/// A procedure inlines more subroutine calls than `frontend.unroll_limit`.
pub const RTL0238: Code = Code::error("RTL0238");
/// A call or assignment with a side effect is in an operand that may not run.
pub const RTL0239: Code = Code::error("RTL0239");
/// A write outside the variable does nothing.
pub const RTL0240: Code = Code::note("RTL0240");
/// No event of a register can be told from the clock.
pub const RTL0241: Code = Code::error("RTL0241");
/// A reset event is not one signal.
pub const RTL0242: Code = Code::error("RTL0242");
/// An `always_ff` has no event list.
pub const RTL0243: Code = Code::error("RTL0243");
/// A write has bits outside the variable.
pub const RTL0244: Code = Code::note("RTL0244");
/// Tri-state drivers of a net cover different bits.
pub const RTL0245: Code = Code::error("RTL0245");
/// A tri-state output of an instance with no single enable is one of several drivers.
pub const RTL0246: Code = Code::error("RTL0246");
/// Several tri-state drivers of a net are merged.
pub const RTL0247: Code = Code::note("RTL0247");
/// Several tri-state drivers of a `uwire` net or of a variable.
pub const RTL0248: Code = Code::error("RTL0248");
/// The data of a merged tri-state driver reads a net that can be z.
pub const RTL0249: Code = Code::error("RTL0249");
/// A constant table read with a computed index has more bits than `frontend.array_warn_bits`.
pub const RTL0250: Code = Code::warning("RTL0250");
/// The check for a temporary shared by plain `always` procedures stopped.
pub const RTL0251: Code = Code::note("RTL0251");
/// The lowering finds its own state inconsistent.
pub const RTL0252: Code = Code::error("RTL0252");
/// A continuous target is wholly outside its variable and drives nothing.
pub const RTL0253: Code = Code::note("RTL0253");
/// A continuous target is partly outside its variable; the bits outside are not driven.
pub const RTL0254: Code = Code::note("RTL0254");
/// A left side is not a variable or a select of one.
pub const RTL0255: Code = Code::error("RTL0255");
/// A constant select sticks out of an element that a computed index selects.
pub const RTL0257: Code = Code::error("RTL0257");
/// A static variable of a subroutine is read before the call writes it.
pub const RTL0258: Code = Code::error("RTL0258");
/// A continuous target is a slice of an unpacked array that sticks out of the dimension.
pub const RTL0259: Code = Code::note("RTL0259");
/// A procedure writes a slice of an unpacked array that sticks out of the dimension.
pub const RTL0260: Code = Code::note("RTL0260");
/// The data of a tri-state output of an instance, merged with other drivers, reads an input
/// port whose connection reads a net that can be z.
pub const RTL0261: Code = Code::error("RTL0261");
/// The reset branch of a register assigns a variable on some paths only.
pub const RTL0262: Code = Code::error("RTL0262");
/// A slice of an unpacked array that sticks out of its dimension is selected again.
pub const RTL0263: Code = Code::error("RTL0263");
/// The replacements of a constant fold form a loop.
pub const RTL0264: Code = Code::error("RTL0264");
/// Continuous assignments drive the same bits of a variable with the same constant.
pub const RTL0265: Code = Code::warning("RTL0265");
/// A module of a black-box definition matches no black-box entry.
pub const RTL0266: Code = Code::error("RTL0266");
/// A port of a black-box module does not fit the pins of its library cell.
pub const RTL0267: Code = Code::error("RTL0267");
/// A black-box entry matches no module of the design.
pub const RTL0268: Code = Code::warning("RTL0268");
/// A black-box module is a top module.
pub const RTL0269: Code = Code::error("RTL0269");
/// A module matches black-box entries of different cells.
pub const RTL0270: Code = Code::error("RTL0270");
/// A black-box port has a type whose bits do not bind to the pins by their index.
pub const RTL0271: Code = Code::error("RTL0271");
/// Logic reads an `inout`.
pub const RTL0272: Code = Code::error("RTL0272");
/// Logic drives an `inout`.
pub const RTL0273: Code = Code::error("RTL0273");
/// An `inout` pin is connected to something that is not one select of a net.
pub const RTL0274: Code = Code::error("RTL0274");
// `RTL0275` (an input or output port on an `inout` pin) is retired and never reused: such a
// port is a pad port, with the note `RTL0279`.
/// The attribute `keep` is on a signal that no register or latch holds.
pub const RTL0276: Code = Code::note("RTL0276");
/// Continuous assignments drive the same bits of a `wire` or `tri` net with the same defined constant.
pub const RTL0277: Code = Code::note("RTL0277");
/// An instantiated module has ports and no body and is bound to no cell.
pub const RTL0278: Code = Code::error("RTL0278");
/// A port with a direction is connected to an `inout` pin and is lowered as an `inout` port.
pub const RTL0279: Code = Code::note("RTL0279");
/// A port with a direction is on a pad wire in only some of its bits.
pub const RTL0280: Code = Code::error("RTL0280");
/// A port with a direction is on a pad wire and was not lowered as an `inout` port (a fault of the tool).
pub const RTL0281: Code = Code::error("RTL0281");
/// An assignment that joins a pad wire is not a bit by bit connection of pad wires.
pub const RTL0282: Code = Code::error("RTL0282");
/// An assignment joins two wires that each have an `inout` pin of an instance.
pub const RTL0283: Code = Code::error("RTL0283");
/// An input port that is a variable is not connected and reads the default value of its type.
pub const RTL0284: Code = Code::note("RTL0284");
/// A combinational procedure reads bits before it assigns them.
pub const RTL0285: Code = Code::warning("RTL0285");
/// A construct is ignored, folded per construct.
pub const RTL0301: Code = Code::note("RTL0301");
/// A construct is not supported, folded per construct.
pub const RTL0302: Code = Code::error("RTL0302");
/// A construct record disagrees with the construct table.
pub const RTL0303: Code = Code::error("RTL0303");
/// String-only logic is dropped, folded per construct.
pub const RTL0304: Code = Code::note("RTL0304");
/// An error reported by slang.
pub const SLANG_ERROR: Code = Code::error("RTL0401");
/// A warning reported by slang.
pub const SLANG_WARNING: Code = Code::warning("RTL0402");
/// A note reported by slang.
pub const SLANG_NOTE: Code = Code::note("RTL0403");
/// The list of slang diagnostics is incomplete.
pub const SLANG_CUT: Code = Code::error("RTL0404");
/// An include names a file that cannot be in the request.
pub const INCLUDE_OUTSIDE: Code = Code::error("RTL0405");
/// A connection to an undefined module has no pin name.
pub const CELL_NO_PINS: Code = Code::error("RTL0406");
/// A parameter is overridden on an undefined module.
pub const CELL_PARAMS: Code = Code::error("RTL0407");
/// A node has no form in the exchange and no construct row.
pub const WORKER_CANNOT: Code = Code::error("RTL0408");
// `RTL0409` (the worker cannot deny itself file access, Landlock being the only mechanism on
// Linux) is retired and never reused: a Linux worker without Landlock now uses seccomp, so the
// error is `RTL0437` and a run under seccomp is the note `RTL0436`.
/// A chain of includes is longer than the worker follows.
pub const INCLUDE_CHAIN: Code = Code::error("RTL0410");
/// Compat mode `vcs` is on.
pub const COMPAT_APPLIED: Code = Code::note("RTL0411");
/// A name may be used before its declaration.
pub const USE_BEFORE_DECLARE: Code = Code::note("RTL0412");
/// Comment regions between `translate_off` and `translate_on` are skipped.
pub const TRANSLATE_OFF_APPLIED: Code = Code::note("RTL0414");
/// The macro `SYNTHESIS` is defined.
pub const SYNTHESIS_DEFINE_APPLIED: Code = Code::note("RTL0415");
/// A hierarchical reference in logic that is synthesised.
pub const HIER_REF: Code = Code::error("RTL0416");
/// An interface port has no modport, so its signals have no direction.
pub const IFACE_NO_MODPORT: Code = Code::error("RTL0417");
/// An interface port is generic.
pub const IFACE_GENERIC: Code = Code::error("RTL0418");
/// One interface port reaches the same signal of an interface instance twice.
pub const IFACE_ALIAS: Code = Code::error("RTL0419");
/// An interface has an interface port.
pub const IFACE_OF_IFACE: Code = Code::error("RTL0420");
/// An interface instance is declared inside an interface.
pub const IFACE_IN_IFACE: Code = Code::error("RTL0421");
/// A condition reads a constant with x or z bits.
pub const COND_UNKNOWN: Code = Code::warning("RTL0422");
/// A value with x or z bits is converted to a two-state type.
pub const UNKNOWN_TWO_STATE: Code = Code::warning("RTL0423");
/// The selector of a `case` is a constant with x or z bits.
pub const UNKNOWN_CASE: Code = Code::warning("RTL0424");
/// The GHDL worker failed.
pub const GHDL_FAILED: Code = Code::error("RTL0136");
/// An error reported by GHDL.
pub const GHDL_ERROR: Code = Code::error("RTL0425");
/// A warning reported by GHDL.
pub const GHDL_WARNING: Code = Code::warning("RTL0426");
/// A note reported by GHDL.
pub const GHDL_NOTE: Code = Code::note("RTL0427");
/// No top entity was found in the VHDL sources.
pub const VHDL_NO_TOP: Code = Code::error("RTL0428");
/// The VHDL hierarchy depth exceeded the worker limit.
pub const VHDL_HIER_TOO_DEEP: Code = Code::error("RTL0429");
/// A user VHDL enumeration type uses binary encoding.
pub const VHDL_ENUM_BINARY: Code = Code::note("RTL0430");
/// A module or entity name is defined in both `SystemVerilog`/Verilog and VHDL sources.
pub const MIXED_DUPLICATE_MODULE: Code = Code::error("RTL0431");
/// A cross-language instance connects a pin name that the target module or entity lacks.
pub const MIXED_PORT_UNKNOWN: Code = Code::error("RTL0432");
/// A cross-language instance connection does not match the shape or width of its target port.
pub const MIXED_PORT_SHAPE: Code = Code::error("RTL0433");
/// A cross-language instantiation cycle exists between `SystemVerilog`/Verilog and VHDL modules.
pub const MIXED_CYCLE: Code = Code::error("RTL0434");
/// A requested top module or entity in a mixed-language design was found in neither language.
pub const MIXED_NO_TOP: Code = Code::error("RTL0435");
/// A worker denied itself file access with seccomp, because Landlock is unavailable.
pub const SECCOMP_SANDBOX: Code = Code::note("RTL0436");
/// A worker cannot deny itself file access with any mechanism, or reports none that is known.
pub const NO_SANDBOX: Code = Code::error("RTL0437");

/// An error that `astli` reports in the sources.
pub const ASTLI_ERROR: Code = Code::error("RTL0438");
/// A warning of the `astli` reader.
pub const ASTLI_WARNING: Code = Code::warning("RTL0439");
/// A part of the sources that the `astli` reader leaves out.
pub const ASTLI_NOTE: Code = Code::note("RTL0440");
/// A construct that the `astli` reader has no form for.
pub const ASTLI_UNSUPPORTED: Code = Code::error("RTL0441");
/// A top module or a parameter that `astli` does not find or cannot set.
pub const ASTLI_TOP: Code = Code::error("RTL0442");
/// A setting of `elaborate` or `read` that the `astli` reader does not take.
pub const ASTLI_SETTING: Code = Code::error("RTL0443");
/// An `extern` module has no library cell of its name.
pub const EXTERN_NO_CELL: Code = Code::error("RTL0444");
/// An `extern` module is given parameters, which the library cell of its name does not have.
pub const EXTERN_PARAMETERS: Code = Code::error("RTL0445");
/// A setting of slang that is on and has no effect on the reader `astli`.
pub const ASTLI_NO_EFFECT: Code = Code::note("RTL0446");
/// slang marks a part of the design invalid and gives no error for it.
pub const INVALID_NO_ERROR: Code = Code::error("RTL0447");
/// An error that `downto` reports in the sources.
pub const DOWNTO_ERROR: Code = Code::error("RTL0448");
/// A warning that `downto` reports in the sources.
pub const DOWNTO_WARNING: Code = Code::warning("RTL0449");
// `RTL0450` (the relaxed rules of VHDL are on) is retired and never reused: they are the default, and
// each doubtful form that they accept has its own warning.
/// A construct that the lowering of `downto` has no form for.
pub const DOWNTO_UNSUPPORTED: Code = Code::error("RTL0451");
/// A top entity or a generic that `downto` does not find or cannot set.
pub const DOWNTO_TOP: Code = Code::error("RTL0452");
/// A setting of `elaborate` that `downto` does not take.
pub const DOWNTO_SETTING: Code = Code::error("RTL0453");
/// A fault of `downto` or of the lowering of its design.
pub const DOWNTO_FAULT: Code = Code::error("RTL0454");
/// Bits of a VHDL signal or variable are read and nothing drives them.
pub const VHDL_UNDRIVEN: Code = Code::warning("RTL0455");
/// Several drivers of a VHDL signal are made one.
pub const VHDL_DRIVERS_MERGED: Code = Code::note("RTL0456");
/// A value that the hardware does not have decides a VHDL expression.
pub const VHDL_METAVALUE: Code = Code::note("RTL0457");
/// A VHDL division by a constant 0.
pub const VHDL_DIVISION: Code = Code::note("RTL0458");
/// Regions of VHDL sources between comment directives are skipped.
pub const VHDL_REGIONS_SKIPPED: Code = Code::note("RTL0459");
/// A port between the languages has a form whose bits have no agreed order.
pub const MIXED_PORT_FORM: Code = Code::error("RTL0460");
/// An instance of a module of the other language gives a port the other direction.
pub const MIXED_PORT_DIRECTION: Code = Code::error("RTL0461");
/// An instance of a module of the other language lacks an input.
pub const MIXED_PORT_MISSING: Code = Code::error("RTL0462");
/// A name fits several names of the other language.
pub const MIXED_NAME_CASE: Code = Code::error("RTL0463");
/// No module of the other language has the name of an instance.
pub const MIXED_NO_MODULE: Code = Code::error("RTL0464");
/// An entry of the black boxes names an entity that several VHDL libraries have.
pub const VHDL_BLACK_BOX_LIBRARY: Code = Code::error("RTL0465");
/// The last of several architectures of an entity is used.
pub const VHDL_ARCHITECTURE: Code = Code::note("RTL0466");
/// The VHDL sources are too large for downto.
pub const DOWNTO_SIZE: Code = Code::error("RTL0467");

/// Every code of this crate, each with a summary and an explanation that ends with its
/// severity.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SOURCE_NOT_UTF8,
        summary: "source is not UTF-8",
        explanation: "A source or header file that was read as RTL is not valid UTF-8 text. \
                      The message names the file by its logical path and the byte offset of \
                      the first invalid byte. Convert the file to UTF-8. Severity: error.",
    },
    CodeInfo {
        code: PATH_TWICE,
        summary: "logical path given twice",
        explanation: "Two RTL files, sources or headers, have the same logical path. The \
                      message names the path. The worker finds a file by its logical path, so \
                      each path must name one file. Severity: error.",
    },
    CodeInfo {
        code: SOURCE_REPEATED,
        summary: "source file listed more than once",
        explanation: "A source file is listed again in `sources` of `read`, by the same \
                      path or by another path that names the same file (the canonical host \
                      path decides, so a symlink or a `.` segment does not make a second \
                      file). The file is read once, at its first position, and the warning names \
                      both positions (counted from 1) and both logical paths. Slang reads a \
                      file that it is given twice once as well, so the result does not depend \
                      on the repeat. Two different files, even with the same text, stay two \
                      files, and a module that both define is the error of slang. A repeat \
                      between sources and headers is `RTL0002`. Severity: warning.",
    },
    CodeInfo {
        code: SOURCE_EXTENSION,
        summary: "source file has no known RTL extension",
        explanation: "`read` takes the format of each source file from its extension (`.sv`, \
                      `.v`, `.svh` and `.vh` are RTL, in any case; the list is a convention, \
                      not a standard) and no content is sniffed. A source file has another \
                      extension, or none, and `extensions` does not list it. The message names \
                      the file by its logical path and lists the known extensions. Rename the \
                      file, or add its extension to `extensions`; the check stays on for every \
                      other file. A file of another format in the list is this error as well, \
                      because `read` reads RTL only. Headers are not checked. Severity: error.",
    },
    CodeInfo {
        code: RTL_ALREADY_READ,
        summary: "RTL already read",
        explanation: "The design already holds RTL sources. Reading RTL replaces nothing: \
                      start from a design without them. Severity: error.",
    },
    CodeInfo {
        code: DEFINE_NAME,
        summary: "define name not valid",
        explanation: "A macro definition has a name that is not an identifier: it must match \
                      `[A-Za-z_][A-Za-z0-9_$]*`. The message names it. Severity: error.",
    },
    CodeInfo {
        code: PATH_OUTSIDE_ROOTS,
        summary: "logical path is not relative",
        explanation: "The logical path of an RTL file or include directory is absolute, or it \
                      contains a `..` or `.` segment. A path under a named root of `read` \
                      is made relative to it first, so an absolute path here is under no root. \
                      The message names only the last segment of the path, or `the path` when \
                      that segment is empty, `.` or `..`, never a host directory. Give a \
                      relative path without `..` and `.` segments, or name a root that holds \
                      it. Severity: error.",
    },
    CodeInfo {
        code: PATH_EMPTY_SEGMENT,
        summary: "logical path has an empty segment",
        explanation: "A logical path of an RTL file or include directory is empty or has an \
                      empty segment, as in `a//b` or `a/`. The message names the path. Give \
                      a path of non-empty segments separated by single slashes. Severity: \
                      error.",
    },
    CodeInfo {
        code: ROOT_SPEC,
        summary: "root is not NAME=DIR",
        explanation: "A root of `read` is not written `NAME=DIR`: it has no `=`, its name \
                      is empty, is `.` or `..`, or has a character other than `A-Z a-z 0-9 . _ \
                      -`, or its directory is empty. The message gives the number of the \
                      root in the list, never its text, because the directory is a host path. \
                      Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "no top module given, or an empty name",
        explanation: "`elaborate` has an empty list of top modules, or a top module \
                      whose name is empty. Name at least one top module. Severity: error.",
    },
    CodeInfo {
        code: BLACK_BOX_ENTRY,
        summary: "black-box entry is malformed",
        explanation: "An entry of `black_boxes` of `elaborate` has a module name that is \
                      not an identifier (in a design of VHDL alone: not `entity` or \
                      `library.entity`), an empty cell name, a parameter that is not written \
                      `NAME=VALUE` with an identifier as the name, or a name in `ignore` that is \
                      not an identifier. The message names the entry. Severity: error.",
    },
    CodeInfo {
        code: BLACK_BOX_DUPLICATE,
        summary: "black-box entry names a parameter twice",
        explanation: "An entry of `black_boxes` of `elaborate` names one parameter twice: \
                      twice in `parameters`, twice in `ignore`, or once in each. A module has \
                      each parameter once, so the entry would not say which value it means. \
                      For a generic of VHDL, whose name has no case, `W` and `w` are one name. \
                      The message names the entry and the parameter. Severity: error.",
    },
    CodeInfo {
        code: PARAM_OVERRIDE,
        summary: "parameter override is not NAME=VALUE",
        explanation: "A parameter override of `elaborate` is not written `NAME=VALUE` \
                      with an identifier as the name. The message names the override. \
                      Severity: error.",
    },
    CodeInfo {
        code: NO_RTL,
        summary: "no RTL sources",
        explanation: "`elaborate` ran on a design that holds no RTL sources. Run \
                      `read` first. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_INVALID,
        summary: "exchange is not valid JSON of the schema",
        explanation: "The bytes of the slang exchange are not JSON, are cut short, or do not \
                      match the exchange schema: a missing required field, an unknown or \
                      duplicate field, or a field of the wrong type. The message gives the \
                      line and column and the reason. The worker and this program disagree \
                      on the format, or the file is damaged. Rebuild the worker from the \
                      pinned source. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_VERSION,
        summary: "exchange format or version not supported",
        explanation: "The `format` or `version` member of the slang exchange is not the one \
                      this program reads. The message names both values. Use a worker built \
                      for this program. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_NOT_CANONICAL,
        summary: "exchange is not canonical",
        explanation: "The slang exchange is valid JSON of the schema, but its bytes differ \
                      from the canonical form (no whitespace, members in schema order, \
                      integers without sign or padding, the string escapes of the format \
                      page), or it omits an optional member instead of writing `null`. The \
                      message gives the offset of the first byte that differs. Only \
                      canonical bytes are accepted, so equal designs give equal bytes. \
                      Severity: error.",
    },
    CodeInfo {
        code: INDEX_RANGE,
        summary: "exchange index out of range",
        explanation: "An index in the slang exchange (a type, module, variable, expression, \
                      statement, subroutine, construct record or file) points past the end \
                      of its table. The message names the table, the index and the table \
                      size. Severity: error.",
    },
    CodeInfo {
        code: INDEX_FORWARD,
        summary: "exchange index does not point backwards",
        explanation: "An operand or child index in the slang exchange is not below the index \
                      of the node that uses it, an instance names a module that is not \
                      earlier in the module list, or an array element or field type is not \
                      earlier in the type list. Tables are in dependency order, so this \
                      cannot be a valid design. The message names the table and both \
                      indices. Severity: error.",
    },
    CodeInfo {
        code: WIDTH_RULE,
        summary: "exchange width or constant rule violated",
        explanation: "The operand and result widths of an expression do not follow the rule \
                      of its operator (the format page lists them), or a constant is not \
                      lower-case hex without leading zeros, does not fit its width, or has \
                      overlapping x and z masks or value bits under them. The message names \
                      the module, the expression and the widths. Severity: error.",
    },
    CodeInfo {
        code: EXCHANGE_TOO_LARGE,
        summary: "exchange too large",
        explanation: "The slang exchange is larger than the limit of 4 GiB (a proposed \
                      value, 16 times the largest exchange of the corpus rounded up to a \
                      power of two). The size is taken before the file is read, so a larger \
                      file is not read. Reading holds the input, the parsed tables and one \
                      copy for the canonical check, about three times the input. The \
                      message gives the size and the limit. Severity: error.",
    },
    CodeInfo {
        code: MODULE_UNREACHABLE,
        summary: "exchange module not reachable from a top module",
        explanation: "A module in the slang exchange is neither a top module nor \
                      instantiated, directly or through other modules, by one. The worker \
                      sends only the elaborated hierarchy, so this is a worker bug. The \
                      message names the module. Severity: error.",
    },
    CodeInfo {
        code: SHARED_NODE,
        summary: "exchange node has more than one parent",
        explanation: "An expression or statement of the slang exchange is used by two \
                      parents (two operands, a statement and a procedure, and so on). Nodes \
                      form trees, so a shared node cannot be valid; it would also let a \
                      small file stand for an exponentially large tree. The message names \
                      the second use. Severity: error.",
    },
    CodeInfo {
        code: TYPE_WIDTH,
        summary: "exchange type width out of range",
        explanation: "A `bits` type of the slang exchange has width 0 or a width above the \
                      largest Word IR width. The message names the type and the width. \
                      Severity: error.",
    },
    CodeInfo {
        code: INST_CONNS,
        summary: "exchange instance has the wrong number of connections",
        explanation: "An instance in the slang exchange has a different number of \
                      connections than its callee has ports. The message gives both counts. \
                      Severity: error.",
    },
    CodeInfo {
        code: FIELD_SELECT,
        summary: "exchange field select does not fit its base",
        explanation: "A `field` expression of the slang exchange has a base that is not an \
                      unpacked struct, a field position past the last field, or a result \
                      type that is not the declared type of the field. The message names \
                      the expression. Severity: error.",
    },
    CodeInfo {
        code: MEMBER_SELECT,
        summary: "exchange member select does not fit its base",
        explanation: "A `member` expression of the slang exchange has a width of 0, bits \
                      past the width of its base, a bit offset plus width that overflows, or \
                      a width that differs from its result type. The message gives the \
                      numbers. Severity: error.",
    },
    CodeInfo {
        code: RANGE_SELECT,
        summary: "exchange range or part select does not fit its type",
        explanation: "A `range` or `part` expression of the slang exchange has a base or \
                      result that is not packed, a part width of 0, or a selected width \
                      times element width that differs from its result type. The message \
                      gives the bounds. Severity: error.",
    },
    CodeInfo {
        code: CONCAT_WIDTH,
        summary: "exchange concatenation or replication has the wrong width",
        explanation: "The items of a `concat`, or the count and operand of a `repl`, in the \
                      slang exchange are not packed or do not add up to the width of the \
                      result type. The message names the expression. Severity: error.",
    },
    CodeInfo {
        code: CALL_ARGS,
        summary: "exchange call or system function has wrong arguments",
        explanation: "A `call` expression of the slang exchange has a different number of \
                      arguments than the subroutine has, or an argument whose packed width \
                      differs from the formal; or a `sys` expression does not have exactly \
                      one argument. The message names the subroutine or function and the \
                      argument. Severity: error.",
    },
    CodeInfo {
        code: SYS_NAME,
        summary: "exchange names an unknown system function",
        explanation: "A `sys` expression of the slang exchange names a function other than \
                      `$signed`, `$unsigned`, `$countones`, `$onehot` and `$onehot0`. Every \
                      other system function is a construct record. The worker and this \
                      program disagree on the format. Severity: error.",
    },
    CodeInfo {
        code: SPAN_ORDER,
        summary: "exchange span starts after its end",
        explanation: "A span in the slang exchange has a start offset above its end \
                      offset. The message gives both offsets. Severity: error.",
    },
    CodeInfo {
        code: INDEX_SELECT,
        summary: "exchange element select does not match its base",
        explanation: "An `index` expression of the slang exchange has a base that is neither \
                      a packed vector nor an unpacked array, a packed select whose result \
                      width differs from its element width, or an array select whose result \
                      type is not the element type of the array. The message names the \
                      types. Severity: error.",
    },
    CodeInfo {
        code: LOCAL_INIT,
        summary: "exchange local variable has an initialiser in its entry",
        explanation: "A variable of kind `local` in the slang exchange has a non-null \
                      `init`. The initial value of a local variable is written in its \
                      `local` statement, and `init` stays null, so each initialiser has one \
                      encoding. The message names the variable. Severity: error.",
    },
    CodeInfo {
        code: INST_CALLEE,
        summary: "exchange instance names no callee or two callees",
        explanation: "An instance in the slang exchange sets both `module` and `library_cell`, or neither of them. Exactly one is required: a module of the exchange, or the name of a library cell for a module that the RTL instantiates and does not define. The message names the instance. Severity: error.",
    },
    CodeInfo {
        code: EMPTY_AGGREGATE,
        summary: "exchange aggregate type has no storage",
        explanation: "An unpacked struct type in the slang exchange has no fields, so it holds no bits, and an array of it would hold none either. The lowering splits an aggregate into one leaf per element or field and bounds the number of leaves by the bits, so a type without bits cannot be lowered. The message names the type. Severity: error.",
    },
    CodeInfo {
        code: INST_CONN_NAMES,
        summary: "exchange instance connection names do not fit its callee",
        explanation: "An instance of a module in the slang exchange has connection names (its connections follow the ports), or an instance of a library cell has a different number of connection names than connections. The message gives both counts. Severity: error.",
    },
    CodeInfo {
        code: LIB_CELL_DEFINED,
        summary: "exchange library cell has the name of a module",
        explanation: "An instance in the slang exchange names a library cell with the name of a module of the exchange. A module that the RTL defines is an instance of that module, never of a library cell. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: JUMP_OUTSIDE,
        summary: "break, continue or return outside its construct",
        explanation: "A `break` or `continue` is not inside a loop of its own procedure or subroutine, or a `return` is not inside a subroutine. The checker finds it in the statements of a procedure or subroutine. slang does not accept such code, so this is a bug of the worker. The message names the statement. Severity: error.",
    },
    CodeInfo {
        code: CASE_INSIDE_ITEM,
        summary: "case inside item is an inside expression",
        explanation: "An item of a `case inside` statement is an `inside` expression. A parenthesised `inside` expression used as an item is rejected too: it is a one-bit value that the selector would be compared with, which is not what a range item such as `[4:7]` means. A range item is in `ranges` of the item. This is a bug of the worker. Severity: error.",
    },
    CodeInfo {
        code: LOCAL_UNDECLARED,
        summary: "local variable used with no declaration in scope",
        explanation: "An expression of a procedure or subroutine uses a variable of kind `local` that no `local` statement declares in an enclosing scope, and that is not an argument, the result or a `foreach` variable of its subroutine. The exchange holds one `local` statement for each declaration of a local variable, so this is a bug of the worker. The message names the variable. Severity: error.",
    },
    CodeInfo {
        code: POSITIONAL_CONN,
        summary: "exchange connection to a library cell has no pin name",
        explanation: "A connection name of an instance of a library cell in the slang exchange is empty. The worker does not know the pins of an undefined module, so it can emit only connections by name, and it reports a positional connection to an undefined module as an error. The message names the instance and the connection. Severity: error.",
    },
    CodeInfo {
        code: SLANG_FAILED,
        summary: "slang worker failed",
        explanation: "The slang worker ended with a non-zero exit code other than 4 (which \
                      is `RTL0437`). The message gives the exit code and the end of the \
                      standard error text. A worker that ends with 0 and writes no exchange \
                      is the runner error `WRK0104`. Severity: error.",
    },
    CodeInfo {
        code: RTL0201,
        summary: "z value is not lowered",
        explanation: "A constant has z bits outside a tri-state driver. A z value is lowered only as the idle arm of a tri-state driver, `assign y = en ? d : 'z;` or `en ? 'z : d`, whose idle arm is a constant of z bits only; that is `word.tristate`. The Word IR has no other high-impedance value. A z constant in any other place, a partly z constant as an arm, and a tri-state form in a procedure are this error. The message names the mask of the z bits. Drive z only through a tri-state driver. Severity: error.",
    },
    CodeInfo {
        code: RTL0202,
        summary: "bits have more than one driver",
        explanation: "Two sources write the same bits of a variable or net: two continuous assignments, an assignment and an instance output, an assignment and an input port, a net declaration assignment (`wire w = x;`, IEEE 1800-2023 10.3.1) and another driver, or an assignment that joins pad wires and another driver of its left side. The message names the variable, the bits and both sources with their locations (for a connection of pad wires, the bit and the connection). Each bit may have one driver; drive disjoint bits, or merge the sources into one. Severity: error.",
    },
    CodeInfo {
        code: RTL0203,
        summary: "bits are read and never driven",
        explanation: "Bits of a variable or net are read and no source drives them. A net reads as z (IEEE 1800-2023 6.6), a variable reads as the initial value of its declaration if it has one, else as the default of Table 6-7 (0 for a two-state type, x for a four-state type). The Word IR has no z or x, so z and x are a don't-care. The message names the variable and the bits, says what each range reads as, and the location is the first read. There is one warning per variable. Drive the bits, or declare an initial value. Severity: warning.",
    },
    CodeInfo {
        code: RTL0204,
        summary: "latch inferred in a combinational procedure",
        explanation: "A combinational procedure (`always_comb`, or an `always` with an implicit or level-sensitive event list) does not assign some bits on every path, so those bits keep their old value (IEEE 1800-2023 9.2.2.2), and something reads them: another procedure, a continuous assignment, an instance, an output port, or the procedure itself on a path where it has not assigned them. They become a latch (`word.latch`) whose enable is the condition under which the bits are assigned. The message names the variable and the bits. Assign the bits on every path, or write `always_latch` if a latch is meant. Severity: warning.",
    },
    CodeInfo {
        code: RTL0205,
        summary: "more than one asynchronous control",
        explanation: "The event list of an edge-sensitive procedure has the clock and two or more other events. A Word IR register has one asynchronous reset, so a second asynchronous control cannot be lowered. The message names the events. Use one asynchronous control, and make any other reset synchronous. Severity: error.",
    },
    CodeInfo {
        code: RTL0206,
        summary: "asynchronous reset value not constant",
        explanation: "The reset branch of an edge-sensitive procedure assigns a value that is not a constant, once the branch has run: it reads a signal or a register, or an `if` or `case` on a signal gives the variable different constants on different paths. The branch may hold `if`, `case`, loops and calls; they run, and a condition or bound that is a constant or a parameter is folded. Bits that exactly one continuous assignment drives are the value of that assignment, also through a chain of such reads, so they are constants when that value is; bits that a procedure, a port, an instance output or tri-state drivers drive, or that assignments drive in a loop, are not, and a read of a variable with such bits among others is not a constant either. The asynchronous reset of a Word IR register has a constant value, so the value must be known when the register is built. The message names the variable. Assign a constant in the reset branch, or make the reset synchronous. Severity: error.",
    },
    CodeInfo {
        code: RTL0207,
        summary: "no clock event",
        explanation: "An edge-sensitive procedure has no event that is its clock: the outer `if` of its body tests every event as an asynchronous control. The clock is the event whose signal the outer `if` does not test. The message names the events. Add the clock to the event list, or test the clock signal only in the logic. Severity: error.",
    },
    CodeInfo {
        code: RTL0208,
        summary: "event list misses a variable that the body reads",
        explanation: "An `always` procedure with a level-sensitive event list (no `posedge` or `negedge`) reads a variable that its list does not name. The procedure is lowered as combinational logic, so the missing name does not change the result, but a simulation would not run the body when that variable changes, and simulation and synthesis would differ. The message names the variables. Add them to the list, or write `@*` or `always_comb`. A variable that the body reads only before it assigns it is `RTL0285` instead, because a name in the list does not help there. Severity: warning.",
    },
    CodeInfo {
        code: RTL0209,
        summary: "loop iterations above the limit",
        explanation: "A procedure unrolls more loop iterations than `frontend.unroll_limit` (proposed 65536). The count covers the whole procedure, with its nested loops and the loops of the subroutines that it calls. The reset branch of a register is plain assignments, so it has no loop. The limit bounds the work and the size of the lowered logic. The message names the limit. Reduce the loop, or raise the knob. Severity: error.",
    },
    CodeInfo {
        code: RTL0210,
        summary: "loop bound not constant",
        explanation: "The condition or the count of a loop is not a constant after the lowering has propagated the constants of the loop variables, so the loop cannot be unrolled, and no conjunct of the condition bounds it: a `for`, `while` or `do while` loop whose condition is a conjunction is unrolled with the data dependent part as a guard when one conjunct reads a loop variable and is a constant, or compares a constant with a value narrower than the compare. The message names the loop. Make the bound depend only on constants and on loop variables that the loop itself updates with constants, or add a conjunct that bounds the loop. Severity: error.",
    },
    CodeInfo {
        code: RTL0211,
        summary: "recursive subroutine call",
        explanation: "A subroutine calls itself, directly or through other subroutines. Calls are inlined, so a recursion has no end. The message names the subroutine. Write the recursion as a loop. Severity: error.",
    },
    CodeInfo {
        code: RTL0212,
        summary: "array above the size warning",
        explanation: "A variable of an unpacked array type has more storage than `frontend.array_warn_bits` bits (default 4096). An array is stored as registers, latches or wires, one per element, with a mux tree for every read with a computed index, so a large memory gives a large netlist. The message names the variable, its bits and the knob. Raise the knob if the size is meant, or use a memory macro. Severity: warning.",
    },
    CodeInfo {
        code: RTL0213,
        summary: "operand must be constant here",
        explanation: "The right side of `==?` and `!=?` is computed where the RTL needs a constant, because the x and z bits of the constant are the wildcards. The message names the operator. Rewrite the expression so that the right side is a constant. The operator `**` never raises this code: a computed exponent of any width is lowered, and base 2 with an unsigned exponent of any width is a shift. Severity: error.",
    },
    CodeInfo {
        code: RTL0215,
        summary: "initial value of a register ignored",
        explanation: "A variable that an edge-sensitive procedure writes (a register) has an initial value in its declaration. A register without reset starts unknown in the netlist, so the value has no effect (see the construct table, `variable declaration assignment`). The note is folded: one per module, naming the variables. Reset the register if a start value is needed. Severity: note.",
    },
    CodeInfo {
        code: RTL0216,
        summary: "input port not connected",
        explanation: "An instance leaves an input port of its module open. The input is a don't-care: a net floats, and a four-state variable is x. Bits of a variable that have a default value read it (`RTL0284`), and only the others are a don't-care. The message names the instance, the port and the module. Connect the port to a value. Severity: warning.",
    },
    CodeInfo {
        code: RTL0217,
        summary: "combinational loop through assignments only",
        explanation: "Continuous assignments drive variables from each other in a loop and no logic is in it, as in `assign a = b; assign b = a;`. There is no value that the loop can take from an operator or a port. A loop that has logic in it is left in the Word IR and the verifier reports it as a combinational cycle. The message names the variables of the loop. Break the loop. Severity: error.",
    },
    CodeInfo {
        code: RTL0218,
        summary: "always without event control",
        explanation: "An `always` procedure has no event control at the top: its body holds its own timing controls (a delay, a wait or an event control inside), which describes simulation behaviour and not logic. The message names the procedure. Put one event control at the top (`always @(...)`), or use `always_comb` or `always_ff`. Severity: error.",
    },
    CodeInfo {
        code: RTL0219,
        summary: "event list is not a clock plus asynchronous controls",
        explanation: "The event list of a procedure mixes edge events (`posedge`, `negedge`) with plain events, or an `always_ff` has an event without an edge (`edge` or a plain signal). A register needs edge events only: one clock and, if any, one asynchronous control. The message names the event. Write the list with `posedge` and `negedge`, or use a combinational procedure for the plain events. Severity: error.",
    },
    CodeInfo {
        code: RTL0220,
        summary: "reset test does not match the asynchronous control",
        explanation: "A register has an asynchronous control in its event list, and the outer `if` of the body does not test that signal as a plain test with the level of its edge. `negedge rst_n` needs `if (!rst_n)` or `if (rst_n == 0)`, and `posedge rst` needs `if (rst)`. The message says what the test does. Write the reset test first, with the level of the edge. Severity: error.",
    },
    CodeInfo {
        code: RTL0222,
        summary: "storage above the Word IR value width",
        explanation: "A variable of an unpacked array or struct type has more storage than the largest Word IR value, 16777216 bits. It is stored as one packed leaf per element or field, and the leaves together must fit one value. The size comes from the declared ranges in 64 bits, so nothing is allocated for an array that is too large. The message names the variable and its bits. Use a smaller array. Severity: error.",
    },
    CodeInfo {
        code: RTL0223,
        summary: "expression is not a packed value",
        explanation: "The expression lowering got a form that has no packed value in this place: an assignment or a call of a subroutine that returns nothing where a value is needed, an assignment pattern of a type that is not an unpacked array or struct, or an expression whose type is not packed where a packed value is needed. The message names the form. Severity: error.",
    },
    CodeInfo {
        code: RTL0252,
        summary: "lowering state is inconsistent",
        explanation: "The lowering found its own state inconsistent: a variable, expression, statement, subroutine, construct record or type that the checked exchange does not hold, a variable without the state that the driver plan made for it, bits outside a variable that the plan checked, a tri-state merge without its drivers or its tri-state values, an operand stack that runs short, or an expression that gives no value; or it got a form that the worker never writes, a compound assignment with an operator that has no compound form. The exchange check rules each of these out, so it is a bug of the tool and not of the RTL. The message names what is missing. Severity: error.",
    },
    CodeInfo {
        code: RTL0253,
        summary: "continuous target outside its variable drives nothing",
        explanation: "A continuous assignment or an output connection of an instance writes a constant select that lies wholly outside its variable: `assign y[5] = a;` on `logic [3:0] y`, or `assign m[4] = a;` on an array of four elements. A write with an invalid index does nothing (IEEE 1800-2023 7.4.5, page 156, for an array element; 11.5.1, page 296, for a part of a vector), so the target drives no bit and the value is dropped. The message names the variable. Severity: note.",
    },
    CodeInfo {
        code: RTL0254,
        summary: "continuous target partly outside its variable",
        explanation: "A continuous assignment or an output connection of an instance writes a constant select of which only some bits are inside its variable: `assign y[5:2] = a;` on `logic [3:0] y`. A write affects only the bits that are in range (IEEE 1800-2023 11.5.1, page 296), so the target drives the bits inside the variable and the other bits of the value are dropped. The message names the variable and the indices of the select that it drives, as written and both included (`[3:2]` here); the payload has them as `left` and `right`. Severity: note.",
    },
    CodeInfo {
        code: RTL0255,
        summary: "left side is not a variable or a select of one",
        explanation: "The left side of an assignment, an output or inout argument, or an output connection of an instance is a form that cannot be written: not a variable, a select of a variable, or a concatenation of those. The message names the form. Severity: error.",
    },
    CodeInfo {
        code: RTL0257,
        summary: "constant select sticks out of an element with a computed index",
        explanation: "A left side selects bits of an element of an unpacked array with a computed index, with a constant select that is partly outside the element, as in `mem[i][5:2] <= d;` on elements of `logic [3:0]`. The lowering writes such an element for each value of the index, and clips a select only when its start is computed. The message names the select. Select bits that are inside the element. Severity: error.",
    },
    CodeInfo {
        code: RTL0224,
        summary: "constant exponent too large",
        explanation: "The exponent of `**` is a constant that needs more than 64 bits, so the repeated multiplication that lowers it would not end. The message gives the width of the exponent. Use a smaller exponent. Severity: error.",
    },
    CodeInfo {
        code: RTL0225,
        summary: "unknown value reaches a 2-state conversion",
        explanation: "A value that can be x, such as a division by zero or an index out of range of a four-state type, is converted to a two-state type. IEEE 1800-2023 6.11.2 turns x into 0 there, but the Word IR has no x: the value stays a don't-care, which optimisation may pick freely. The note is folded: one per run, with the number of conversions and the first location. Make the value defined before the conversion if 0 is meant. Severity: note.",
    },
    CodeInfo {
        code: RTL0226,
        summary: "undefined module is not a library cell",
        explanation: "The RTL instantiates a module that it does not define, and the name is not a cell of the loaded library set, or no library set is loaded. A module that matches a cell by name is a library module; any other undefined module is an error. The message names the module and says whether a library set is loaded. Define the module, or load the library that has the cell. Severity: error.",
    },
    CodeInfo {
        code: RTL0227,
        summary: "library cell connections do not match its ports",
        explanation: "An instance of a library cell connects a name that is not a signal port of the cell (a pin that does not exist, or a power, ground, analog, bidirectional or internal pin), or connects a port twice. The message names the instance, the cell and the port. Connect the signal pins of the cell by name. Severity: error.",
    },
    CodeInfo {
        code: RTL0229,
        summary: "continuous assignment index not constant",
        explanation: "The target of a continuous assignment, or an output connection of an instance, selects bits with an index that is computed. A continuous driver writes fixed bits, so the index must be constant. The message names the variable. Use a constant index, or write the bits in a procedure. Severity: error.",
    },
    CodeInfo {
        code: RTL0230,
        summary: "initial value not constant",
        explanation: "The initial value of a variable reads another variable. The initial value of a variable that nothing drives is a constant of the Word IR, so it cannot depend on a signal. The message names both variables. Use a constant initial value. Severity: error.",
    },
    CodeInfo {
        code: RTL0231,
        summary: "module not lowered because a callee failed",
        explanation: "A module instantiates a module that did not lower, so its instances have no ports to connect to and the module is skipped. The errors of the callee are reported once, and this note says which modules were skipped because of them. The message names the module and the callee. Fix the callee first. Severity: note.",
    },
    CodeInfo {
        code: RTL0232,
        summary: "library cell pin is a bus",
        explanation: "An instance of a library cell connects a pin by a name that the cell has only as the bits of a bus (`D` for `D[0]`, `D[1]`, and so on). Bus pins are not supported: the Word IR port of a pin is one bit. The message names the pin and one bit of the bus. Connect the bits by their names `D[0]`, `D[1]`, one connection each. Severity: error.",
    },
    CodeInfo {
        code: RTL0233,
        summary: "cycle not split because of the limit",
        explanation: "A cycle of bitwise ops that exists only by the width of a vector (for example a ripple written as one vector assignment) is rewritten bit by bit, which makes one op per result bit. The ops of this cycle have more result bits together than the limit of 1048576 (proposed), so it was not rewritten and stays in the Word IR, where the verifier reports it as a combinational cycle (`WRD0104`). The message gives the result bits and the limit. Write the logic in smaller vectors. Severity: note.",
    },
    CodeInfo {
        code: RTL0234,
        summary: "subroutine called from a continuous context writes a variable",
        explanation: "A function that is called from a continuous assignment, a net declaration assignment or an instance connection writes a variable that is not its own (an output argument, or a variable of the module). A continuous context has no process that holds the write, so the call can only compute a value. The message names the variable and the subroutine. Return the value instead, or call the subroutine from a procedure. Severity: error.",
    },
    CodeInfo {
        code: RTL0235,
        summary: "local variable read before it is assigned",
        explanation: "A variable that is local to a procedure, a block or a subroutine is read on a path where it was not assigned. It reads as the default of IEEE 1800-2023 Table 6-7 (0 for a two-state type and x, which is a don't care here, for a four-state type). The message names the variable and the bits. There is one warning per variable and procedure. Assign the variable before the read. Severity: warning.",
    },
    CodeInfo {
        code: RTL0236,
        summary: "foreach has more loop variables than array dimensions",
        explanation: "A `foreach` names more loop variables than the array has unpacked and declared packed dimensions (IEEE 1800-2023 12.7.3), or targets a type with no declared bounds. The message names the number of variables and of dimensions. Use a `for` loop or match the loop variables to the declared dimensions. Severity: error.",
    },
    CodeInfo {
        code: RTL0237,
        summary: "write with a computed index above the limit",
        explanation: "A procedure writes a variable with an index that is computed, and the logic that selects the written bits would need more than 4194304 ops (proposed): for a bit or part select the product of the width of the variable and the width of the select, for an element of an unpacked array the number of combinations of elements that the computed indices reach times the width of the element plus one op per index (`combos * (width + levels)`); when the element has a bit or part select with a computed start as well, the bits of the element times the width of the select replace the width of the element. The message gives the numbers. Narrow the select, or write the bits with constant indices in a loop. Severity: error.",
    },
    CodeInfo {
        code: RTL0238,
        summary: "subroutine calls above the limit",
        explanation: "A procedure inlines more subroutine calls than `frontend.unroll_limit` (proposed 65536). The count covers the whole procedure, with the calls inside the subroutines that it calls, and a continuous assignment with calls counts as one. The limit bounds the work and the size of the lowered logic. The message names the limit. Raise the knob, or call the subroutine fewer times. Severity: error.",
    },
    CodeInfo {
        code: RTL0239,
        summary: "side effect in an operand that may not run",
        explanation: "An assignment, or a call of a subroutine that writes a variable that is not its own (an output or inout argument, or a variable of the module), is the right operand of `&&`, `||` or `->`, or an arm of `?:`. The lowering runs a call or an assignment of an expression before the expression, so the write would happen on every path and not only where the operand runs. The message names the form. Move the call or assignment to a statement of its own under an `if`. Severity: error.",
    },
    CodeInfo {
        code: RTL0240,
        summary: "write outside the variable does nothing",
        explanation: "A procedure writes a select that lies wholly outside the variable, with an index that the loop propagation folded to a constant: a write of `c[8]` to `logic [7:0] c`, or of `mem[4]` to an array of four elements. The write does nothing (IEEE 1800-2023 7.4.5 and 11.5.1), so the lowering drops it. The note is folded: one per variable and procedure, with the number of writes and the first location. Severity: note.",
    },
    CodeInfo {
        code: RTL0244,
        summary: "bits outside the variable are not written",
        explanation: "A procedure writes a select of which only some bits are inside the variable, with an index that is a constant after loop propagation: the last step of `c[i + 1 +: 2]` over `logic [7:0] c` writes `c[8:7]`. A write affects only the bits that are in range (IEEE 1800-2023 11.5.1), so the lowering writes those and drops the others. The note is folded: one per variable and procedure, with the number of writes and the first location. Severity: note.",
    },
    CodeInfo {
        code: RTL0245,
        summary: "tri-state drivers of a net cover different bits",
        explanation: "Two tri-state drivers write bits of one `wire` or `tri` net, and the bits they write overlap without being the same range: `y[3:0]` and `y[5:2]`. Only drivers of the same bits are merged into one resolved value (see `RTL0247`), so the lowering does not choose how to resolve the overlap. The message names the net, the overlapping bits and both drivers with their locations. Drive the same range from every driver, or split the net. Severity: error.",
    },
    CodeInfo {
        code: RTL0246,
        summary: "tri-state output of an instance has no single enable",
        explanation: "A tri-state output of an instance drives the same bits as another tri-state driver, and its module gives no enable for the output. A module that another module instantiates exports the enable of an output that one `word.tristate` (or one instance below) drives as one more output port, `<port>#en`, and the instances on a net are merged like assignments (see `RTL0247`). An output built from several tri-state parts with their own enables (a concatenation of tri-state drivers, such as `y[3:2]` and `y[1:0]` driven apart) and a tri-state port of an unpacked type (one Word port per leaf) have no such enable. A module also gives none when it is a top, even if another module instantiates it, when a port named `<port>#en` already exists, and when the data of its tri-state driver reads a net that can be z (the rule of `RTL0249`). The drivers then cannot be merged into one resolved value, and the message ends with the reason. The message names the net, the bits and both drivers with their locations. Drive the whole output from one tri-state driver in the callee, remove the cause named in the message, or drive the net with one instance. Severity: error.",
    },
    CodeInfo {
        code: RTL0247,
        summary: "tri-state drivers merged",
        explanation: "Two or more tri-state drivers (`assign y = en ? d : 'z;`, a net declaration assignment or an instance output that exports its enable, see `RTL0246`) write the same bits of a `wire` or `tri` net. Each bit of the net takes one value: the data of the enabled drivers, and a free value (`undef`) when no enable is set; the drivers are merged into one `word.tristate` whose enable is the `or` of the enables and whose data is a priority `mux` in the order of the drivers. IEEE 1800-2023 6.6.1 (Table 6-2) gives x for a bit in which two enabled drivers differ, as the resolution function of `std_logic` in IEEE 1076-2008 does; that is a free value in the two-state Word IR, which `refine_undef` refines and records. A bit in which the enabled drivers agree has their value, also beside one in which they differ. The note is folded: one per merged range, with the net, the bits and the driver count. Severity: note.",
    },
    CodeInfo {
        code: RTL0248,
        summary: "more than one tri-state driver of a uwire net or a variable",
        explanation: "Two or more tri-state drivers (`assign y = en ? d : 'z;`) write the same bits of a `uwire` net, which allows one driver (IEEE 1800-2023 6.6.2), or of a variable, which a continuous assignment drives once. The drivers are not merged. The message names the net, the bits and both drivers with their locations. Declare the net `wire` or `tri` to merge the drivers, or drive it once. Severity: error.",
    },
    CodeInfo {
        code: RTL0249,
        summary: "tri-state driver reads a net that can be z",
        explanation: "One of several tri-state drivers of a net has data that reads a net that can be z: a net with undriven bits, a tri-state driver, or an assignment that reads such a net. Where that driver is enabled it drives z, which Table 6-2 of IEEE 1800-2023 treats as no driver, and the two-state data of the merge cannot say so. The message names the driver, the net it drives and the net it reads. Drive the data from a net that is never z, or read it through a variable. Severity: error.",
    },
    CodeInfo {
        code: RTL0251,
        summary: "check of a shared temporary stopped",
        explanation: "Several plain `always` procedures write one variable. It would be a temporary of each of them, with no driver, if each assigns all of it before it reads it, but the check of one of the procedures that name it stopped before it could tell: it needs more steps than the limit of 4194304 (proposed), or a subroutine that the procedure calls calls itself. The variable keeps its drivers, so its writers are reported as `RTL0202`. The message names the variable, the procedure and the reason. Call fewer nested subroutines from the procedure, or give the variable to one procedure. Severity: note.",
    },
    CodeInfo {
        code: RTL0258,
        summary: "static variable of a subroutine read before the call writes it",
        explanation: "A subroutine that is not `automatic` has static arguments, result and local variables (IEEE 1800-2023 13.3.1, page 339, and 13.4.2, page 344), which keep their values from one call to the next (13.3.2, page 339). A call is inlined with fresh variables, as for an `automatic` subroutine; that gives the same values only when the call writes each static variable before it reads it. This call reads bits of one on a path where the call has not written them, so it would see the value of an earlier call: an argument or a local read before it is assigned, an output argument that a path does not assign, or a result that a path does not assign. A `case` whose constant items cover every two-state value of its selector has no path that matches no item (12.5, page 320), also for a four-state selector: the lowering carries no x or z. The message names the variable, the subroutine and the bits. Assign the variable on every path before the read, or declare the subroutine `automatic`. Severity: error.",
    },
    CodeInfo {
        code: RTL0259,
        summary: "continuous slice of an unpacked array partly outside the dimension",
        explanation: "A continuous assignment or an output connection of an instance writes a slice `a[i:j]` of an unpacked array with constant bounds, of which only some elements are inside the dimension: `assign mem[2:5] = src;` over `logic [7:0] mem [0:3]`. IEEE 1800-2023 7.4.5 (page 156) defines only an invalid index, not a slice that sticks out. The tool reads it by analogy with 11.5.1 for packed vectors: the elements inside are driven and the others of the value are dropped. This reading is ours. The message names the variable and the indices of the slice that it drives, as written and both included (`[2:3]` here); the payload has them as `left` and `right`. A packed part select that sticks out is `RTL0254`. Severity: note.",
    },
    CodeInfo {
        code: RTL0260,
        summary: "slice of an unpacked array partly outside the dimension is not written",
        explanation: "A procedure writes a slice `a[i:j]` of an unpacked array with constant bounds, also below a computed index (`g[s][1:3]`), of which only some elements are inside the dimension. IEEE 1800-2023 7.4.5 (page 156) defines only an invalid index, not a slice that sticks out. The tool reads it by analogy with 11.5.1 for packed vectors: the elements inside are written and the others are dropped. This reading is ours. The note is folded: one per variable and procedure, with the number of writes and the first location. A packed part select that sticks out is `RTL0244`. Severity: note.",
    },
    CodeInfo {
        code: RTL0261,
        summary: "data of a tri-state output of an instance reads a net that can be z",
        explanation: "One of several tri-state drivers of a net is an output of an instance whose module exports its enable (see `RTL0246`), and the data of that output, through the continuous assignments of the module, reads an input port whose connection reads a net that can be z: a net with undriven bits, a tri-state driver, or an assignment that reads such a net. Where that driver is enabled it drives z, which Table 6-2 of IEEE 1800-2023 treats as no driver, and the two-state data of the merge cannot say so. The enable of the output and the inputs that reach the data only through a procedure or a variable are not checked. The message names the instance, the net it drives, the input port and the net that its connection reads. Connect the port to a net that is never z, or read it through a variable in the module. Severity: error.",
    },
    CodeInfo {
        code: RTL0262,
        summary: "reset branch assigns a variable on some paths only",
        explanation: "The reset branch of a register with an asynchronous control assigns a variable on some paths of an `if`, `case` or loop that depend on a signal, and not on the others: `if (!rst_n) begin if (en) q <= 0; end`. IEEE 1800-2023 says that the process runs when an event of its list occurs (9.4.2, page 232) and that a nonblocking assignment that does not run leaves the variable as it was (10.4.2, page 252, 12.4, page 315), so `q` resets to 0 at an event where `en` is 1 and holds where it is 0. A Word IR register resets to a constant whenever its asynchronous control is active, with no condition, and a hold under a condition in front of the register would act at clock edges only. The tool does not lower a register whose reset depends on a signal in that way. Conditions that are constants or parameters fold, and a variable that the folded branch does not assign is a register that holds while the reset is active. The message names the variable and its bits. Assign the variable on every path of the reset branch, or move the condition out of the reset branch. Severity: error.",
    },
    CodeInfo {
        code: RTL0263,
        summary: "slice of an unpacked array that sticks out of its dimension is selected again",
        explanation: "A left side selects from a slice of an unpacked array whose bounds are partly outside the dimension, as in `u[0:3][k]` on `logic [7:0] u [0:2]`. IEEE 1800-2023 7.4.5 defines only an invalid index, and the lowering reads a slice that sticks out by analogy with 11.5.1 only when nothing selects from it. The message names the slice. Select the elements that are inside the dimension. Severity: error.",
    },
    CodeInfo {
        code: RTL0241,
        summary: "clock cannot be told from a reset",
        explanation: "An edge-sensitive procedure has two events and the outer `if` of its body tests neither of them as a reset, so either could be the clock. The message names the events. Test the reset signal in the outer `if`. Severity: error.",
    },
    CodeInfo {
        code: RTL0242,
        summary: "reset event is not one signal",
        explanation: "The asynchronous event of a register is an expression that reads no variable or several variables, so the outer `if` cannot test it as a reset. The message names the event. Use one signal as the asynchronous control. Severity: error.",
    },
    CodeInfo {
        code: RTL0243,
        summary: "always_ff without an event list",
        explanation: "An `always_ff` procedure has no event list, or an `always` has an empty one, so it has no clock. slang does not accept this, so it is a bug of the worker. Severity: error.",
    },
    CodeInfo {
        code: RTL0250,
        summary: "constant table above the array size limit",
        explanation: "A parameter or localparam of an unpacked array or structure type (a ROM or lookup table such as `localparam logic [7:0] ROM [0:15] = '{...}`) is read with an index that is not constant, and its value has more bits than `frontend.array_warn_bits`. The read is a tree of `mux` ops over the elements (IEEE 1800-2023 6.20.2, 7.4.5), so its size grows with the table. The message gives the bits and the knob. Raise the knob, or shrink the table. Severity: warning.",
    },
    CodeInfo {
        code: RTL0264,
        summary: "the replacements of a constant fold come back to themselves",
        explanation: "The fold that runs after the drivers of a module are resolved replaces an op by a value, and following the replacements of an operand never ends. This is a fault of the tool, not of the design: a replacement is never a value that has one. The message names the value. Report it with the design that raised it. Severity: error.",
    },
    CodeInfo {
        code: RTL0265,
        summary: "identical constant drivers merged",
        explanation: "Two or more continuous assignments drive the same bits of one variable with the same defined constant, such as `assign a = '0;` in every iteration of a generate loop. IEEE 1800-2023 6.5 forbids multiple continuous assignments to a variable. The drivers are merged into one driver of the constant, which gives the value that every one of them gives. Every driver must write the same range of the variable with the same constant: a constant with an x or z bit, another constant, a value that is not a constant, a range that only overlaps another, a procedural driver and any driver of a net are `RTL0202`. The message names the variable, the bits and every driver with its location. Drive the bits from one assignment. Severity: warning.",
    },
    CodeInfo {
        code: RTL0266,
        summary: "black-box module matches no entry",
        explanation: "The `black_boxes` of `elaborate` name this module definition, so each of its modules must be an instance of a library cell, but no entry has the parameter values of this module. An entry matches a module when the definition is its `module`, every parameter of the module that the entry does not name in `ignore` is listed with the value that slang gives, as text, and the entry lists no parameter that the module does not have. The message names the module and lists all of its parameter values. Add an entry for these values, or remove the definition from `black_boxes`. Severity: error.",
    },
    CodeInfo {
        code: RTL0267,
        summary: "black-box port does not fit the cell",
        explanation: "A module that stands for a library cell (by a `black_boxes` entry of `elaborate`, or as an `extern` module) has a port that does not fit the pins of the cell. A port `p` of one bit is the pin `p`, or `p[0]` when the cell has no pin `p`; a port of `w` bits is the pins `p[0]` to `p[w-1]`, bit `k` on `p[k]` (the type of the port is `RTL0271`). Each pin must exist, be a signal or clock pin and have the direction of the port (an inout port needs signal or analog pins that are inout); every signal input of the cell must be reached by a port, and no two ports may have the name of one pin or bus. Outputs and pads may be left out. A later module, component or entity that names the same cell may list its ports in another order and may leave out other outputs and pads, but each of its ports must have the name and the width that the cell has: the ports of the first one and, for each output or pad that this leaves out, one port per pin or, for a whole bus that is left out, one port of the bus. A cell that the RTL first instantiates by its name has one port per signal input and output pin, and no pad. So `p` of two bits after `p[0]` and `p[1]` of one bit each is refused. The link of a SystemVerilog and a VHDL half has the same rule for a cell that both use. The message names the module, the port or pin and the cell, and what differs. Severity: error.",
    },
    CodeInfo {
        code: RTL0268,
        summary: "black-box entry matches no module",
        explanation: "An entry of `black_boxes` of `elaborate` matches no module of the elaborated design: no module has its definition name and parameter values. The entry does nothing. The message names the entry. Severity: warning.",
    },
    CodeInfo {
        code: RTL0269,
        summary: "black-box module is a top",
        explanation: "A module that a `black_boxes` entry of `elaborate` makes an instance of a library cell is a top module of the design, so there is no instance to replace. The message names the module. Severity: error.",
    },
    CodeInfo {
        code: RTL0270,
        summary: "module matches black-box entries of different cells",
        explanation: "Two or more entries of `black_boxes` of `elaborate` match the same module and name different cells, so the cell of its instances is not decided. The message names the module and the cells. Severity: error.",
    },
    CodeInfo {
        code: RTL0271,
        summary: "black-box port type does not bind bit by bit",
        explanation: "A module that stands for a library cell (by a `black_boxes` entry of `elaborate`, or as an `extern` module) has a port whose type does not bind its bits to the pins by their index. Bit `k` of a port goes to pin `p[k]`, so a port must be a packed vector whose packed ranges all run down to 0 (`[n:0]`, `[m:0][n:0]`) and whose width is a whole number of the elements that the ranges count (an array of a packed struct has the width of its elements in each): a range such as `[0:3]` or `[8:1]` would put a bit on another pin, and an unpacked array or struct, even of one element, has no packed bit order of its own. The message names the module, the port, its declared range or kind of type, and the cell. Severity: error.",
    },
    CodeInfo {
        code: RTL0272,
        summary: "logic reads an inout",
        explanation: "An expression of the module reads a net that is an `inout` port of the module, or a net that is connected to an `inout` pin of an instance. An `inout` is a pad wire: it passes through the hierarchy to the pins that use it and is read by no logic of the design. Reading it is tri-state logic, which is not supported. The message names the net. Remove the read, or connect the net to an input pin of a black box that stands for the pad cell. Severity: error.",
    },
    CodeInfo {
        code: RTL0273,
        summary: "logic drives an inout",
        explanation: "An assignment of the module drives a net that is an `inout` port of the module, or a net that is connected to an `inout` pin of an instance, including a drive of `'z` or an enable (`en ? d : 'z`). A pad wire is driven by an output pin of an instance only (the pad cell), not by logic of the design, so a driver on an `inout` is tri-state logic, which is not supported. The message names the net. Drive the net from an output pin of a black box that stands for the pad cell. Severity: error.",
    },
    CodeInfo {
        code: RTL0274,
        summary: "inout pin connection is not one select of a net",
        explanation: "An `inout` pin of an instance is connected to something other than a net, a constant select of a net or a concatenation of them, such as an expression or a select whose index is computed, or an `inout` port of a module is an unpacked array or struct that has several leaves, or the connection has another width than the pin. A pad wire is a range of one net, a pin on a concatenation is cut at its items, and the bits of a pin and of its wire are the same. The message names the instance, the pin and what is wrong. Connect the pin to nets or constant selects of nets. Severity: error.",
    },
    CodeInfo {
        code: RTL0276,
        summary: "keep on a signal that no register holds",
        explanation: "A variable or net is declared with the attribute `keep` (`(* keep *)`, `keep = 1` or `keep = \"true\"`), and no register or latch of the lowered module holds it: it is an input, a combinational signal or a net, so there is no state to keep and the attribute has no effect. Only a register or latch gets the keep flag. The message names the signal and the location is its declaration. Move the attribute to the register, or remove it. Severity: note.",
    },
    CodeInfo {
        code: RTL0277,
        summary: "identical constant net drivers resolved",
        explanation: "Two or more continuous assignments drive the same bits of one `wire` or `tri` net with the same defined constant. Under IEEE 1800-2023 Table 28-8, equal 0 or 1 drivers resolve to that value, so they are merged into one driver of the constant. Every driver must write the same range of the net with the same defined constant: a constant with an x or z bit, another constant, a non-constant value, a partial overlap, or a `uwire` net are `RTL0202`. The message names the net, the bits and every driver with its location. Severity: note.",
    },
    CodeInfo {
        code: RTL0278,
        summary: "instantiated module has no body",
        explanation: "A module that is instantiated has ports and no body: no procedure, continuous assignment, instance or subroutine, and no output that starts from a value, so every output is undriven. It is a library cell or a black box that is bound to no library cell and is not a `black_boxes` entry of `elaborate`. Reading the outputs as undriven bits (`RTL0203`) would make them don't-cares that optimisation folds to constants. The message names the module and the number of instances. Bind the module to a cell of the loaded library set (an `elaborate` `black_boxes` entry) or give it a body. A module with no output is not an error. Severity: error.",
    },
    CodeInfo {
        code: RTL0279,
        summary: "port with a direction on a pad wire",
        explanation: "A port of the module that is declared `input` or `output` is connected to an `inout` pin of an instance, directly or through a port of a callee that is itself lowered as an `inout` port by this rule. Such a net is a bond-pad net (a generated pad wrapper declares `input pad` and passes it to the `PAD` pin of a pad cell), so the port is lowered as an `inout` port of the Word module, a member of the attach list like any `inout` port, written after the ordinary ports. The message names the module, the port and the declared direction. A port is a pad port whole: all its bits must be on `inout` pins, and a port that is only partly on a pad wire is `RTL0280`. Logic that reads or drives the net is still `RTL0272` or `RTL0273`. Severity: note.",
    },
    CodeInfo {
        code: RTL0280,
        summary: "port with a direction partly on a pad wire",
        explanation: "A port of the module that is declared `input` or `output` is connected to `inout` pins in some of its bits, and its other bits are not. A port on a pad wire is lowered as an `inout` port whole (`RTL0279`), so its other bits would lose their direction and reach no logic. The message names the port and its declared direction. Connect all bits of the port to `inout` pins, or split the port. Severity: error.",
    },
    CodeInfo {
        code: RTL0281,
        summary: "port with a direction on a pad wire, not lowered as inout",
        explanation: "A net that the attach list holds is the net of a port that still has a direction. The rule of `RTL0279` and the scan of the `inout` pins find the nets by one function, so this is a fault of the tool, not of the design. The message names the port and the module. Report it with the module. Severity: error.",
    },
    CodeInfo {
        code: RTL0282,
        summary: "assignment to a pad wire is not a connection of pad wires",
        explanation: "A continuous assignment (or a net declaration assignment) has nets, constant selects of nets or concatenations of them on both sides, and some bit of a side is on a pad wire, a wire of an `inout` pin or port. Such an assignment is a connection, not logic: the bits of both sides are one wire, the first item of a side being its most significant bits, and its left side is the target. It is an error when the two sides have different widths, or when a side has bits on a pad wire and bits that are on none. The message names the left side (`to`) and the right side (`from`). Give both sides the same width and put all bits of each side on pad wires, or none. An assignment with logic on a pad wire is `RTL0272` or `RTL0273`. Severity: error.",
    },
    CodeInfo {
        code: RTL0283,
        summary: "assignment shorts two pad wires",
        explanation: "A continuous assignment (or a net declaration assignment) with no logic on either side joins two wires that each have an `inout` pin of an instance on them, such as the PAD pins of two pad cells. A connection of pad wires makes the bits of both sides one wire, so the two pads would be shorted. The message names the two sides. Connect each pin to its own port, or to the same net. Severity: error.",
    },
    CodeInfo {
        code: RTL0284,
        summary: "input port not connected, reads its default value",
        explanation: "An instance leaves an input port of its module open, and the port is a variable (`input var`). Such a port holds the default initial value of its type (IEEE 1800-2023, 23.3.3.2 and Table 6-7): 0 for two-state bits, and the initial value of a struct member that declares one. Four-state bits have no default value and are reported by `RTL0216`. The message names the instance, the port and the module. Connect the port if the default value is not intended. Severity: note.",
    },
    CodeInfo {
        code: RTL0285,
        summary: "combinational procedure reads bits before it assigns them",
        explanation: "A combinational procedure (`always_comb`, `always_latch`, or an `always` with an implicit or level-sensitive event list) reads bits of a variable on a path where it has not assigned them, and assigns them later on that path. In simulation the statements run in order, so the read sees the value that the previous run of the procedure left (IEEE 1800-2023 10.4.1), and the assignment does not run the procedure again: the implicit sensitivity leaves out what the procedure writes (9.2.2.2.1), and an event control does not wait while the body runs (9.4.2). The lowered logic has no previous run: the read gets the value that is assigned later. So simulation and the logic can differ, and the procedure does not describe combinational logic (9.2.2.2). A nonblocking assignment takes effect after the body (10.4.2), so it comes after every read; it is no case where the event list has the variable, because the new value runs the procedure again. There is one warning for each procedure and variable. The message names the variable and the bits, and the locations are the first such read and its assignment. Move the assignment in front of the read, or give the bits a default value at the top of the procedure. Severity: warning.",
    },
    CodeInfo {
        code: RTL0301,
        summary: "construct ignored",
        explanation: "The RTL uses a construct that has no effect on the synthesised logic, such as an `initial` block, a delay or a display task. The construct is skipped. There is one note per construct and context, with the number of uses and the first location. Severity: note.",
    },
    CodeInfo {
        code: RTL0302,
        summary: "construct not supported",
        explanation: "The RTL uses a construct that the frontend does not lower, for example a simulation-only construct, 4-state case equality or a class. The coverage page `systemverilog.md` lists every construct with its class and the reason. A construct in a position where its value is needed is reported with this code even if its row is ignored, because a value cannot be dropped. There is one error per construct and context, with the number of uses and the first location. Rewrite the RTL without the construct. Severity: error.",
    },
    CodeInfo {
        code: RTL0303,
        summary: "construct record disagrees with the table",
        explanation: "A construct record names a construct that the construct table does not have, or one that the table marks as supported. The worker and the table disagree, so this is a bug in the tool and not in the RTL. Severity: error.",
    },
    CodeInfo {
        code: RTL0304,
        summary: "string-only logic dropped",
        explanation: "The RTL declares a `string` variable, assigns it, or formats into it with `$sformat` or `$swrite`, and nothing else reads it (IEEE 1800-2023 6.16, 21.3.3). Strings are not hardware, so the declaration and the statements that only write it are dropped. A string literal used as a packed value is not dropped: it is lowered as its bit value (5.9). A read of a string variable as an operand, or a string value that reaches a register, an output or a port that is read, is `RTL0302`. There is one note per construct and context, with the number of uses and the first location. Severity: note.",
    },
    CodeInfo {
        code: SLANG_ERROR,
        summary: "slang error",
        explanation: "slang reported an error while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Fix the source. Severity: error.",
    },
    CodeInfo {
        code: SLANG_WARNING,
        summary: "slang warning",
        explanation: "slang reported a warning while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: warning.",
    },
    CodeInfo {
        code: SLANG_NOTE,
        summary: "slang note",
        explanation: "slang reported a note while it parsed or elaborated the sources. The \
                      location is the span in the source file and the payload names the \
                      slang diagnostic. Severity: note.",
    },
    CodeInfo {
        code: SLANG_CUT,
        summary: "slang diagnostics are incomplete",
        explanation: "slang stopped before it visited the whole design, at its error limit or \
                      because the hierarchy cannot be elaborated, so errors after that point \
                      are not listed. The message gives the limit. Fix the listed errors and \
                      run again. Severity: error.",
    },
    CodeInfo {
        code: INCLUDE_OUTSIDE,
        summary: "include of a file that cannot be in the request",
        explanation: "An `include` names an absolute path, or a path that leaves the request through `..`. The worker reads only the files of the request, so such a file is never read. The message names the path. An include of a name that is not in the request is the slang error `RTL0401`. Fix the path, or give the file to the request. Severity: error.",
    },
    CodeInfo {
        code: CELL_NO_PINS,
        summary: "connection to an undefined module has no pin name",
        explanation: "The RTL connects an instance of a module that it does not define by position or with `.*`. The worker does not know the pins of the cell, so it cannot name them. Connect by name. Severity: error.",
    },
    CodeInfo {
        code: CELL_PARAMS,
        summary: "parameter on an undefined module",
        explanation: "The RTL overrides a parameter of an instance of a module that it does not define. The instance is a library cell, and a library cell has no parameters. Remove the override. Severity: error.",
    },
    CodeInfo {
        code: WORKER_CANNOT,
        summary: "construct without a form in the exchange",
        explanation: "The worker met a node that has no form in the exchange and no row in the construct table, and writes this error instead of a node that it cannot fill. Each node that the worker checks this way (a void value as an operand, a replication count that is not a constant, a part select whose bounds are not constants, and the like) is one that slang reports as an error of its own first, so a design that slang accepts is not known to reach it. The message names the node. Report the case, since the table should then have a row for it. Severity: error.",
    },
    CodeInfo {
        code: INVALID_NO_ERROR,
        summary: "part of the design is invalid without an error of slang",
        explanation: "slang marks a statement or an expression invalid and gives no error for it, only a warning or nothing, and no other error refuses the design. The mark spreads to the statement or assignment around it, and a block that holds one invalid statement is invalid as a whole, so the worker has no logic to send for it and the design would be missing that logic. An example is a `force` of a streaming concatenation, for which slang only warns. The location is the innermost statement or expression that is invalid; a warning of slang (`RTL0402`) at the same place names the cause. Code that holds no logic of the design (a generate branch that is not taken, a module that is not instantiated, a subroutine that nothing calls, an `initial` procedure) is not checked. Write the statement in a form that slang accepts, or remove it. Severity: error.",
    },
    CodeInfo {
        code: INCLUDE_CHAIN,
        summary: "chain of includes is longer than the worker follows",
        explanation: "An `include` has a spelling that slang does not hold (such as `../inc/x.svh` from `inc/y.svh`), though it names a file of the request once normalised. The worker registers the file under that spelling and parses again, at most 8 times, one level of nested includes per parse. This include is on a level beyond that, so it is not followed and its text is missing from the design. The message names the path. Include the file by a spelling that needs no normalising (a name found through the include directories), or flatten the chain. Severity: error.",
    },
    CodeInfo {
        code: COMPAT_APPLIED,
        summary: "compat mode vcs is on",
        explanation: "The knob `frontend.compat` is `vcs`, so the worker gives slang the settings of its `--compat=vcs`: twelve compilation flags, the severities of some diagnostics, a space after the backslash of a macro line continuation, and the search of the include directories before the directory of the including file. The flags let slang accept what other tools accept and IEEE 1800-2023 does not, such as an implicit conversion of an integral value to an enum type, a use of a name before its declaration or a hierarchical name in a constant expression. The message names every flag. A design that the standard rejects is read as the other tool reads it; check that the meaning is the intended one. Severity: note.",
    },
    CodeInfo {
        code: USE_BEFORE_DECLARE,
        summary: "a name may be used before its declaration",
        explanation: "The knob `frontend.allow_use_before_declare` is on, so slang does not report an error for a name that is used before its declaration, which IEEE 1800-2023 does not allow. The name binds to the declaration that follows in the same scope, also when an outer scope declares the same name, so a use that meant the outer name now reads the inner one; check such names. The note is not raised when `frontend.compat` is `vcs`, which sets the same flag and says so in `RTL0411`. Severity: note.",
    },
    CodeInfo {
        code: TRANSLATE_OFF_APPLIED,
        summary: "text between translate_off and translate_on is skipped",
        explanation: "The knob `frontend.translate_off` is on, so the reader of the sources skips the text between a comment that starts a region (`// pragma translate_off`, `// pragma synthesis_off`, `// synopsys translate_off`, `// synopsys synthesis_off`, `// synthesis translate_off` or `// xilinx translate_off`) and the comment that ends it (the same word with `_on`), as if it had been commented out. The text is not read, so a construct in it raises nothing and drives nothing. These are the formats that `read_slang` of Yosys reads by default. The message lists them and counts the regions skipped; the slang worker counts an included file once for each inclusion, `astli` once. A start comment with no end comment is an error (`UnclosedTranslateOff` of slang, `RTL0401`, or `RTL0438` of `astli`): the region reaches the end of the file. A start comment inside a region is skipped text, and the region ends at the first end comment. Switch the knob off to read the regions. Severity: note.",
    },
    CodeInfo {
        code: SYNTHESIS_DEFINE_APPLIED,
        summary: "the macro SYNTHESIS is defined",
        explanation: "The knob `frontend.synthesis_define` is on, so the macro `SYNTHESIS` has the value `1`, as in a synthesis flow (`read_slang` of Yosys defines it unless told not to). Code under `` `ifdef SYNTHESIS `` is read and code under `` `ifndef SYNTHESIS `` is not. A define of the same name in the request wins and the macro is not defined again. The message lists the defines in effect. Switch the knob off to leave the macro undefined. Severity: note.",
    },
    CodeInfo {
        code: HIER_REF,
        summary: "hierarchical reference in synthesised logic is not supported",
        explanation: "A synthesised expression reads or writes a signal by a hierarchical name that reaches into another instance: a signal inside an instance (`u.sig`, `u.v[3].sig`), a signal of an enclosing instance or a signal reached from the root (IEEE 1800-2023 23.6 to 23.8). Hierarchical references are not synthesisable hardware, and the lowering works on one module and its ports, so the reference is refused. The message names the path as slang resolved it. Connect the signal through a port of the instance. A path that stays inside the module (a label of a generate block, an element of a loop generate, the name of the module itself) is a local name and raises nothing. A reference inside an assertion, an `initial` or `final` procedure, a system task call or a region that is not read (`translate_off`) raises nothing. A name through an interface port or an interface instance to a signal of the interface is that signal, not a hierarchical reference. Severity: error.",
    },
    CodeInfo {
        code: IFACE_NO_MODPORT,
        summary: "interface port without a modport",
        explanation: "An interface port has no modport, neither in its declaration (`bus_if p`) nor in the connection (`.p(i.m)`). The frontend flattens an interface port into one port per signal, and the modport lists the signals and gives each its direction (IEEE 1800-2023 25.5, page 786), so a port without one has signals with no direction: without a modport every net and variable of the interface is accessible as `inout` or `ref` (25.5, page 788), and flattening cannot give a signal one driving side. The message names the port. Name a modport in the port declaration or in the connection. Severity: error.",
    },
    CodeInfo {
        code: IFACE_GENERIC,
        summary: "generic interface port",
        explanation: "A port is declared with the keyword `interface` and not with the name of an interface (IEEE 1800-2023 25.3.3, page 784), so it takes any interface and its declaration does not say which signals it has. The frontend flattens an interface port into one port per signal of the modport, from the declaration of the port. The message names the port. Name the interface in the port declaration. Severity: error.",
    },
    CodeInfo {
        code: IFACE_ALIAS,
        summary: "one interface port reaches a signal twice",
        explanation: "One interface port (such as an array of interface ports) reaches the same signal of an interface instance more than once, so one signal would map to two ports under the same port symbol. Distinct interface ports of one module may connect to the same interface instance. The message names the port. Connect each element of the port to a distinct interface instance. Severity: error.",
    },
    CodeInfo {
        code: IFACE_OF_IFACE,
        summary: "interface with an interface port",
        explanation: "An interface has an interface port, so it is connected to another interface (IEEE 1800-2023 25.4, page 785). An interface is part of the module that declares it, and its signals are variables of that module, so an interface port of an interface has no module to cross. The message names the interface and the port. Severity: error.",
    },
    CodeInfo {
        code: IFACE_IN_IFACE,
        summary: "interface instance inside an interface",
        explanation: "An interface declares an instance of another interface (IEEE 1800-2023 25.3, page 781). An interface instance is part of the module that declares it, with the signals of the interface as variables named after the instance; an interface inside an interface would need those names to nest, which the frontend does not do. The message names the outer interface and the inner instance. Declare both interfaces in the module. Severity: error.",
    },
    CodeInfo {
        code: COND_UNKNOWN,
        summary: "condition reads an x or z",
        explanation: "The condition of an `if` statement or of a generate `if` reads a constant with x or z bits, as a parameter set to `1'bx` has, and is unknown where no known bit is 1. IEEE 1800-2023 takes an unknown condition as false (12.4 for a statement, 27.5 for a generate construct), so the branch is taken only where the condition is a known 1, and the frontend does the same. A condition that is a constant takes the `else` branch. A condition that also reads signals is evaluated with only the bits of the constants unknown, through `&&`, `||`, `!`, `==` and `!=`: `en && P` never takes the branch and `en || P` takes it where `en` is 1. The conditions of `&&&` are joined by a logical and first, so a condition that another one decides (`1'b0 &&& P`) raises nothing. Each constant subexpression is judged by its own value, so a known select of an unknown parameter (`P[3]`), `P === 1'bx` and `1'b0 && P` raise nothing, a value with a known 1 bit is true as an operand of `&&`, and the x and z bits on the right of `==?` and `!=?` and in the set of `inside` are wildcards (11.4.6, 11.4.13). The check does not weigh the other operands, so a part that a signal decides (`P | a`) is warned too. Not covered: a constant that reaches the condition through an operator other than those above, through a variable or through a function argument, a generate `case` and a loop condition; there the condition is lowered with the unknown bits as don't-cares. The message names the part, the condition and the kind of `if`; the location is the condition. A conditional expression `c ? a : b` with an unknown condition is another rule (11.4.11 merges the two operands) and raises nothing. Give the parameter a defined value. Severity: warning.",
    },
    CodeInfo {
        code: UNKNOWN_TWO_STATE,
        summary: "unknown value converted to a two-state type",
        explanation: "A constant value with x or z bits is converted to a two-state type (`bit`, `int`, `byte`, `shortint`, `longint`), as in `localparam bit P = 1'bx;`. IEEE 1800-2023 6.11.2 converts the unknown bits to 0, so the object is defined and a later condition on it is not unknown. The worker raises it for the declaration of a parameter or variable in a module, package or compilation unit (an override of a parameter included) and for an assignment, with the object, the original value and what it is (a parameter, an overridden parameter, a variable or an assignment); and for any other conversion of a constant in an expression that the worker sends: an explicit cast (`int'(4'bx)`), a port connection to a two-state port, the argument of a call, a returned value, a local variable of a procedure with an initial value (`bit b = 1'bx;`) and the right side of a declaration whose object is four-state. That message names the conversion, the value and the type. The location is the value. In an assignment to a concatenation with operands of both kinds, or to a streaming concatenation, each operand takes its bits by its own type: the lowering raises the warning there, once, at the assignment. Not detected: a value that is not a constant (a variable or net that holds x only at run time) and an expression that the worker evaluates and does not send (a generate condition, a parameter expression other than the initial value of the declaration, a constant function call). A parameter or variable of a four-state type (`logic`, `reg`, `integer`) keeps the unknown value and raises nothing here. Declare the object four-state, or give it a defined value. Severity: warning.",
    },
    CodeInfo {
        code: UNKNOWN_CASE,
        summary: "selector of a case has x or z bits",
        explanation: "The selector of a `case` statement (not `casez`, `casex` or `case inside`) is a constant with x or z bits, as a parameter set to `4'bx1xx` has. IEEE 1800-2023 12.5 compares the selector with each item by case equality, which includes the x and z bits, so an item matches only with the same value and the same x and z bits, and with no such item the `default` branch is taken. The frontend does the same and takes the `default` when no item has the bits of the selector. The message names the selector and its value; the location is the selector. A selector that reaches the `case` through a variable or a function argument is not detected, and the lowering treats its unknown bits as don't-cares. Give the parameter a defined value. Severity: warning.",
    },
    CodeInfo {
        code: DUP_VAR_NAME,
        summary: "two variables of a module have one name",
        explanation: "Two variables of a module that are not of kind `local` have the same name, so a name would stand for two different things. The worker names a variable by the path of its blocks and escapes the characters of an identifier that could be mistaken for the path, so this is a bug of the worker. The message names the variable. Severity: error.",
    },
    CodeInfo {
        code: FIELD_INIT,
        summary: "exchange struct member initial value does not fit the member",
        explanation: "The initial value of a member of an unpacked struct in the slang exchange (`init` of a field, IEEE 1800-2023 7.2.2) is not lower-case hex without leading zeros, needs more bits than the storage of the member type, has x and z masks that overlap, or has value bits under a mask. The message names the type and the field. Severity: error.",
    },
    CodeInfo {
        code: CASE_RANGE_KIND,
        summary: "value ranges on a case item that is not of a case inside",
        explanation: "An item of a `case`, `casez` or `casex` statement of the slang exchange has value ranges in `ranges`. Only an item of a `case inside` statement holds ranges (IEEE 1800-2023 12.5.4, page 324). This is a bug of the worker. The message names the module. Severity: error.",
    },
    CodeInfo {
        code: SLICE_SELECT,
        summary: "exchange slice of an unpacked array does not match its base",
        explanation: "A `range` expression of the slang exchange has an unpacked array as its base, and its result is not an unpacked array of the element type of the base whose `left` equals `msb` and whose `right` equals `lsb`, so it has `|msb - lsb| + 1` elements, and that goes the way the base dimension goes (IEEE 1800-2023 7.4.5, page 156: a slice name of an unpacked array is an unpacked array; 7.6, page 160: elements correspond left to right). The message gives the numbers. Severity: error.",
    },
    CodeInfo {
        code: REORDER_BLOCK,
        summary: "exchange reorder has a block of 0 bits",
        explanation: "A `reorder` expression of the slang exchange has `block` 0. A stream is cut into blocks of `block` bits (IEEE 1800-2023 11.4.14.2, page 292), and the slice size of a streaming operator is at least 1. The message names the expression. Severity: error.",
    },
    CodeInfo {
        code: VHDL_LIBRARY_NAME,
        summary: "VHDL library name is not valid",
        explanation: "A VHDL library name given to `read` is not a valid basic VHDL identifier (`[A-Za-z][A-Za-z0-9_]*`, IEEE Std 1076-2008 15.4.2). The message names the invalid library. Severity: error.",
    },
    CodeInfo {
        code: NO_COMPILATION_UNIT,
        summary: "SystemVerilog read has no compilation_unit",
        explanation: "A `read` call with SystemVerilog or Verilog sources did not set `compilation_unit` (`single` or `per_file`). IEEE 1800-2023 3.12.1 leaves the compilation unit mode to the tool, so it has no default. Severity: error.",
    },
    CodeInfo {
        code: GHDL_FAILED,
        summary: "GHDL worker failed",
        explanation: "The pinned GHDL worker exited with a non-zero code instead of writing the exchange, so elaboration stopped. The message gives the exit code and the tail of standard error. Severity: error.",
    },
    CodeInfo {
        code: GHDL_ERROR,
        summary: "GHDL error",
        explanation: "An error reported by GHDL while parsing, analysing or elaborating the VHDL sources. The message is GHDL's own message and the payload carries its diagnostic name. Severity: error.",
    },
    CodeInfo {
        code: GHDL_WARNING,
        summary: "GHDL warning",
        explanation: "A warning reported by GHDL while parsing, analysing or elaborating the VHDL sources. The message is GHDL's own message and the payload carries its diagnostic name. Severity: warning.",
    },
    CodeInfo {
        code: GHDL_NOTE,
        summary: "GHDL note",
        explanation: "A note reported by GHDL while elaborating the VHDL sources. The message is GHDL's own message and the payload carries its diagnostic name. Severity: note.",
    },
    CodeInfo {
        code: VHDL_NO_TOP,
        summary: "no top VHDL entity found",
        explanation: "The VHDL sources contain no entity matching the requested top name, or no entity at all when auto-discovering the top unit. Name an existing entity in `top`. Severity: error.",
    },
    CodeInfo {
        code: VHDL_HIER_TOO_DEEP,
        summary: "VHDL hierarchy depth exceeded the limit",
        explanation: "Elaboration of VHDL entity and component instances exceeded the hierarchy depth limit of the GHDL worker (`max_hierarchy_depth`, 128). Check for recursive instantiation. Severity: error.",
    },
    CodeInfo {
        code: VHDL_ENUM_BINARY,
        summary: "VHDL enumeration uses binary encoding",
        explanation: "A user-defined VHDL enumeration type is encoded in binary using the minimum number of bits to hold its literals, in declaration order (IEEE Std 1076.6-2004). Severity: note.",
    },
    CodeInfo {
        code: MIXED_DUPLICATE_MODULE,
        summary: "module defined in both SystemVerilog and VHDL",
        explanation: "The same module or entity name is defined in both the SystemVerilog/Verilog sources and the VHDL sources of one mixed-language design. Rename one of the definitions. Severity: error.",
    },
    CodeInfo {
        code: MIXED_PORT_UNKNOWN,
        summary: "cross-language instance connects an unknown port",
        explanation: "An instance crossing between SystemVerilog/Verilog and VHDL connects a pin name that does not match any port of the target module or entity. Check the port list names. Severity: error.",
    },
    CodeInfo {
        code: MIXED_PORT_SHAPE,
        summary: "cross-language port connection has a mismatched shape",
        explanation: "A connection on an instance crossing between SystemVerilog/Verilog and VHDL does not match the type kind or bit width of the target module or entity port. Align the port shapes. Severity: error.",
    },
    CodeInfo {
        code: MIXED_CYCLE,
        summary: "cross-language instantiation cycle",
        explanation: "Modules across SystemVerilog/Verilog and VHDL instantiate each other in a cycle, so no topological elaboration order exists. Break the hierarchy cycle. Severity: error.",
    },
    CodeInfo {
        code: MIXED_NO_TOP,
        summary: "top module not found in mixed-language sources",
        explanation: "A top module or entity named in `elaborate` was not found in either the SystemVerilog/Verilog sources or the VHDL sources of a mixed-language design. Check the top name. Severity: error.",
    },
    CodeInfo {
        code: SECCOMP_SANDBOX,
        summary: "worker denied itself file access with seccomp",
        explanation: "The slang or GHDL worker denies itself every file access before it reads the sources, so that the result depends only on the files of the request. The kernel has no Landlock (before Linux 5.13, or Landlock is disabled), so the worker installed a seccomp filter instead: every system call that opens, creates, executes, removes, links, renames, truncates or probes a path, and every socket, fails with a permission error, and the files it opened before stay usable. The guarantee is the same as under Landlock, and the result is the same. A test of this path asks the worker for seccomp also where the kernel has Landlock, and the message then says so. The message names the worker. Severity: note.",
    },
    CodeInfo {
        code: NO_SANDBOX,
        summary: "worker cannot deny itself file access",
        explanation: "The slang or GHDL worker denies itself every file access before it reads the sources, so that an include cannot read the host, and it does not run without that. On Linux it uses Landlock, or a seccomp filter where the kernel has no Landlock; on macOS it uses the sandbox of the system (`sandbox_init`). It ended with exit code 4 because none of them could be set up (the end of standard error names the reason, such as a kernel without seccomp filters or an architecture other than x86_64 and aarch64), or it ended with 0 and its report of the sandbox names no mechanism that the runner knows, or not seccomp when the job asked for seccomp (the message quotes the report). Severity: error.",
    },
    CodeInfo {
        code: ASTLI_ERROR,
        summary: "astli error",
        explanation: "The knob `frontend.sv_reader` is `astli`, and `astli` reported an error while it read or elaborated the sources, or a comment starts a `translate_off` region that no comment ends (`unclosed-translate-off`). The location is the span in the source file and the payload names the diagnostic of `astli`. Fix the source. Severity: error.",
    },
    CodeInfo {
        code: ASTLI_WARNING,
        summary: "astli warning",
        explanation: "The knob `frontend.sv_reader` is `astli`, and `astli` or the lowering of its design reported a warning: the payload names it, and the location is the span in the source file. `undriven` names bits that are read and that nothing drives, which are don't-cares in the Word IR; `ignored` names an attribute `keep`, which this reader does not take over. Severity: warning.",
    },
    CodeInfo {
        code: ASTLI_NOTE,
        summary: "part of the sources left out by the astli reader",
        explanation: "The knob `frontend.sv_reader` is `astli`, and a part of the sources has no effect on the logic, such as an attribute, the initial value of a register or what only a simulation runs. There is one note per message, with the number of uses and the first location; the payload names the finding. Severity: note.",
    },
    CodeInfo {
        code: ASTLI_UNSUPPORTED,
        summary: "construct without a form for the astli reader",
        explanation: "The knob `frontend.sv_reader` is `astli`, and the design uses a construct that this reader has no form for in the Word IR, such as an interface port with no modport, a tri-state driver, a library cell that is connected by position or a name that reaches into another module. There is one error per use, with its location, and nothing is left out in silence. The page of the crate `sc-astli` lists the constructs. Rewrite the RTL, or read the design with `slang`. Severity: error.",
    },
    CodeInfo {
        code: ASTLI_TOP,
        summary: "top module or parameter not found by astli",
        explanation: "The knob `frontend.sv_reader` is `astli`, and a top module of `elaborate` is not in the sources, or a parameter override does not fit a top module: the module has no such parameter, the parameter is local or a type, or the value is no literal of its type. An override applies to every top module, so each of them needs the parameter. The message names both. Severity: error.",
    },
    CodeInfo {
        code: ASTLI_SETTING,
        summary: "setting not taken by the astli reader",
        explanation: "The knob `frontend.sv_reader` is `astli`, and the run asks for something that this reader does not do: a design that mixes SystemVerilog and VHDL. The run stops, because the result would not be what the setting asks for. The message names the setting. Leave it out, or read the design with `slang`. Severity: error.",
    },
    CodeInfo {
        code: EXTERN_NO_CELL,
        summary: "extern module has no library cell",
        explanation: "The knob `frontend.sv_reader` is `astli`, and the design instantiates an `extern` module (IEEE 1800-2023, 23.5) that stands for no library cell. An `extern` module declares the ports of a block that has no source, so it is the cell of its name in the loaded library set, unless an entry of the `black_boxes` of `elaborate` names another cell. The message names the module and says whether a library set is loaded. Load the library that has the cell, name the cell in `black_boxes`, or read the source of the module. Severity: error.",
    },
    CodeInfo {
        code: EXTERN_PARAMETERS,
        summary: "extern module given parameters its cell does not have",
        explanation: "The knob `frontend.sv_reader` is `astli`, and an instance gives an `extern` module parameter values that are not the defaults it declares. The module stands for the library cell of its name, which has no parameters, so the values would be lost. The message names the module and the values. Declare one `extern` module per cell and choose it in the RTL, or name the cell of these values in the `black_boxes` of `elaborate`. Severity: error.",
    },
    CodeInfo {
        code: ASTLI_NO_EFFECT,
        summary: "setting of slang without effect on the astli reader",
        explanation: "The knob `frontend.sv_reader` is `astli`, and `frontend.compat` is `vcs` or `frontend.allow_use_before_declare` is on. Both make slang accept what IEEE 1800-2023 does not allow. `astli` has no such mode, so it reads the sources as without the setting, and what it refuses is `RTL0438`. It takes a name that is used before its declaration. When an outer scope declares the same name, such a use reads the outer one, as the standard says, while slang with the setting reads the one that follows. The message names the setting. Severity: note.",
    },
    CodeInfo {
        code: DOWNTO_ERROR,
        summary: "downto error",
        explanation: "An error that the VHDL library `downto` reports while it analyses or elaborates the sources. The location is the span in the source file, more locations are the places that the message names after it, and the payload has the code of `downto`. Fix the source. Severity: error.",
    },
    CodeInfo {
        code: DOWNTO_WARNING,
        summary: "downto warning",
        explanation: "A warning that the VHDL library `downto` reports while it analyses or elaborates the sources, such as a form that the standard does not have and that the relaxed rules accept. The result does not depend on it, except for a limit of the library that leaves a value unknown: each use of such a value is an error. The location is the span in the source file, more locations are the places that the message names after it, and the payload has the code of `downto`. Severity: warning.",
    },
    CodeInfo {
        code: DOWNTO_UNSUPPORTED,
        summary: "VHDL construct without a form in the Word IR",
        explanation: "The design uses a VHDL construct that `downto` or the lowering of its design does not turn into hardware, such as a `wait` statement in a loop, a register with two clocks or a directive `translate_off` without its `translate_on`. There is one error per use, with its location, and nothing is left out in silence. A reason that `downto` gives has its code in the message. The page of the crate `craft-downto` lists the constructs. Rewrite the source. Severity: error.",
    },
    CodeInfo {
        code: DOWNTO_TOP,
        summary: "top entity or generic not found by downto",
        explanation: "The top of `elaborate` is no entity or configuration of the VHDL sources, a value for a generic does not fit the top entity (it has no such generic, the value is no literal of its type, or the generic has two values), or several libraries of the sources have a unit of its name and the top does not say which one it is. A name is `entity` or `library.entity`. The message names the top or the generic. Severity: error.",
    },
    CodeInfo {
        code: DOWNTO_SETTING,
        summary: "setting not taken by downto",
        explanation: "The run asks for something that the VHDL library `downto` does not do: an edition of the language other than IEEE Std 1076-2008, more than one top entity, or a design that also has SystemVerilog sources. The run stops, because the result would not be what the setting asks for. The message names the setting. Severity: error.",
    },
    CodeInfo {
        code: DOWNTO_FAULT,
        summary: "fault of the VHDL reader",
        explanation: "The VHDL library `downto` or the lowering of its design stopped with an internal error, gave no result and no reason, or got no thread to run on. It says nothing about the sources, and the design is as it was. Unless the system has no thread left, this is a bug of the reader. The message has its text. Severity: error.",
    },
    CodeInfo {
        code: VHDL_UNDRIVEN,
        summary: "bits of a VHDL object are read and never driven",
        explanation: "Bits of a VHDL signal or variable are read, nothing drives them, and their declaration gives no initial value. In VHDL they keep the leftmost value of their type, which is 'U' for `std_ulogic` (IEEE 1076-2008, 6.4.2.3 and 6.4.2.4), and the Word IR has no such value, so they are a don't-care. The message names the signal or variable. Drive the bits, or declare an initial value. Severity: warning.",
    },
    CodeInfo {
        code: VHDL_DRIVERS_MERGED,
        summary: "drivers of a VHDL signal merged",
        explanation: "Several drivers of a VHDL signal drive the same bits and are made one. Three-state drivers give the value of the one that is on, and a bit in which two that are on differ is a free value, where the resolution function of `std_logic` gives 'X' (IEEE 1076-2008, 4.6). Drivers that are always on are made one only when they have the same value. The message names the signal and the bits. Severity: note.",
    },
    CodeInfo {
        code: VHDL_METAVALUE,
        summary: "metavalue or high impedance in a VHDL expression",
        explanation: "A VHDL expression depends on a value that the hardware does not have. A static metavalue ('U', 'X', 'W' or '-') decides a comparison, which is then always false, or true for `/=` (IEEE 1076-2008, 16.8.2.4.4); it becomes a number or an asynchronous value, which is 0; or the source asks whether a bus is 'Z', which the hardware takes as driven. Simulation and the logic can differ there. The message says which one it is. There is one note per message, with the number of uses. Severity: note.",
    },
    CodeInfo {
        code: VHDL_DIVISION,
        summary: "VHDL division by a constant 0",
        explanation: "The right operand of a VHDL division, `mod` or `rem` is a constant 0. That is an error when the operation runs (IEEE 1076-2008, 9.2.7), so the result in the Word IR is a don't-care. The location is the operation. Severity: note.",
    },
    CodeInfo {
        code: VHDL_REGIONS_SKIPPED,
        summary: "regions of VHDL sources skipped",
        explanation: "The knob `frontend.translate_off` is on, so the text of VHDL sources between a comment `-- synthesis translate_off` and the next `-- synthesis translate_on` is not read. The first word of a directive is `synthesis`, `synopsys` or `pragma`, and the second one is `translate_off` or `synthesis_off`, in any case; the directive that ends a region has the same words with `_on`. The message counts the regions. A directive without its other half is an error (`RTL0451`). Switch the knob off to have each region refused. Severity: note.",
    },
    CodeInfo {
        code: MIXED_PORT_FORM,
        summary: "port that cannot pass between SystemVerilog and VHDL",
        explanation: "An instance in one language of a module in the other has a port whose form does not pass between `SystemVerilog`/Verilog and VHDL: a record, an unpacked struct or array, an array of other elements than single bits, a user enumeration, an `inout` port or a three-state output. Neither standard says which bit of the one side is which bit of the other. The message names the port and the form. Give the port a vector or a single bit, and convert on both sides. Severity: error.",
    },
    CodeInfo {
        code: MIXED_PORT_DIRECTION,
        summary: "cross-language port with the other direction",
        explanation: "An instance crossing between SystemVerilog/Verilog and VHDL has a port as an input that is an output of the target module or entity, or the reverse: a component declaration does not have the mode of the port that it stands for. The message names the port. Correct the declaration. Severity: error.",
    },
    CodeInfo {
        code: MIXED_PORT_MISSING,
        summary: "cross-language instance lacks an input",
        explanation: "The module or entity that an instance of the other language stands for has an input that the component declaration or the instance does not have, so nothing would drive it. A default value that a SystemVerilog module declares for the input is not used for a component that lacks it, because the component is all that the VHDL reader knows. The message names the input. Add the port to the component declaration and connect it. An output may be left out. Severity: error.",
    },
    CodeInfo {
        code: MIXED_NAME_CASE,
        summary: "ambiguous name between SystemVerilog and VHDL",
        explanation: "A basic identifier of VHDL has no case, so a name that crosses between SystemVerilog/Verilog and VHDL is looked for as it is and then without case. Here it fits several modules or ports of the other language that differ only in case, or two ports of an instance fit one port of the module. The message names them. Rename one, or write an extended identifier (`\\Name\\`) in VHDL, whose case counts. Severity: error.",
    },
    CodeInfo {
        code: MIXED_NO_MODULE,
        summary: "instance of a module that the other language lacks",
        explanation: "An instance is read as one of a module of the other language, and the sources of that language give no module of its name. The message has the name. Check that the sources define the module under the conditions of this run (defines, configurations). Severity: error.",
    },
    CodeInfo {
        code: VHDL_BLACK_BOX_LIBRARY,
        summary: "black-box entry names several VHDL entities",
        explanation: "An entry of `black_boxes` names several entities of a design, and an entry stands for one of them. They are entities of one name in several libraries, or a name and an extended identifier with the same characters, as `leaf` and `\\leaf\\`, which are different names in VHDL (IEEE Std 1076-2008 15.4.3). A component without an entity and an entity are two such names too. The locations are the entities and components, and the message names them. For several libraries name the entity in the entry as `library.entity`. Otherwise give one of them another name. Severity: error.",
    },
    CodeInfo {
        code: VHDL_ARCHITECTURE,
        summary: "the last of several architectures is used",
        explanation: "An entity of VHDL has several architectures, and neither the instance nor a configuration names one. IEEE Std 1076-2008 then takes the most recently analysed architecture (7.3.3), which is the last one in the order of the sources. The place is that architecture, and the message lists all of them in this order. There is one note for an entity. Name the architecture, as in `entity work.e(rtl)`, or use a configuration to choose another one. Severity: note.",
    },
    CodeInfo {
        code: DOWNTO_SIZE,
        summary: "VHDL sources too large for downto",
        explanation: "A VHDL source has more bytes than 32 bits can count, or there are more sources than the VHDL library `downto` has numbers for. The message names the source and its size, or says that there are too many. Split the source, or leave out the files that the design does not use. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_use_the_rtl_prefix_and_end_with_severity() {
        // An empty table would pass the loop below without checking anything.
        assert!(!CODES.is_empty());
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            let s = c.code.as_str();
            assert!(c.code.is_valid() && s.starts_with("RTL"), "{s}");
            assert!(seen.insert(s), "duplicate {s}");
            assert!(!c.summary.is_empty(), "{s}");
            assert!(
                ["error", "warning", "note"]
                    .iter()
                    .any(|v| c.explanation.ends_with(&format!("Severity: {v}."))),
                "{s}"
            );
        }
    }

    #[allow(clippy::too_many_lines, reason = "one table of codes and severities")]
    #[test]
    fn exchange_codes_are_registered_with_their_severity() {
        let want = [
            (SOURCE_NOT_UTF8, "error"),
            (RTL_ALREADY_READ, "error"),
            (ROOT_SPEC, "error"),
            (NO_TOP, "error"),
            (PARAM_OVERRIDE, "error"),
            (BLACK_BOX_ENTRY, "error"),
            (BLACK_BOX_DUPLICATE, "error"),
            (SOURCE_REPEATED, "warning"),
            (SOURCE_EXTENSION, "error"),
            (NO_RTL, "error"),
            (PATH_TWICE, "error"),
            (DEFINE_NAME, "error"),
            (PATH_OUTSIDE_ROOTS, "error"),
            (EXCHANGE_INVALID, "error"),
            (EXCHANGE_VERSION, "error"),
            (EXCHANGE_NOT_CANONICAL, "error"),
            (INDEX_RANGE, "error"),
            (INDEX_FORWARD, "error"),
            (WIDTH_RULE, "error"),
            (EXCHANGE_TOO_LARGE, "error"),
            (MODULE_UNREACHABLE, "error"),
            (SHARED_NODE, "error"),
            (TYPE_WIDTH, "error"),
            (INST_CONNS, "error"),
            (FIELD_SELECT, "error"),
            (MEMBER_SELECT, "error"),
            (RANGE_SELECT, "error"),
            (CONCAT_WIDTH, "error"),
            (CALL_ARGS, "error"),
            (SPAN_ORDER, "error"),
            (INDEX_SELECT, "error"),
            (LOCAL_INIT, "error"),
            (SLANG_FAILED, "error"),
            (SYS_NAME, "error"),
            (INST_CALLEE, "error"),
            (EMPTY_AGGREGATE, "error"),
            (INST_CONN_NAMES, "error"),
            (LIB_CELL_DEFINED, "error"),
            (POSITIONAL_CONN, "error"),
            (JUMP_OUTSIDE, "error"),
            (CASE_INSIDE_ITEM, "error"),
            (LOCAL_UNDECLARED, "error"),
            (RTL0201, "error"),
            (RTL0202, "error"),
            (RTL0203, "warning"),
            (RTL0204, "warning"),
            (RTL0205, "error"),
            (RTL0206, "error"),
            (RTL0207, "error"),
            (RTL0208, "warning"),
            (RTL0209, "error"),
            (RTL0210, "error"),
            (RTL0211, "error"),
            (RTL0212, "warning"),
            (RTL0213, "error"),
            (RTL0215, "note"),
            (RTL0216, "warning"),
            (RTL0217, "error"),
            (RTL0218, "error"),
            (RTL0219, "error"),
            (RTL0220, "error"),
            (RTL0222, "error"),
            (RTL0223, "error"),
            (RTL0224, "error"),
            (RTL0225, "note"),
            (RTL0226, "error"),
            (RTL0227, "error"),
            (RTL0229, "error"),
            (RTL0230, "error"),
            (RTL0231, "note"),
            (RTL0232, "error"),
            (RTL0233, "note"),
            (RTL0234, "error"),
            (RTL0235, "warning"),
            (RTL0236, "error"),
            (RTL0237, "error"),
            (RTL0238, "error"),
            (RTL0239, "error"),
            (RTL0240, "note"),
            (RTL0241, "error"),
            (RTL0242, "error"),
            (RTL0243, "error"),
            (RTL0244, "note"),
            (RTL0245, "error"),
            (RTL0246, "error"),
            (RTL0247, "note"),
            (RTL0248, "error"),
            (RTL0249, "error"),
            (RTL0250, "warning"),
            (RTL0251, "note"),
            (RTL0252, "error"),
            (RTL0253, "note"),
            (RTL0254, "note"),
            (RTL0255, "error"),
            (RTL0257, "error"),
            (RTL0258, "error"),
            (RTL0259, "note"),
            (RTL0260, "note"),
            (RTL0261, "error"),
            (RTL0262, "error"),
            (RTL0263, "error"),
            (RTL0264, "error"),
            (RTL0265, "warning"),
            (RTL0266, "error"),
            (RTL0267, "error"),
            (RTL0268, "warning"),
            (RTL0269, "error"),
            (RTL0270, "error"),
            (RTL0271, "error"),
            (RTL0272, "error"),
            (RTL0273, "error"),
            (RTL0274, "error"),
            (RTL0276, "note"),
            (RTL0277, "note"),
            (RTL0278, "error"),
            (RTL0279, "note"),
            (RTL0280, "error"),
            (RTL0281, "error"),
            (RTL0282, "error"),
            (RTL0283, "error"),
            (RTL0284, "note"),
            (RTL0285, "warning"),
            (SLANG_ERROR, "error"),
            (SLANG_WARNING, "warning"),
            (SLANG_NOTE, "note"),
            (SLANG_CUT, "error"),
            (INCLUDE_OUTSIDE, "error"),
            (CELL_NO_PINS, "error"),
            (CELL_PARAMS, "error"),
            (WORKER_CANNOT, "error"),
            (INVALID_NO_ERROR, "error"),
            (INCLUDE_CHAIN, "error"),
            (COMPAT_APPLIED, "note"),
            (USE_BEFORE_DECLARE, "note"),
            (TRANSLATE_OFF_APPLIED, "note"),
            (SYNTHESIS_DEFINE_APPLIED, "note"),
            (HIER_REF, "error"),
            (IFACE_NO_MODPORT, "error"),
            (IFACE_GENERIC, "error"),
            (IFACE_ALIAS, "error"),
            (IFACE_OF_IFACE, "error"),
            (IFACE_IN_IFACE, "error"),
            (COND_UNKNOWN, "warning"),
            (UNKNOWN_TWO_STATE, "warning"),
            (UNKNOWN_CASE, "warning"),
            (DUP_VAR_NAME, "error"),
            (FIELD_INIT, "error"),
            (CASE_RANGE_KIND, "error"),
            (SLICE_SELECT, "error"),
            (REORDER_BLOCK, "error"),
            (VHDL_LIBRARY_NAME, "error"),
            (NO_COMPILATION_UNIT, "error"),
            (GHDL_FAILED, "error"),
            (GHDL_ERROR, "error"),
            (GHDL_WARNING, "warning"),
            (GHDL_NOTE, "note"),
            (VHDL_NO_TOP, "error"),
            (VHDL_HIER_TOO_DEEP, "error"),
            (VHDL_ENUM_BINARY, "note"),
            (MIXED_DUPLICATE_MODULE, "error"),
            (MIXED_PORT_UNKNOWN, "error"),
            (MIXED_PORT_SHAPE, "error"),
            (MIXED_CYCLE, "error"),
            (MIXED_NO_TOP, "error"),
            (SECCOMP_SANDBOX, "note"),
            (NO_SANDBOX, "error"),
            (ASTLI_ERROR, "error"),
            (ASTLI_WARNING, "warning"),
            (ASTLI_NOTE, "note"),
            (ASTLI_UNSUPPORTED, "error"),
            (ASTLI_TOP, "error"),
            (ASTLI_SETTING, "error"),
            (EXTERN_NO_CELL, "error"),
            (EXTERN_PARAMETERS, "error"),
            (ASTLI_NO_EFFECT, "note"),
            (DOWNTO_ERROR, "error"),
            (DOWNTO_WARNING, "warning"),
            (DOWNTO_UNSUPPORTED, "error"),
            (DOWNTO_TOP, "error"),
            (DOWNTO_SETTING, "error"),
            (DOWNTO_FAULT, "error"),
            (VHDL_UNDRIVEN, "warning"),
            (VHDL_DRIVERS_MERGED, "note"),
            (VHDL_METAVALUE, "note"),
            (VHDL_DIVISION, "note"),
            (VHDL_REGIONS_SKIPPED, "note"),
            (MIXED_PORT_FORM, "error"),
            (MIXED_PORT_DIRECTION, "error"),
            (MIXED_PORT_MISSING, "error"),
            (MIXED_NAME_CASE, "error"),
            (MIXED_NO_MODULE, "error"),
            (VHDL_BLACK_BOX_LIBRARY, "error"),
            (VHDL_ARCHITECTURE, "note"),
            (DOWNTO_SIZE, "error"),
        ];
        for (code, sev) in want {
            let info = CODES
                .iter()
                .find(|c| c.code == code)
                .unwrap_or_else(|| panic!("{} is not registered", code.as_str()));
            assert!(
                info.explanation.ends_with(&format!("Severity: {sev}.")),
                "{}",
                code.as_str()
            );
        }
    }
}
