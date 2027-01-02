//! The types of the slang exchange, version 1.
//!
//! Every table is flat: an expression or statement names its operands and children by index
//! into the table of its module, always below its own index. Structs serialise their fields
//! in the order written, tagged enums carry the tag `k`, and an absent optional value is
//! `null`.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The `format` member of every exchange.
pub const FORMAT: &str = "sc-slang-exchange";
/// The `version` member of every exchange.
pub const VERSION: u32 = 1;
/// The largest exchange that is read, in bytes: 4 GiB (proposed), the power of two at or
/// above 16 times the largest exchange of the corpus (`cargo xtask frontend corpus` checks the
/// margin). The runner takes the size of the file before it reads it, so a larger file is
/// never read. Reading holds the input, the parsed tree and one re-serialisation for the
/// canonical check, so peak memory is about three times the input.
pub const MAX_EXCHANGE_BYTES: u64 = 1 << 32;

/// A slang exchange: the elaborated design in flat tables.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Exchange {
    /// The format name, `sc-slang-exchange`.
    pub format: String,
    /// The format version, `1`.
    pub version: u32,
    /// The version of slang that wrote the exchange.
    pub slang: String,
    /// The source files; the index is the file id.
    pub files: Vec<SrcFile>,
    /// The diagnostics of slang.
    pub diags: Vec<SlangDiag>,
    /// The constructs outside the schema that the sources use.
    pub constructs: Vec<ConstructUse>,
    /// The types; an array element or field type is earlier in the list.
    pub types: Vec<Type>,
    /// The modules in post-order of the instance tree: a module instantiates only modules
    /// with a lower index.
    pub modules: Vec<Module>,
    /// The indices of the top modules.
    pub top: Vec<u32>,
}

/// A source file.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SrcFile {
    /// The logical path in the request bundle.
    pub path: String,
}

/// A byte range in a source file.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Span {
    /// The index in `files`.
    pub file: u32,
    /// The start offset (inclusive).
    pub start: u32,
    /// The end offset (exclusive).
    pub end: u32,
}

/// A diagnostic of slang.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SlangDiag {
    /// The severity.
    pub severity: DiagSeverity,
    /// The name of the slang diagnostic.
    pub name: String,
    /// The message.
    pub msg: String,
    /// The location, if any.
    pub span: Option<Span>,
}

/// The severity of a slang diagnostic.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DiagSeverity {
    /// An error.
    Error,
    /// A warning.
    Warning,
    /// A note.
    Note,
}

/// A construct outside the schema. Every use is classified later by the construct table.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConstructUse {
    /// The context in which the construct appears.
    pub context: String,
    /// The name of the construct.
    pub name: String,
    /// Where it appears.
    pub span: Span,
}

/// A type.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum Type {
    /// Every packed type, as one vector of bits.
    Bits {
        /// The width in bits, 1 to the largest Word IR width.
        width: u32,
        /// True for a signed type.
        signed: bool,
        /// True for a four-state type.
        four_state: bool,
        /// The declared packed dimensions, outermost first, each as the left and the right
        /// bound (`[7:0]` is `[7, 0]`, `[0:7]` is `[0, 7]`). Empty for a type with no declared
        /// range (a scalar, `int`). They name the bits of a variable by their declared index;
        /// when the sizes of the dimensions do not multiply to the width, as for an array of
        /// a packed struct, the dimensions are not used.
        packed: Vec<[i32; 2]>,
    },
    /// One unpacked array dimension.
    Array {
        /// The element type, earlier in the list.
        elem: u32,
        /// The left bound of the dimension.
        left: i32,
        /// The right bound of the dimension.
        right: i32,
    },
    /// An unpacked struct.
    Struct {
        /// The fields in declaration order.
        fields: Vec<Field>,
    },
}

/// A field of an unpacked struct.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// The field name.
    pub name: String,
    /// The type, earlier in the list.
    pub ty: u32,
    /// The initial assignment of the member in the struct declaration (IEEE 1800-2023 7.2.2),
    /// or `null` when it has none.
    pub init: Option<FieldInit>,
}

/// The initial assignment of a struct member: the bits of its value over the storage of the
/// member type. The first leaf of an aggregate member (the left element of an array, the
/// first field of a struct) is in the lowest bits, as in the storage of a variable. `value`,
/// `x` and `z` are lower-case hex without leading zeros, `"0"` for zero; the masks are
/// disjoint and the value bits under them are 0, as for a `const` node.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct FieldInit {
    /// The value bits.
    pub value: String,
    /// The mask of the x bits.
    pub x: String,
    /// The mask of the z bits.
    pub z: String,
}

/// An elaborated module: one instance shape, with its own tables.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Module {
    /// The name of the definition.
    pub def: String,
    /// The parameter values of this elaboration, in declaration order.
    pub params: Vec<ParamValue>,
    /// The span of the definition.
    pub span: Span,
    /// The ports in declaration order.
    pub ports: Vec<Port>,
    /// The nets and variables.
    pub vars: Vec<Var>,
    /// The expressions; operands are below the node's own index.
    pub exprs: Vec<Expr>,
    /// The statements; children are below the node's own index.
    pub stmts: Vec<Stmt>,
    /// The continuous assignments.
    pub assigns: Vec<Assign>,
    /// The procedures.
    pub procs: Vec<Proc>,
    /// The instances.
    pub insts: Vec<Inst>,
    /// The subroutines.
    pub subs: Vec<Sub>,
}

/// A parameter value.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ParamValue {
    /// The parameter name.
    pub name: String,
    /// The canonical text of slang for the value or type.
    pub value: String,
}

/// A port of a module.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Port {
    /// The port name.
    pub name: String,
    /// The direction.
    pub dir: PortDir,
    /// The internal variable of the port, in `vars`.
    pub var: u32,
}

/// The direction of a port or subroutine argument.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PortDir {
    /// An input.
    In,
    /// An output.
    Out,
    /// A bidirectional port.
    InOut,
}

/// A net or variable.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Var {
    /// The name.
    pub name: String,
    /// The kind.
    pub kind: VarKind,
    /// The type, in `types`.
    pub ty: u32,
    /// The initial value expression, if any.
    pub init: Option<u32>,
    /// The declaration carries `(* keep *)`, `(* keep = 1 *)` or `(* keep = "true" *)`. Absent
    /// (false) when it does not.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep: bool,
    /// Where it is declared.
    pub span: Span,
}

/// Whether `b` is false, for `skip_serializing_if`.
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature that `skip_serializing_if` takes"
)]
fn is_false(b: &bool) -> bool {
    !*b
}

/// The kind of a variable. Other net types, strengths, delays, `iff` on events and the data
/// types real, shortreal, realtime, string, chandle, event, unpacked unions, dynamic and
/// associative arrays and queues are never mapped onto these: the worker sends a construct
/// record for each.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VarKind {
    /// A `wire`.
    Wire,
    /// A `tri`.
    Tri,
    /// A `uwire`.
    Uwire,
    /// A variable, also a static variable of a block of a procedure.
    Variable,
    /// A variable of a procedural or subroutine scope.
    Local,
}

/// A continuous assignment.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Assign {
    /// The target expression.
    pub lhs: u32,
    /// The value expression.
    pub rhs: u32,
    /// Where it appears.
    pub span: Span,
}

/// A procedure.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Proc {
    /// The kind.
    pub kind: ProcKind,
    /// The timing control.
    pub timing: Timing,
    /// The body, a statement.
    pub body: u32,
    /// Where it appears.
    pub span: Span,
}

/// The kind of a procedure. `initial` and `final` are construct records.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProcKind {
    /// `always_comb`.
    AlwaysComb,
    /// `always_ff`.
    AlwaysFf,
    /// `always_latch`.
    AlwaysLatch,
    /// `always`.
    Always,
}

/// The timing control of a procedure.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum Timing {
    /// No timing control.
    None,
    /// The implicit sensitivity of `always_comb` and `always @*`.
    Implicit,
    /// An event list.
    Events {
        /// The events.
        events: Vec<Event>,
    },
}

/// One event of an event list.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// The edge.
    pub edge: Edge,
    /// The expression.
    pub expr: u32,
}

/// The edge of an event.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    /// `posedge`.
    Pos,
    /// `negedge`.
    Neg,
    /// Any change.
    Any,
}

/// A module instance.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Inst {
    /// The instance name.
    pub name: String,
    /// The callee, a module with a lower index than this module. `null` for a library cell.
    pub module: Option<u32>,
    /// The name of a library cell, for a module that the RTL instantiates and does not
    /// define. Exactly one of `module` and `library_cell` is set.
    pub library_cell: Option<String>,
    /// The port name of each connection of a library cell, in the order of `conns`. Empty for
    /// a module, whose connections follow its ports.
    pub conn_names: Vec<String>,
    /// For a module, one entry per callee port in port order; for a library cell, one entry
    /// per name of `conn_names`: the connected expression, or `null`.
    pub conns: Vec<Option<u32>>,
    /// Where it appears.
    pub span: Span,
}

/// A subroutine.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Sub {
    /// The name.
    pub name: String,
    /// The implicit return variable in `vars`, `null` for a void subroutine.
    pub ret: Option<u32>,
    /// The arguments in declaration order.
    pub args: Vec<SubArg>,
    /// The body, a statement.
    pub body: u32,
    /// The static variables of the subroutine (IEEE 1800-2023 13.3.1 and 13.4.2), ascending:
    /// arguments, the result and local variables that keep their value from one call to the
    /// next. Each is of kind `local` and has no initial value.
    pub statics: Vec<u32>,
    /// Where it appears.
    pub span: Span,
}

/// An argument of a subroutine.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SubArg {
    /// The direction.
    pub dir: PortDir,
    /// The variable in `vars`.
    pub var: u32,
}

/// A bound of an `inside` item. A single value is written as two equal nodes: `lo` and `hi`
/// are separate subtrees with equal content, never one index twice. A bound written `$` is
/// `null`: the lowest (`lo`) or highest (`hi`) value of the type of the tested value (IEEE
/// 1800-2023 11.4.13, page 289), which every value satisfies.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InsideItem {
    /// The low bound, an expression, or `null` for `$`.
    pub lo: Option<u32>,
    /// The high bound, an expression, or `null` for `$`.
    pub hi: Option<u32>,
}

/// The operator of a unary expression.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UnaryOp {
    /// Unary plus.
    Plus,
    /// Negation.
    Neg,
    /// Bitwise not.
    Not,
    /// Reduction and.
    AndR,
    /// Reduction or.
    OrR,
    /// Reduction xor.
    XorR,
    /// Reduction nand.
    NandR,
    /// Reduction nor.
    NorR,
    /// Reduction xnor.
    XnorR,
    /// Logical not.
    Lnot,
}

/// The operator of a binary expression or compound assignment.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum BinOp {
    /// Addition.
    Add,
    /// Subtraction.
    Sub,
    /// Multiplication.
    Mul,
    /// Division.
    Div,
    /// Remainder.
    Mod,
    /// Power; the exponent is self-determined.
    Pow,
    /// Bitwise and.
    And,
    /// Bitwise or.
    Or,
    /// Bitwise xor.
    Xor,
    /// Bitwise xnor.
    Xnor,
    /// Logical equality `==`.
    Eq,
    /// Logical inequality `!=`.
    Ne,
    /// Case equality `===`.
    Ceq,
    /// Case inequality `!==`.
    Cne,
    /// Wildcard equality `==?`.
    Weq,
    /// Wildcard inequality `!=?`.
    Wne,
    /// Less than.
    Lt,
    /// Less than or equal.
    Le,
    /// Greater than.
    Gt,
    /// Greater than or equal.
    Ge,
    /// Logical and `&&`.
    Land,
    /// Logical or `||`.
    Lor,
    /// Logical implication `->`.
    Limp,
    /// Logical equivalence `<->`.
    Leqv,
    /// Logical shift left; the amount is self-determined.
    Shl,
    /// Logical shift right; the amount is self-determined.
    Shr,
    /// Arithmetic shift left; the amount is self-determined.
    Ashl,
    /// Arithmetic shift right; the amount is self-determined.
    Ashr,
}

/// The direction of an indexed part-select.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PartDir {
    /// `[start +: width]`.
    Up,
    /// `[start -: width]`.
    Down,
}

/// The kind of a conversion. Both need a packed operand and a packed result.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConvKind {
    /// A size cast or an implicit extension or truncation: the result has the width of `ty`.
    Resize,
    /// A sign cast, or a change of signedness or of state that keeps the width: the result
    /// has the width of the operand.
    Keep,
}

/// An expression. Every variant has the result type `ty` (an index in `types`) and a `span`.
/// Operands are indices into `Module.exprs` below the node's own index.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum Expr {
    /// A constant. `value`, `x` and `z` are lower-case hex without leading zeros, `"0"` for
    /// zero. `x` and `z` are the masks of the x and z bits; they are disjoint and the value
    /// bits under them are 0.
    Const {
        /// The value bits.
        value: String,
        /// The mask of the x bits.
        x: String,
        /// The mask of the z bits.
        z: String,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A read of a variable.
    Ref {
        /// The variable in `vars`.
        var: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A unary operation.
    Unary {
        /// The operator.
        op: UnaryOp,
        /// The operand.
        a: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A binary operation. Operands and result have one width, except that the right
    /// operand of `pow` and of shifts is self-determined, and compares give width 1.
    Binary {
        /// The operator.
        op: BinOp,
        /// The left operand.
        a: u32,
        /// The right operand.
        b: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A conditional `c ? a : b`.
    Cond {
        /// The condition.
        c: u32,
        /// The value when true.
        a: u32,
        /// The value when false.
        b: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A set membership test `a inside { items }`.
    Inside {
        /// The tested value.
        a: u32,
        /// The items; a single value has two equal nodes as `lo` and `hi`.
        items: Vec<InsideItem>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A concatenation, first item most significant.
    Concat {
        /// The items.
        items: Vec<u32>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A replication.
    Repl {
        /// The constant replication count.
        count: u32,
        /// The replicated value.
        a: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// The reordering of a stream (IEEE 1800-2023 11.4.14.2, page 292): `a` is cut into blocks
    /// of `block` bits from the right, the last (left-most) block may be shorter, and the
    /// blocks are written in reverse order, each keeping the order of its bits. The result has
    /// the width of `a`.
    Reorder {
        /// The stream.
        a: u32,
        /// The number of bits of a block, at least 1.
        block: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A conversion, implicit or explicit; the result type is `ty`.
    Conv {
        /// The kind of conversion.
        kind: ConvKind,
        /// The operand.
        a: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A bit-select or a packed or unpacked element select.
    Index {
        /// The selected value.
        base: u32,
        /// The index expression.
        index: u32,
        /// The left bound of the selected dimension.
        left: i32,
        /// The right bound of the selected dimension.
        right: i32,
        /// The element width.
        elem: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A range select `[msb:lsb]` with two constant bounds.
    Range {
        /// The selected value.
        base: u32,
        /// The constant left bound.
        msb: i64,
        /// The constant right bound.
        lsb: i64,
        /// The left bound of the selected dimension.
        left: i32,
        /// The right bound of the selected dimension.
        right: i32,
        /// The element width.
        elem: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// An indexed part-select `[start +: width]` or `[start -: width]`.
    Part {
        /// The selected value.
        base: u32,
        /// The start expression.
        start: u32,
        /// The constant width, at least 1.
        width: u32,
        /// The direction.
        dir: PartDir,
        /// The left bound of the selected dimension.
        left: i32,
        /// The right bound of the selected dimension.
        right: i32,
        /// The element width.
        elem: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A packed struct or union field, as a bit range.
    Member {
        /// The selected value.
        base: u32,
        /// The lowest bit of the field.
        lo: u32,
        /// The width of the field.
        width: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A field of an unpacked struct.
    Field {
        /// The selected value.
        base: u32,
        /// The field position in the struct type.
        index: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A call of a subroutine.
    Call {
        /// The subroutine in `subs`.
        sub: u32,
        /// The arguments.
        args: Vec<u32>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A call of a system function: `$signed`, `$unsigned`, `$countones`, `$onehot`,
    /// `$onehot0`; `$bits` is folded by slang.
    Sys {
        /// The function name with its `$`.
        name: String,
        /// The arguments.
        args: Vec<u32>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// An assignment pattern to an unpacked array or struct, elements in declaration order.
    Pattern {
        /// The elements.
        items: Vec<u32>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// An assignment. Increments come as `op` `add` with a constant 1.
    Assign {
        /// The target.
        lhs: u32,
        /// The value.
        rhs: u32,
        /// True for `<=`.
        nonblocking: bool,
        /// The operator of a compound assignment, `null` for a plain one.
        op: Option<BinOp>,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
    /// A construct outside the schema.
    Unsupported {
        /// The record in `Exchange.constructs`.
        use_: u32,
        /// The result type.
        ty: u32,
        /// Where it appears.
        span: Span,
    },
}

/// The kind of a `case` statement.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    /// `case`.
    Case,
    /// `casez`.
    Casez,
    /// `casex`.
    Casex,
    /// `case ... inside`.
    Inside,
}

/// The violation check of an `if` or `case`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Check {
    /// No check.
    None,
    /// `unique`.
    Unique,
    /// `unique0`.
    Unique0,
    /// `priority`.
    Priority,
}

/// One item of a `case` statement.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CaseItem {
    /// The match expressions.
    pub matches: Vec<u32>,
    /// The value ranges `[lo:hi]` of a `case inside` item (IEEE 1800-2023 12.5.4, page 324);
    /// empty for any other kind of `case`. The item matches when a match expression or a range
    /// matches.
    pub ranges: Vec<InsideItem>,
    /// The body, a statement.
    pub body: u32,
}

/// A statement. Every variant has a `span`. Children are indices into `Module.stmts` below
/// the node's own index; expressions index `Module.exprs`.
#[derive(Serialize, Deserialize, JsonSchema, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "k", rename_all = "snake_case", deny_unknown_fields)]
pub enum Stmt {
    /// An empty statement.
    Empty {
        /// Where it appears.
        span: Span,
    },
    /// A `begin ... end` block.
    Block {
        /// The statements in order.
        items: Vec<u32>,
        /// Where it appears.
        span: Span,
    },
    /// An expression statement, such as an assignment.
    Expr {
        /// The expression.
        e: u32,
        /// Where it appears.
        span: Span,
    },
    /// A declaration of a local variable.
    Local {
        /// The variable in `vars`.
        var: u32,
        /// The initial value, if any.
        init: Option<u32>,
        /// Where it appears.
        span: Span,
    },
    /// An `if` statement.
    If {
        /// The condition.
        cond: u32,
        /// The statement of the true branch.
        then_: u32,
        /// The statement of the false branch, if any.
        else_: Option<u32>,
        /// The violation check.
        check: Check,
        /// Where it appears.
        span: Span,
    },
    /// A `case` statement.
    Case {
        /// The kind.
        kind: CaseKind,
        /// The violation check.
        check: Check,
        /// The selector expression.
        sel: u32,
        /// The items in order.
        items: Vec<CaseItem>,
        /// The default statement, if any.
        default: Option<u32>,
        /// Where it appears.
        span: Span,
    },
    /// A `for` loop.
    For {
        /// The initialisation statements.
        init: Vec<u32>,
        /// The condition, if any.
        cond: Option<u32>,
        /// The step expressions.
        step: Vec<u32>,
        /// The body.
        body: u32,
        /// Where it appears.
        span: Span,
    },
    /// A `repeat` loop.
    Repeat {
        /// The count expression.
        count: u32,
        /// The body.
        body: u32,
        /// Where it appears.
        span: Span,
    },
    /// A `while` loop.
    While {
        /// The condition.
        cond: u32,
        /// The body.
        body: u32,
        /// Where it appears.
        span: Span,
    },
    /// A `do ... while` loop.
    DoWhile {
        /// The body.
        body: u32,
        /// The condition.
        cond: u32,
        /// Where it appears.
        span: Span,
    },
    /// A `foreach` loop.
    Foreach {
        /// The array expression.
        array: u32,
        /// The loop variables in `vars`, one per dimension; `null` for a skipped one.
        vars: Vec<Option<u32>>,
        /// The body.
        body: u32,
        /// Where it appears.
        span: Span,
    },
    /// A `break` statement.
    Break {
        /// Where it appears.
        span: Span,
    },
    /// A `continue` statement.
    Continue {
        /// Where it appears.
        span: Span,
    },
    /// A `return` statement.
    Return {
        /// The value expression, if any.
        e: Option<u32>,
        /// Where it appears.
        span: Span,
    },
    /// A construct outside the schema.
    Unsupported {
        /// The record in `Exchange.constructs`.
        use_: u32,
        /// Where it appears.
        span: Span,
    },
}
