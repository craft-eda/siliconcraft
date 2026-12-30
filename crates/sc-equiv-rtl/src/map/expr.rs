//! Expression mapping: the slang expression kinds into the nodes of the equivalence model.
//!
//! [`map_expr`] maps one expression to a signal of the module held by an [`ExprCtx`]. The
//! rules follow the IEEE 1800-2023 text:
//!
//! - Sizes and signs come from the types slang resolved (11.6 to 11.8, pp. 299 to 303). slang
//!   has already propagated the type of an expression to its context-determined operands as
//!   `Conversion` nodes, so every operator here sees operands of the width its op needs and the
//!   mapping checks that instead of repairing it.
//! - A conversion that widens is an extension. Its sign follows 11.8.2 (p. 303) when slang made
//!   it while propagating a type into an operand (sign-extended only if the propagated type is
//!   signed), and 11.8.3 and 6.24.1 (pp. 303 and 139) for an assignment or a cast (sign-extended
//!   if the operand is signed). The kind is the member `conversionKind`; when the operand and the
//!   target differ in sign and the member is missing the conversion is refused (`EQV0118`). The
//!   sign of a predefined integer type or a packed aggregate is the member `isSigned`; a missing
//!   member is `EQV0117`.
//! - A constant is read from the form slang prints (`constant.rs`). x and z bits are kept: an x
//!   is a don't care of the gold side, and a z is refused by the model (`EQV0311`) as soon as an
//!   operator reads it, so the mapping never turns a z into an x.
//! - A conversion from a four-state to a two-state type: a constant is converted exactly (x and
//!   z become 0, 6.11.2, p. 110); a run-time value passes the x on, on both rails (a stated
//!   deviation, rule "Two-state conversion keeps x" of the semantics page). A signal is provably
//!   free of x only if it is the result of nodes of defined operands or the caller marked it
//!   with [`ExprCtx::mark_defined`]; the type does not decide it. Where a two-state value is 0
//!   without an x source (Table 6-7, a defined index outside the value, a constant index with x
//!   bits) it stays 0 (`ZeroSite`).
//! - A dynamic select with an index that may be x reads x in every bit, for a two-state value
//!   too; the bit-count functions need a defined four-state operand (`EQV0120`, 20.9 p. 634).
//! - A `?:` whose condition is a known constant maps the live arm only (11.4.11, p. 285), so a
//!   dead arm that reads its own target is no loop.
//!
//! Costs: one node and one signal per expression node, `O(n)` for `n` nodes. `$countones` over
//! `w` bits is `O(w)` nodes (a balanced adder tree with `O(w log w)` result bits), `$onehot` and
//! `$onehot0` `O(w)`. A dynamic select with a non-trivial offset adds an add and a multiply of
//! `O(max(index width, 24))` bits. The recursion depth is the nesting of the expression, capped
//! by [`MAX_EXPR_DEPTH`] (512 levels), which fits a stack of 2 MiB (a test checks it). The left
//! operands of a chain of binary operators are one level: they are followed without recursion.

use std::collections::BTreeMap;

use sc_api::coverage::Construct;
use sc_api::diag::Diagnostic;
use sc_equiv_model::ir::{
    Base, Bit4, Bits4, DeclName, Module, NamePiece, Node as ModelNode, Op, RegName, SelectForm,
    Selector, Sig, SigId,
};
use sc_equiv_model::rules::Rules;

use crate::ast::{Ast, Node, NodeId, Value};
use crate::codes::{
    EQV0101, EQV0104, EQV0111, EQV0113, EQV0117, EQV0118, EQV0120, EQV0125, EQV0135, EQV0139,
    EQV0157, EQV0158, EQV0159, EQV0172, EQV0197,
};
use crate::map::constant::{MAX_WIDTH, Target, parse_int, to_i64, truth};
use crate::map::{array, stream};

/// The slang kinds this module maps, as `Supported` rows (context: the enum, name: the value).
pub const SUPPORTED: &[Construct] = sc_api::construct_table! {
    Supported("ExpressionKind", "an integer literal, x and z bits kept"; "IntegerLiteral");
    Supported("ExpressionKind", "'0 '1 'x 'z over the width of its type"; "UnbasedUnsizedIntegerLiteral");
    Supported("ExpressionKind", "a mapped signal, or a parameter or enum value by its value"; "NamedValue");
    Supported("ExpressionKind", "unary operators, 11.4"; "UnaryOp");
    Supported("ExpressionKind", "binary operators, 11.4"; "BinaryOp");
    Supported("ExpressionKind", "conditional operator, 11.4.11; a known constant condition maps one arm"; "ConditionalOp");
    Supported("ExpressionKind", "the current value of the target in a compound assignment, 11.4.1"; "LValueReference");
    Supported("ExpressionKind", "concatenation, 11.4.12; a zero replication is an empty operand"; "Concatenation");
    Supported("ExpressionKind", "replication, 11.4.12.1"; "Replication");
    Supported("ExpressionKind", "bit select and packed element select, 11.5.1"; "ElementSelect");
    Supported("ExpressionKind", "part select, 11.5.1"; "RangeSelect");
    Supported("ExpressionKind", "member of a packed struct or union"; "MemberAccess");
    Ignored("ExpressionKind", "a data type as an operand, as in `$bits(type)`, 20.6.2; only its type is read"; "DataType");
    Supported("ExpressionKind", "$countones, $onehot, $onehot0, $signed, $unsigned"; "Call");
    Supported("ExpressionKind", "assignment pattern of a packed struct, a packed array or an unpacked array, 10.9; a constant pattern by its value"; "SimpleAssignmentPattern", "StructuredAssignmentPattern", "ReplicatedAssignmentPattern");
    Supported("ExpressionKind", "size, sign and state conversion, 11.8.2, 11.8.3, 6.24.1"; "Conversion");
    Supported("UnaryOperator", "identity"; "Plus");
    Supported("UnaryOperator", "negation"; "Minus");
    Supported("UnaryOperator", "bitwise not"; "BitwiseNot");
    Supported("UnaryOperator", "reduction and"; "BitwiseAnd");
    Supported("UnaryOperator", "reduction or"; "BitwiseOr");
    Supported("UnaryOperator", "reduction xor"; "BitwiseXor");
    Supported("UnaryOperator", "reduction nand"; "BitwiseNand");
    Supported("UnaryOperator", "reduction nor"; "BitwiseNor");
    Supported("UnaryOperator", "reduction xnor"; "BitwiseXnor");
    Supported("UnaryOperator", "logical not"; "LogicalNot");
    Supported("BinaryOperator", "addition"; "Add");
    Supported("BinaryOperator", "subtraction"; "Subtract");
    Supported("BinaryOperator", "multiplication"; "Multiply");
    Supported("BinaryOperator", "power of two constant operands, or the base 2 with a variable exponent, Table 11-4; any other power is refused"; "Power");
    Supported("BinaryOperator", "division, signed by the type"; "Divide");
    Supported("BinaryOperator", "remainder, signed by the type"; "Mod");
    Supported("BinaryOperator", "bitwise and"; "BinaryAnd");
    Supported("BinaryOperator", "bitwise or"; "BinaryOr");
    Supported("BinaryOperator", "bitwise xor"; "BinaryXor");
    Supported("BinaryOperator", "bitwise xnor"; "BinaryXnor");
    Supported("BinaryOperator", "equality"; "Equality");
    Supported("BinaryOperator", "inequality"; "Inequality");
    Supported("BinaryOperator", "case equality, the same as equality"; "CaseEquality");
    Supported("BinaryOperator", "case inequality, the same as inequality"; "CaseInequality");
    Supported("BinaryOperator", "greater or equal, signed if both operands are"; "GreaterThanEqual");
    Supported("BinaryOperator", "greater than, signed if both operands are"; "GreaterThan");
    Supported("BinaryOperator", "less or equal, signed if both operands are"; "LessThanEqual");
    Supported("BinaryOperator", "less than, signed if both operands are"; "LessThan");
    Supported("BinaryOperator", "wildcard equality, constant right operand"; "WildcardEquality");
    Supported("BinaryOperator", "wildcard inequality, constant right operand"; "WildcardInequality");
    Supported("BinaryOperator", "logical and"; "LogicalAnd");
    Supported("BinaryOperator", "logical or"; "LogicalOr");
    Supported("BinaryOperator", "logical implication"; "LogicalImplication");
    Supported("BinaryOperator", "logical equivalence"; "LogicalEquivalence");
    Supported("BinaryOperator", "shift left"; "LogicalShiftLeft", "ArithmeticShiftLeft");
    Supported("BinaryOperator", "logical shift right"; "LogicalShiftRight");
    Supported("BinaryOperator", "arithmetic shift right, logical if the type is unsigned"; "ArithmeticShiftRight");
    Supported("ConversionKind", "read from conversionKind; a widening that changes the sign needs it"; "Implicit", "Propagated", "Explicit");
    Supported("RangeSelectionKind", "a constant part select"; "Simple");
    Supported("RangeSelectionKind", "an indexed part select, base and width"; "IndexedUp", "IndexedDown");
    Supported("SystemSubroutine", "number of 1 bits, an x bit gives x"; "$countones");
    Supported("SystemSubroutine", "exactly one 1 bit, an x bit gives x"; "$onehot");
    Supported("SystemSubroutine", "at most one 1 bit, an x bit gives x"; "$onehot0");
    Supported("SystemSubroutine", "signed view of the same bits, 11.7"; "$signed");
    Supported("SystemSubroutine", "unsigned view of the same bits, 11.7"; "$unsigned");
    Supported("SystemSubroutine", "bit width of a type or expression; the constant slang evaluated, else the width of the type; a type without a fixed size is refused, 20.6.2"; "$bits");
    Supported("SystemSubroutine", "ceiling of the base 2 logarithm of a constant; the constant slang evaluated, 20.8.1"; "$clog2");
    Supported("SystemSubroutine", "array query functions of a fixed type; the constant slang evaluated, 20.7"; "$size", "$high", "$low", "$left", "$right");
    Supported("SymbolKind", "a type: width, sign and state come from it"; "ScalarType", "PredefinedIntegerType", "PackedArrayType", "EnumType", "TypeAlias", "PackedStructType", "PackedUnionType", "UnpackedStructType");
    Supported("SymbolKind", "a member of a struct or union, by its offset"; "Field");
    Supported("SymbolKind", "a parameter, by its value"; "Parameter");
    Supported("SymbolKind", "a type parameter, 6.20.3: a declaration of its type has the type the instance gives"; "TypeParameter");
    Supported("SymbolKind", "a named constant of an enum type, by its value, 6.19"; "EnumValue");
    Supported("SymbolKind", "a type the model cannot hold, refused with EQV0111"; "FloatingType", "StringType", "QueueType", "DynamicArrayType", "AssociativeArrayType");
};

/// The deepest expression nesting [`map_expr`] follows. A chain of binary operators is one level.
pub const MAX_EXPR_DEPTH: u32 = 512;

/// The deepest chain of type references (alias, enum base, element type) followed.
const MAX_TYPE_DEPTH: u32 = 64;

/// The most elements of an array of structs whose members get names of their own.
const MAX_ELEMENT_NAMES: u64 = 1 << 16;

/// The extra index bits for the offset arithmetic of a select of elements wider than one bit:
/// the element width is below 2^21.
const ELEM_SLACK: u32 = 21;

type R<T> = Result<T, Vec<Diagnostic>>;

fn one(d: Diagnostic) -> Vec<Diagnostic> {
    vec![d]
}

fn unsupported(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0101,
        format!(
            "slang construct `{}::{}` is not supported by the equivalence RTL mapping: {why}",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

/// `EQV0197`: logic reads or drives the wire `name`.
fn wire_in_logic(n: &Node, name: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0197,
        format!(
            "`{name}` is an inout port: logic reads or drives it ({}::{})",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn malformed(n: &Node, key: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0104,
        format!(
            "node `{}::{}` lacks the member `{key}` in the form the serializer writes",
            n.context, n.kind
        ),
    )
    .with_payload(crate::ast::at_payload(n)))
}

fn too_deep(what: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0125,
        format!("{what} nests too deeply for the mapping"),
    ))
}

fn too_big(what: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0135,
        format!("{what} is above the size caps of the mapping"),
    ))
}

/// A sizing invariant of slang that does not hold (`EQV0139`).
fn invariant(n: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0139,
        format!("node `{}::{}`: {why}", n.context, n.kind),
    ))
}

fn not_representable(what: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0111,
        format!("type `{what}` cannot be represented in the equivalence model"),
    ))
}

/// The elements that an element select or an indexed part select with a computed index chooses.
#[derive(Clone, Copy)]
struct Window {
    dim: Dim,
    /// `None` for an element select, else whether the part goes up (`+:`).
    kind: Option<bool>,
    /// The number of elements.
    count: i128,
}

impl Window {
    /// The first element position of the window of the index value `d` (in elements from the
    /// lowest bit): an element select starts at its own position.
    fn first(self, d: i128) -> i128 {
        let Some(up) = self.kind else {
            return self.dim.position(d);
        };
        let right = i128::from(self.dim.right);
        match (self.dim.descending(), up) {
            (true, true) => d - right,
            (true, false) => d - right - self.count + 1,
            (false, true) => right - self.count + 1 - d,
            (false, false) => right - d,
        }
    }

    /// The least and the greatest index value whose window overlaps the vector.
    fn values(self) -> (i128, i128) {
        let (left, right) = (i128::from(self.dim.left), i128::from(self.dim.right));
        if self.kind.is_none() {
            return (left.min(right), left.max(right));
        }
        // first(d) = first(0) + step * d: the values for first in (-count, elements).
        let step = if self.dim.descending() { 1 } else { -1 };
        let low = (1 - self.count - self.first(0)) * step;
        let high = ((left - right).abs() - self.first(0)) * step;
        (low.min(high), low.max(high))
    }
}

/// The outermost packed dimension of a type: the declared bounds and the width of one element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Dim {
    left: i64,
    right: i64,
    elem: u32,
}

impl Dim {
    /// The lowest bit of index `index`, in units of elements.
    fn position(self, index: i128) -> i128 {
        if self.left >= self.right {
            index - i128::from(self.right)
        } else {
            i128::from(self.right) - index
        }
    }

    fn contains(self, index: i128) -> bool {
        let (lo, hi) = (self.left.min(self.right), self.left.max(self.right));
        (i128::from(lo)..=i128::from(hi)).contains(&index)
    }

    fn descending(self) -> bool {
        self.left >= self.right
    }
}

/// The width, sign and state of an integral type, and its outermost packed dimension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeInfo {
    /// The number of bits.
    pub width: u32,
    /// Whether the type is signed.
    pub signed: bool,
    /// Whether the type has x and z values.
    pub four_state: bool,
    dim: Dim,
}

impl TypeInfo {
    fn vector(width: u32, signed: bool, four_state: bool) -> TypeInfo {
        TypeInfo {
            width,
            signed,
            four_state,
            dim: Dim {
                left: i64::from(width) - 1,
                right: 0,
                elem: 1,
            },
        }
    }

    fn target(self) -> Target {
        Target {
            width: self.width,
            signed: self.signed,
        }
    }
}

/// The state of the mapping of the expressions of one module: the model module under
/// construction and the signals of the symbols the caller has mapped.
pub struct ExprCtx<'a> {
    /// The AST.
    pub ast: &'a Ast,
    /// The module under construction. The caller adds ports, registers and instances to it.
    pub module: Module,
    /// The signal of each symbol, by the node a `symbol` link names. A parameter is not in it:
    /// it is read by its value.
    pub symbols: BTreeMap<NodeId, SigId>,
    types: BTreeMap<NodeId, TypeInfo>,
    defined: Vec<bool>,
    depth: u32,
    /// The value an `EmptyArgument` stands for: the port value in an output connection.
    pub empty: Option<SigId>,
    /// The value a `LValueReference` stands for: the current value of the target of a compound
    /// assignment (`a += b`, IEEE 1800-2023 11.4.1).
    pub lvalue_ref: Option<SigId>,
    /// The rule set of the mapping: the seeded faults of the mapping rules read it.
    pub rules: Rules,
    /// The variables whose value is a known constant at this point of a block, by the node of
    /// the variable: the control variables of the loops being unrolled
    /// ([`crate::map::proc_loop`]). A read of such a variable is its value, so an index or a
    /// bound that depends on it is a constant. The loop lowering keeps it equal to the current
    /// value of the variable.
    pub consts: BTreeMap<NodeId, Bits4>,
    /// The most loop iterations one procedural block unrolls (see
    /// [`crate::map::MapOptions::unroll_cap`]).
    pub unroll_cap: u32,
    /// The subroutines whose calls are being inlined, outermost first.
    pub calls: Vec<NodeId>,
    /// The subroutine bodies inlined by the outermost call that is open.
    pub inlined: u32,
    /// Greater than 0 while the actuals of a call are mapped: calls in them belong to its tree.
    pub arg_depth: u32,
    /// For each signal, the index in `module.nodes` of the node [`ExprCtx::emit`] made for it
    /// (`u32::MAX`: none), for [`ExprCtx::fold`].
    producer: Vec<u32>,
    /// The node that joins the drivers of a variable or net, by its signal, for
    /// [`ExprCtx::fold_driven`].
    pub(crate) joined: BTreeMap<SigId, usize>,
    /// The notes of the mapping so far: ignored blocks, assertions, delays and system tasks.
    pub notes: Vec<Diagnostic>,
    /// The facts recorded for the search so far, on signals of `module`
    /// ([`crate::map::facts`]).
    pub facts: Vec<crate::map::facts::RawFact>,
    /// The type nodes the walks for enum facts visited, for the bound of their cost.
    pub fact_walk_visits: u64,
    /// The `inout` ports of the body, by the node of the net behind them: the port name and
    /// width. They are wires: no signal stands for them, so a read or a drive by logic is
    /// `EQV0197`, and only the connection of an `inout` port or pin reads one, with
    /// [`ExprCtx::wire_mode`] set.
    pub wire_syms: BTreeMap<NodeId, (String, u32)>,
    /// While true, [`ExprCtx::lvalue_parts`] places the parts of a wire (an `inout` port) like
    /// those of a signal. Set only around the connection of an `inout` port or pin.
    pub wire_mode: bool,
    /// The members of the wires of the body found so far, by wire bit (the node of the port
    /// net and the bit). The body mapping turns them into the wires of the model.
    pub wire_members: BTreeMap<(NodeId, u32), Vec<sc_equiv_model::ir::WireMember>>,
    /// Whether the conversions are recorded in `converted`: a design in which a net can be without
    /// a drive ([`ExprCtx::end_drive`]).
    pub(crate) records: bool,
    /// The conversions of a value that may be x to a two-state type found so far, in mapping order.
    pub(crate) conversions: u32,
    /// These conversions: the number, the value and the place.
    pub(crate) converted: Vec<(u32, SigId, String)>,
    /// The bits of the conversions, by number, that can come from a net nothing drives: ranges
    /// `[lo, hi)` in increasing order. The conversion ends the missing drive there.
    pub(crate) cuts: crate::map::floats::Cuts,
}

impl<'a> ExprCtx<'a> {
    /// A context for `module`. Every signal the module already has, and every signal made by
    /// [`ExprCtx::new_sig`], may be x until the caller proves otherwise with
    /// [`ExprCtx::mark_defined`]; the result of a node is defined only if its operands are.
    #[must_use]
    pub fn new(ast: &'a Ast, module: Module) -> ExprCtx<'a> {
        let module_sigs = module.sigs.len();
        let defined = vec![false; module_sigs];
        ExprCtx {
            ast,
            module,
            symbols: BTreeMap::new(),
            types: BTreeMap::new(),
            defined,
            depth: 0,
            empty: None,
            lvalue_ref: None,
            rules: Rules::exact(),
            consts: BTreeMap::new(),
            unroll_cap: crate::map::proc_loop::UNROLL_CAP,
            calls: Vec::new(),
            inlined: 0,
            arg_depth: 0,
            producer: vec![u32::MAX; module_sigs],
            joined: BTreeMap::new(),
            notes: Vec::new(),
            facts: Vec::new(),
            fact_walk_visits: 0,
            wire_syms: BTreeMap::new(),
            wire_mode: false,
            wire_members: BTreeMap::new(),
            records: false,
            conversions: 0,
            converted: Vec::new(),
            cuts: BTreeMap::new(),
        }
    }

    /// Marks `sig` as provably free of x and z: an input port of the top module, or a signal
    /// whose every driver the caller has built from defined values. Everything else may be x,
    /// so a bit-count function of a four-state one is refused (`EQV0120`). A two-state type
    /// does not make a signal defined: a conversion passes the x on.
    pub fn mark_defined(&mut self, sig: SigId) {
        self.set_defined(sig, true);
    }

    /// The width of a signal.
    #[must_use]
    pub fn width(&self, s: SigId) -> u32 {
        self.module.sigs.get(s.index()).map_or(0, |x| x.width)
    }

    /// Adds a signal of `width` bits that nothing drives yet.
    ///
    /// # Errors
    ///
    /// `EQV0135` if `width` is above the cap of the mapping or the module has 2^32 signals,
    /// `EQV0139` if `width` is 0. The signal is not provably defined: see
    /// [`ExprCtx::mark_defined`].
    pub fn new_sig(&mut self, width: u32) -> R<SigId> {
        if width == 0 {
            return Err(one(Diagnostic::new(
                EQV0139,
                "a signal of 0 bits was requested",
            )));
        }
        if width > MAX_WIDTH {
            return Err(too_big(&format!("a vector of {width} bits")));
        }
        let id = SigId(
            u32::try_from(self.module.sigs.len())
                .map_err(|_| too_big("a module with more than 2^32 signals"))?,
        );
        self.module.sigs.push(Sig { width, name: None });
        self.defined.push(false);
        self.producer.push(u32::MAX);
        Ok(id)
    }

    /// Whether `s` is provably free of x (and z): it is the result of a node of this context
    /// whose operands are, or a signal the caller marked with [`ExprCtx::mark_defined`].
    #[must_use]
    pub fn is_defined(&self, s: SigId) -> bool {
        self.defined.get(s.index()).copied().unwrap_or(false)
    }

    /// A node `op(args)` with a new result signal of `width` bits.
    pub(crate) fn emit(&mut self, op: Op, args: &[SigId], width: u32) -> R<SigId> {
        let out = self.new_sig(width)?;
        let creates_x = match &op {
            Op::Const(b) => b.bits().iter().any(|x| matches!(x, Bit4::X | Bit4::Z)),
            Op::Div { .. } | Op::Mod { .. } | Op::DynSlice { .. } | Op::Free => true,
            _ => false,
        };
        // `Op::TwoState` (inside the aggregate `?:` rule only) reads 0 for an x, so its result is
        // defined whatever it reads.
        let defined =
            matches!(op, Op::TwoState) || (!creates_x && args.iter().all(|a| self.is_defined(*a)));
        self.set_defined(out, defined);
        if let Some(slot) = self.producer.get_mut(out.index()) {
            *slot = u32::try_from(self.module.nodes.len()).unwrap_or(u32::MAX);
        }
        self.module.nodes.push(ModelNode {
            op,
            args: args.to_vec(),
            out,
        });
        Ok(out)
    }

    /// The value `s` converted to a two-state type at `n`. The conversion is the identity on a value
    /// with x bits, but a z does not pass it (6.11.2): the bits that `crate::map::floats` found to
    /// come from a net without a driver go through an operator, which keeps the x and ends the
    /// missing drive. A net that can be z is refused there.
    pub(crate) fn end_drive(&mut self, s: SigId, n: &Node) -> R<SigId> {
        if self.is_defined(s) {
            return Ok(s);
        }
        let k = self.conversions;
        self.conversions += 1;
        let out = match self.cuts.get(&k).cloned() {
            Some(bits) => self.cut_drive(s, &bits)?,
            None => s,
        };
        if self.records {
            let at = crate::ast::place(&self.ast.files, n);
            self.converted.push((k, out, at));
        }
        Ok(out)
    }

    /// The value `s` with an operator on the ranges `cuts` of its bits.
    fn cut_drive(&mut self, s: SigId, cuts: &[(u32, u32)]) -> R<SigId> {
        let width = self.width(s);
        let mut parts = Vec::new();
        let mut next = 0;
        for (lo, hi) in cuts.iter().copied().chain([(width, width)]) {
            for (from, to, is_cut) in [(next, lo, false), (lo, hi, true)] {
                if from >= to {
                    continue;
                }
                let w = to - from;
                let mut part = s;
                if w != width {
                    part = self.emit(Op::Slice { lo: from, width: w }, &[s], w)?;
                }
                if is_cut {
                    let zeros = self.constant(Bits4::repeat(Bit4::Zero, w))?;
                    part = self.emit(Op::Or, &[part, zeros], w)?;
                }
                parts.push(part);
            }
            next = hi;
        }
        if let [one] = parts[..] {
            return Ok(one);
        }
        parts.reverse();
        self.emit(Op::Concat, &parts, width)
    }

    fn set_defined(&mut self, s: SigId, defined: bool) {
        if let Some(slot) = self.defined.get_mut(s.index()) {
            *slot = defined;
        }
    }

    pub(crate) fn constant(&mut self, bits: Bits4) -> R<SigId> {
        let w = bits.width();
        self.emit(Op::Const(bits), &[], w)
    }

    /// A constant of `width` bits for a signed `value`.
    ///
    /// # Errors
    ///
    /// `EQV0135` if `value` does not fit `width` bits as a signed number.
    fn constant_i(&mut self, value: i128, width: u32) -> R<SigId> {
        if width < 127 {
            let limit = 1i128 << (width - 1);
            if value < -limit || value >= limit {
                return Err(too_big(&format!(
                    "the offset constant {value} for arithmetic of {width} bits"
                )));
            }
        }
        let bits = (0..width)
            .map(|i| {
                if value >> i.min(127) & 1 == 1 {
                    Bit4::One
                } else {
                    Bit4::Zero
                }
            })
            .collect();
        self.constant(Bits4::new(bits))
    }

    /// `s` as a signal of `width` bits: extended (by sign if `signed`), truncated or as is.
    fn resize(&mut self, s: SigId, width: u32, signed: bool) -> R<SigId> {
        let w = self.width(s);
        match width.cmp(&w) {
            std::cmp::Ordering::Greater => self.emit(Op::Ext { signed, width }, &[s], width),
            std::cmp::Ordering::Less => self.emit(Op::Slice { lo: 0, width }, &[s], width),
            std::cmp::Ordering::Equal => Ok(s),
        }
    }

    fn expect_width(&self, n: &Node, s: SigId, width: u32, what: &str) -> R<SigId> {
        let got = self.width(s);
        if got == width {
            Ok(s)
        } else {
            Err(invariant(
                n,
                &format!("{what} has {got} bits, but its type has {width}"),
            ))
        }
    }

    // ---- types ----

    /// The type of the expression or symbol `n`, from its `type` member.
    ///
    /// # Errors
    ///
    /// `EQV0111` for a type the model cannot hold, `EQV0101` for a type kind the mapping refuses,
    /// `EQV0104` or `EQV0105` for a type the file does not hold.
    pub fn type_of(&mut self, n: &Node) -> R<TypeInfo> {
        self.type_ref(n, "type", 0)
            .map_err(|d| crate::ast::place_unplaced(n, d))
    }

    /// For an expression of an unpacked aggregate type, the units that `?:` on an ambiguous
    /// condition compares (IEEE 1800-2023 11.4.11, p. 286), each as (lowest bit, default of
    /// its type): the whole value for an unpacked struct; for a fixed-size unpacked array its
    /// elements, and the elements of an element that is itself an unpacked array, down to an
    /// element that is not one (a struct or an integral value). `None` for an integral type.
    /// Cost: one entry per unit, and the aliases between the expression and its type.
    fn aggregate_units(&mut self, n: &Node) -> R<Option<Aggregate>> {
        let ast = self.ast;
        let top = self.resolved_type(n, "type")?;
        let t = ast.node(top).map_err(one)?;
        match t.kind.as_str() {
            "UnpackedStructType" => {
                let d = crate::map::init::type_default(self, top)?;
                Ok(Some(Aggregate {
                    array: false,
                    units: vec![(0, d)],
                }))
            }
            "FixedSizeUnpackedArrayType" => {
                let mut units = Vec::new();
                self.array_units(top, 0, &mut units, 0)?;
                Ok(Some(Aggregate { array: true, units }))
            }
            _ => Ok(None),
        }
    }

    fn array_units(
        &mut self,
        array: NodeId,
        base: u32,
        units: &mut Vec<(u32, Bits4)>,
        depth: u32,
    ) -> R<()> {
        if depth > MAX_TYPE_DEPTH {
            return Err(too_deep("a type"));
        }
        let ast = self.ast;
        let total = self.type_node(array, 0)?.width;
        let elem = self.resolved_type(ast.node(array).map_err(one)?, "elementType")?;
        let width = self.type_node(elem, 0)?.width;
        if width == 0 || !total.is_multiple_of(width) {
            return Err(one(Diagnostic::new(
                EQV0139,
                format!(
                    "an unpacked array of {total} bits is not made of elements of {width} bits"
                ),
            )));
        }
        let nested = ast.node(elem).map_err(one)?.kind == "FixedSizeUnpackedArrayType";
        let default = if nested {
            None
        } else {
            Some(crate::map::init::type_default(self, elem)?)
        };
        for k in 0..total / width {
            let lo = base + k * width;
            match &default {
                Some(d) => units.push((lo, d.clone())),
                None => self.array_units(elem, lo, units, depth + 1)?,
            }
        }
        Ok(())
    }

    fn type_ref(&mut self, holder: &Node, key: &str, depth: u32) -> R<TypeInfo> {
        match holder.get(key) {
            Some(Value::Node(id)) => self.type_node(*id, depth),
            Some(Value::Link(l)) => {
                let id = self.ast.target(l).map_err(one)?;
                self.type_node(id, depth)
            }
            _ => Err(malformed(holder, key)),
        }
    }

    pub(crate) fn type_node(&mut self, id: NodeId, depth: u32) -> R<TypeInfo> {
        if let Some(t) = self.types.get(&id) {
            return Ok(*t);
        }
        if depth > MAX_TYPE_DEPTH {
            return Err(too_deep("a type"));
        }
        let ast = self.ast;
        let n = ast.node(id).map_err(one)?;
        let info = match n.kind.as_str() {
            "ScalarType" => {
                let signed = match n.get("isSigned") {
                    Some(Value::Bool(b)) => *b,
                    _ => return Err(malformed(n, "isSigned")),
                };
                TypeInfo::vector(1, signed, n.name != "bit")
            }
            "PredefinedIntegerType" => {
                let (width, four) = match n.name.as_str() {
                    "byte" => (8, false),
                    "shortint" => (16, false),
                    "int" => (32, false),
                    "longint" => (64, false),
                    "integer" => (32, true),
                    "time" => (64, true),
                    other => return Err(not_representable(other)),
                };
                let signed = type_sign(n)?;
                TypeInfo::vector(width, signed, four)
            }
            // An unpacked array of packed elements is laid out as the packed array of the same
            // dimensions (see `map::array`).
            "PackedArrayType" | "FixedSizeUnpackedArrayType" => {
                let elem = self.type_ref(n, "elementType", depth + 1)?;
                let (left, right) = match n.get("range") {
                    Some(Value::Str(s)) => parse_range(s).ok_or_else(|| malformed(n, "range"))?,
                    _ => return Err(malformed(n, "range")),
                };
                let count = (i128::from(left) - i128::from(right)).unsigned_abs() + 1;
                let total = count
                    .checked_mul(u128::from(elem.width))
                    .and_then(|t| u32::try_from(t).ok())
                    .filter(|t| *t <= MAX_WIDTH)
                    .ok_or_else(|| too_big("a packed array"))?;
                TypeInfo {
                    width: total,
                    signed: elem.signed,
                    four_state: elem.four_state,
                    dim: Dim {
                        left,
                        right,
                        elem: elem.width,
                    },
                }
            }
            "EnumType" => {
                let base = self.type_ref(n, "baseType", depth + 1)?;
                TypeInfo::vector(base.width, base.signed, base.four_state)
            }
            "TypeAlias" => self.type_ref(n, "target", depth + 1)?,
            "TypeParameter" => self.type_ref(n, "type", depth + 1)?,
            "PackedStructType" | "PackedUnionType" | "UnpackedStructType" => {
                self.aggregate(n, depth)?
            }
            "FloatingType"
            | "StringType"
            | "QueueType"
            | "DynamicArrayType"
            | "AssociativeArrayType" => {
                return Err(not_representable(if n.name.is_empty() {
                    &n.kind
                } else {
                    &n.name
                }));
            }
            _ => return Err(unsupported(n, "a type kind the mapping does not read")),
        };
        self.types.insert(id, info);
        Ok(info)
    }

    /// A packed struct (the members one after the other) or union (the members overlay).
    fn aggregate(&mut self, n: &Node, depth: u32) -> R<TypeInfo> {
        if matches!(n.get("isTagged"), Some(Value::Bool(true))) {
            return Err(not_representable("tagged union"));
        }
        let union = n.kind == "PackedUnionType";
        let ast = self.ast;
        let mut width: u32 = 0;
        let mut four = false;
        let mut two = false;
        if let Some(Value::List(items)) = n.get("members") {
            for it in items {
                let Value::Node(id) = it else { continue };
                let f = ast.node(*id).map_err(one)?;
                if f.kind != "Field" {
                    continue;
                }
                let t = self.type_ref(f, "type", depth + 1)?;
                four |= t.four_state;
                two |= !t.four_state;
                width = if union {
                    width.max(t.width)
                } else {
                    width
                        .checked_add(t.width)
                        .filter(|w| *w <= MAX_WIDTH)
                        .ok_or_else(|| too_big("a packed struct"))?
                };
            }
        }
        if width == 0 {
            return Err(malformed(n, "members"));
        }
        if n.kind == "UnpackedStructType" && four && two {
            return Err(one(Diagnostic::new(
                EQV0172,
                "an unpacked struct has two-state and four-state members".to_owned(),
            )));
        }
        let signed = n.kind != "UnpackedStructType" && type_sign(n)?;
        Ok(TypeInfo::vector(width, signed, four))
    }

    /// Whether the type of the expression `n` is the void type (6.13).
    fn is_void(&self, n: &Node) -> R<bool> {
        let id = match n.get("type") {
            Some(Value::Node(id)) => *id,
            Some(Value::Link(l)) => self.ast.target(l).map_err(one)?,
            _ => return Err(malformed(n, "type")),
        };
        Ok(self.ast.node(id).map_err(one)?.kind == "VoidType")
    }

    // ---- constants ----

    /// The value of the node if it is a constant that slang wrote: a `constant` member, the
    /// `value` of a literal, or the value of a parameter. `None` for any other node.
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::type_of`] and `EQV0107` for a constant that is not in the printed form.
    pub fn const_of(&mut self, n: &Node) -> R<Option<Bits4>> {
        let text = match (n.get("constant"), n.get("value")) {
            (Some(Value::Const(t)), _) => Some(t),
            (_, Some(Value::Const(t)))
                if matches!(
                    n.kind.as_str(),
                    "IntegerLiteral" | "UnbasedUnsizedIntegerLiteral"
                ) =>
            {
                Some(t)
            }
            _ => None,
        };
        if let Some(t) = text {
            // A replication whose count is zero has the void type and no value: it is an
            // empty operand of its concatenation (11.4.12.1, p. 287), which slang prints as
            // the constant `null`.
            if self.is_void(n)? {
                return Ok(None);
            }
            let ty = self.type_of(n)?;
            return parse_int(t, ty.target()).map(Some).map_err(one);
        }
        if n.kind == "NamedValue"
            && let Named::Const(b) = self.named(n)?
        {
            return Ok(Some(b));
        }
        // An expression of known variables and constants only (the control variables of an
        // unrolled loop): map it and fold the cone.
        if !self.consts.is_empty() && self.reads_only_knowns(n) {
            let s = map_expr(self, n)?;
            return Ok(self.fold(s));
        }
        Ok(None)
    }

    /// The value of the signal `s` if it is a constant (see [`crate::map::constant::fold`]).
    #[must_use]
    pub fn fold(&self, s: SigId) -> Option<Bits4> {
        crate::map::constant::fold(&self.module, &|s| self.node_of(s), &self.rules, s)
    }

    fn node_of(&self, s: SigId) -> Option<usize> {
        let at = self.producer.get(s.index()).copied();
        at.filter(|at| *at != u32::MAX).map(|at| at as usize)
    }

    /// As [`ExprCtx::fold`], also through the variables and nets whose drivers are all mapped: the
    /// value of a variable that a constant drives. An expression that reads such a variable is no
    /// constant expression (11.2.1), so this is only for a value that has to be the same at all
    /// times.
    pub(crate) fn fold_driven(&self, s: SigId) -> Option<Bits4> {
        let node_of = |s: SigId| {
            let joined = || self.joined.get(&s).copied();
            self.node_of(s).or_else(joined)
        };
        crate::map::constant::fold(&self.module, &node_of, &self.rules, s)
    }

    /// Where each bit of `s` comes from through the wiring of the expression (constants, slices,
    /// concatenations, replications and extensions), bit 0 first. Cost: the width of `s` times the
    /// wiring nodes behind a bit, and the operands of its concatenations.
    pub(crate) fn wired_bits(&self, s: SigId) -> Vec<WiredBit> {
        (0..self.width(s))
            .map(|bit| self.wired_bit(s, bit))
            .collect()
    }

    fn wired_bit(&self, mut s: SigId, mut bit: u32) -> WiredBit {
        // The operands of a node are older than its result, so the walk ends.
        loop {
            let here = WiredBit::Of(s, bit);
            let node = self
                .producer
                .get(s.index())
                .and_then(|at| self.module.nodes.get(*at as usize));
            let Some(n) = node else { return here };
            let Some(&arg) = n.args.first() else {
                return match &n.op {
                    Op::Const(b) => b
                        .bits()
                        .get(bit as usize)
                        .map_or(here, |b| WiredBit::Const(*b)),
                    _ => here,
                };
            };
            match n.op {
                Op::Slice { lo, .. } => (s, bit) = (arg, lo + bit),
                Op::Repl(_) => (s, bit) = (arg, bit % self.width(arg)),
                Op::Ext { signed, .. } => {
                    let w = self.width(arg);
                    if bit >= w && !signed {
                        return WiredBit::Const(Bit4::Zero);
                    }
                    (s, bit) = (arg, bit.min(w - 1));
                }
                Op::Concat => {
                    let mut found = None;
                    for a in n.args.iter().rev() {
                        let w = self.width(*a);
                        if bit < w {
                            found = Some(*a);
                            break;
                        }
                        bit -= w;
                    }
                    let Some(a) = found else { return here };
                    s = a;
                }
                _ => return here,
            }
        }
    }

    /// The value of a constant expression (11.2.1) that slang wrote no constant for (`P[i]`, `-2`):
    /// every name in it is a parameter, a named value of an enum or a known variable of a loop. A
    /// select of a four-state parameter keeps the x and z bits of the parameter; any other
    /// expression has a value here only without an x.
    fn constant_expression(&mut self, n: &Node) -> R<Option<Bits4>> {
        if !self.reads_constants_only(n).0 {
            return Ok(None);
        }
        let s = map_expr(self, n)?;
        let bits = self.wired_bits(s).into_iter().map(|b| match b {
            WiredBit::Const(b) => Some(b),
            WiredBit::Of(..) => None,
        });
        let bits = match bits.collect() {
            Some(bits) => Some(Bits4::new(bits)),
            None => self.fold(s),
        };
        #[cfg(feature = "mutation-controls")]
        if self.rules.mutation() == Some(sc_equiv_model::rules::Mutation::ParameterXReadsZero) {
            let known = |b: &Bit4| if *b == Bit4::One { *b } else { Bit4::Zero };
            return Ok(bits.map(|b| Bits4::new(b.bits().iter().map(known).collect())));
        }
        match bits {
            Some(b) if !b.is_two_valued() && !self.is_part_of_parameter(n)? => Ok(None),
            bits => Ok(bits),
        }
    }

    /// Whether `n` is a select of a parameter, all of whose steps have a four-state type.
    fn is_part_of_parameter<'n>(&mut self, mut n: &'n Node) -> R<bool>
    where
        'a: 'n,
    {
        let ast = self.ast;
        loop {
            if !self.type_of(n)?.four_state {
                return Ok(false);
            }
            match n.kind.as_str() {
                "ElementSelect" | "RangeSelect" | "MemberAccess" => n = child(ast, n, "value")?,
                kind => return Ok(kind == "NamedValue"),
            }
        }
    }

    /// Whether the condition `s`, built by the nodes from `first` on, is true for no value of what
    /// it reads (see [`crate::map::constant::never_true`]).
    pub(crate) fn never_true(&self, s: SigId, first: usize) -> bool {
        crate::map::constant::never_true(&self.module, &|s| self.node_of(s), self.rules, s, first)
    }

    /// Whether `sig` is `want`, or a `Mux` or `Select` whose every value operand is, through
    /// at most `depth` such nodes: a join of paths that all hold `want`. Cost: the operands
    /// visited, at most the product of the value counts of the nodes on `depth` levels (callers
    /// pass a small depth).
    pub(crate) fn merges_only(&self, sig: SigId, want: SigId, depth: u32) -> bool {
        if sig == want {
            return true;
        }
        if depth == 0 {
            return false;
        }
        let Some(&at) = self.producer.get(sig.index()) else {
            return false;
        };
        let Some(node) = self.module.nodes.get(at as usize) else {
            return false;
        };
        let count = node.args.len();
        let values: Vec<SigId> = match &node.op {
            Op::Mux { .. } if count == 3 => node.args[1..].to_vec(),
            // The selector, then a label and a value per item, then the default.
            Op::Select { .. } if count >= 4 => {
                let mut items: Vec<SigId> =
                    node.args[2..count - 1].iter().step_by(2).copied().collect();
                items.push(node.args[count - 1]);
                items
            }
            _ => return false,
        };
        values
            .iter()
            .all(|value| self.merges_only(*value, want, depth - 1))
    }

    /// Whether the expression `n` reads at least one variable of [`ExprCtx::consts`] and
    /// [`ExprCtx::reads_constants_only`]: its value is then a constant that slang did not write.
    fn reads_only_knowns(&self, n: &Node) -> bool {
        self.reads_constants_only(n) == (true, true)
    }

    /// Whether every name in the expression `n` is a variable of [`ExprCtx::consts`], a parameter or a
    /// named value of an enum (6.19), and it has no call that slang did not evaluate; and whether it
    /// reads such a variable. Cost `O(size of n)`.
    fn reads_constants_only(&self, n: &Node) -> (bool, bool) {
        let ast = self.ast;
        let mut known = false;
        let mut stack = vec![n];
        while let Some(x) = stack.pop() {
            match x.kind.as_str() {
                "NamedValue" => {
                    let Some(Value::Link(l)) = x.get("symbol") else {
                        return (false, known);
                    };
                    let Ok(id) = ast.target(l) else {
                        return (false, known);
                    };
                    if self.consts.contains_key(&id) {
                        known = true;
                    } else if !ast
                        .node(id)
                        .is_ok_and(|s| matches!(s.kind.as_str(), "Parameter" | "EnumValue"))
                    {
                        return (false, known);
                    }
                    continue;
                }
                // A call that slang evaluated (`$clog2(N)`) is a constant: its arguments are not
                // read.
                "Call" if matches!(x.get("constant"), Some(Value::Const(_))) => continue,
                // `$bits` is a constant of the type of its argument (20.6.2), which is not read.
                "Call" if matches!(x.get("subroutine"), Some(Value::Str(s)) if s == "$bits") => {
                    continue;
                }
                "HierarchicalValue" | "Call" | "Assignment" => return (false, known),
                _ => {}
            }
            let mut values: Vec<&Value> = x
                .fields
                .iter()
                .filter(|(k, _)| k != "type")
                .map(|(_, v)| v)
                .collect();
            while let Some(v) = values.pop() {
                match v {
                    Value::Node(id) => match ast.node(*id) {
                        Ok(c) => stack.push(c),
                        Err(_) => return (false, known),
                    },
                    Value::List(items) => values.extend(items.iter()),
                    Value::Obj(items) => values.extend(items.iter().map(|(_, i)| i)),
                    _ => {}
                }
            }
        }
        (true, known)
    }

    /// A constant index or bound, as an integer.
    fn const_index(&mut self, n: &Node, what: &str) -> R<Option<i64>> {
        let Some(bits) = self.const_of(n)? else {
            return Err(unsupported(
                n,
                &format!("{what} is not a constant that slang wrote"),
            ));
        };
        let signed = self.type_of(n)?.signed;
        Ok(to_i64(&bits, signed))
    }

    fn named(&mut self, n: &Node) -> R<Named> {
        let ast = self.ast;
        let Some(Value::Link(l)) = n.get("symbol") else {
            return Err(malformed(n, "symbol"));
        };
        let id = ast.target(l).map_err(one)?;
        if let Some((name, _)) = self.wire_syms.get(&id) {
            return Err(wire_in_logic(n, name));
        }
        if let Some(b) = self.consts.get(&id) {
            return Ok(Named::Const(b.clone()));
        }
        if let Some(&s) = self.symbols.get(&id) {
            return Ok(Named::Sig(s));
        }
        let sym = ast.node(id).map_err(one)?;
        if sym.kind == "Parameter" {
            let Some(Value::Const(t)) = sym.get("value") else {
                return Err(malformed(sym, "value"));
            };
            let ty = self.type_of(n)?;
            if let Some(bits) = array::table(self, n, t)? {
                return Ok(Named::Const(bits));
            }
            return parse_int(t, ty.target()).map(Named::Const).map_err(one);
        }
        if sym.kind == "EnumValue" {
            let Some(Value::Const(t)) = sym.get("value") else {
                return Err(malformed(sym, "value"));
            };
            let ty = self.type_of(n)?;
            return parse_int(t, ty.target()).map(Named::Const).map_err(one);
        }
        if n.kind == "HierarchicalValue" {
            return Err(one(Diagnostic::new(
                EQV0113,
                format!(
                    "the reference `{}` names a symbol outside this module body (another instance \
                     or an enclosing scope); only generate and block scopes of the same body are mapped",
                    l.name
                ),
            )));
        }
        Err(unsupported(
            n,
            &format!("the symbol `{}` has no signal in this context", l.name),
        ))
    }
}

enum Named {
    Sig(SigId),
    Const(Bits4),
}

/// `[left:right]` as two integers.
/// The sign of a predefined integer type, a packed struct or a packed union, from `isSigned`.
fn type_sign(n: &Node) -> R<bool> {
    match n.get("isSigned") {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(one(Diagnostic::new(
            EQV0117,
            format!(
                "the type `{}` ({}) has no `isSigned` member, so its sign is unknown",
                n.name, n.kind
            ),
        ))),
    }
}

pub(crate) fn parse_range(s: &str) -> Option<(i64, i64)> {
    let inner = s.strip_prefix('[')?.strip_suffix(']')?;
    let (l, r) = inner.split_once(':')?;
    Some((l.trim().parse().ok()?, r.trim().parse().ok()?))
}

/// The children of a list member.
pub(crate) fn list_of<'a>(ast: &'a Ast, n: &Node, key: &str) -> R<Vec<&'a Node>> {
    let Some(Value::List(items)) = n.get(key) else {
        return Err(malformed(n, key));
    };
    items
        .iter()
        .map(|v| match v {
            Value::Node(id) => ast.node(*id).map_err(one),
            _ => Err(malformed(n, key)),
        })
        .collect()
}

/// The actual arguments of the call `call`. slang leaves out the member `arguments` of a call
/// with an empty list (`f()`), which is a call without arguments.
pub(crate) fn call_args<'a>(ast: &'a Ast, call: &Node) -> R<Vec<&'a Node>> {
    if call.get("arguments").is_none() {
        return Ok(Vec::new());
    }
    list_of(ast, call, "arguments")
}

pub(crate) fn child<'a>(ast: &'a Ast, n: &Node, key: &str) -> R<&'a Node> {
    ast.child(n, key)
        .map_err(one)?
        .ok_or_else(|| malformed(n, key))
}

fn text<'n>(n: &'n Node, key: &str) -> R<&'n str> {
    match n.get(key) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(malformed(n, key)),
    }
}

/// Maps the expression `e` to a signal of `ctx.module`.
///
/// # Errors
///
/// `EQV0101` for a construct the mapping does not read, `EQV0111` for a type the model cannot
/// hold, `EQV0107` for a constant not in the printed form, `EQV0120` for a bit count
/// of a value that may be x, and `EQV0104` or `EQV0105` for a damaged file.
pub fn map_expr(ctx: &mut ExprCtx<'_>, e: &Node) -> Result<SigId, Vec<Diagnostic>> {
    if ctx.depth >= MAX_EXPR_DEPTH {
        return Err(too_deep("the expression"));
    }
    ctx.depth += 1;
    let r = dispatch(ctx, e);
    ctx.depth -= 1;
    r.map_err(|d| crate::ast::place_unplaced(e, d))
}

fn dispatch(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    match e.kind.as_str() {
        "IntegerLiteral" | "UnbasedUnsizedIntegerLiteral" => literal(ctx, e),
        "NamedValue" | "HierarchicalValue" => {
            // The type first: a real or a queue is EQV0111 whatever the symbol is.
            let ty = ctx.type_of(e)?;
            match ctx.named(e)? {
                Named::Sig(s) => ctx.expect_width(e, s, ty.width, "the signal"),
                Named::Const(b) => ctx.constant(b),
            }
        }
        "UnaryOp" => unary(ctx, e),
        "BinaryOp" => binary(ctx, e),
        "ConditionalOp" => conditional(ctx, e),
        "Concatenation" => {
            Ok(concat(ctx, e)?.ok_or_else(|| unsupported(e, "an empty concatenation"))?)
        }
        "Replication" => match replicate(ctx, e)? {
            Some(s) => Ok(s),
            None => Err(unsupported(
                e,
                "a replication of zero outside a concatenation",
            )),
        },
        "ElementSelect" => element_select(ctx, e),
        "RangeSelect" => range_select(ctx, e),
        "MemberAccess" => member_access(ctx, e),
        "Call" => call(ctx, e),
        "Conversion" => conversion(ctx, e),
        "Inside" => inside(ctx, e),
        "StringLiteral" => string_literal(ctx, e),
        "SimpleAssignmentPattern"
        | "StructuredAssignmentPattern"
        | "ReplicatedAssignmentPattern" => pattern(ctx, e),
        "EmptyArgument" => {
            let ty = ctx.type_of(e)?;
            let s = ctx
                .empty
                .ok_or_else(|| unsupported(e, "an empty argument outside an output connection"))?;
            ctx.expect_width(e, s, ty.width, "the port value")
        }
        "Streaming" => stream::map_stream(ctx, e),
        "LValueReference" => {
            let ty = ctx.type_of(e)?;
            let s = ctx.lvalue_ref.ok_or_else(|| {
                unsupported(e, "an lvalue reference outside a compound assignment")
            })?;
            ctx.expect_width(e, s, ty.width, "the target value")
        }
        _ => Err(unsupported(
            e,
            "an expression kind the mapping does not read",
        )),
    }
}

fn literal(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let Some(Value::Const(t)) = e.get("value") else {
        return Err(malformed(e, "value"));
    };
    let ty = ctx.type_of(e)?;
    let bits = parse_int(t, ty.target()).map_err(one)?;
    ctx.constant(bits)
}

fn unary(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let op = text(e, "op")?;
    crate::check("UnaryOperator", op).map_err(one)?;
    let ty = ctx.type_of(e)?;
    let a = map_expr(ctx, child(ast, e, "operand")?)?;
    let (mop, width, same) = match op {
        "Plus" => return ctx.expect_width(e, a, ty.width, "the operand"),
        "Minus" => (Op::Neg, ty.width, true),
        "BitwiseNot" => (Op::Not, ty.width, true),
        "BitwiseAnd" => (Op::RedAnd, 1, false),
        "BitwiseOr" => (Op::RedOr, 1, false),
        "BitwiseXor" => (Op::RedXor, 1, false),
        "BitwiseNand" => (Op::RedNand, 1, false),
        "BitwiseNor" => (Op::RedNor, 1, false),
        "BitwiseXnor" => (Op::RedXnor, 1, false),
        "LogicalNot" => (Op::LogNot, 1, false),
        _ => return Err(unsupported(e, "an operator the mapping does not read")),
    };
    if same {
        ctx.expect_width(e, a, ty.width, "the operand")?;
    }
    ctx.expect_width(e, a, ctx.width(a), "")?; // the operand is its own width
    let r = ctx.emit(mop, &[a], width)?;
    ctx.expect_width(e, r, ty.width, "the result")
}

/// The places where a two-state value is 0 without any x source (Table 6-7, 11.5.1): these keep
/// 0 under the don't care rule of the semantics page, and each has a seeded fault that makes it
/// x (a test per site).
#[derive(Clone, Copy, Debug)]
pub(crate) enum ZeroSite {
    /// An automatic local or a function result read before any write.
    Fresh,
    /// A variable without an initial value.
    Init,
    /// A row of an array read through a defined index outside it.
    Array,
    /// An element select by a constant outside the value or with x bits.
    ElemSelect,
    /// The start of a register.
    Register,
    /// A bit with no driver.
    Undriven,
}

/// The bit a value of the kind holds before it is written: x for a four-state value, 0 for a
/// two-state one (Table 6-7, p. 156), at `site`.
#[must_use]
pub(crate) fn start_bit(rules: Rules, four_state: bool, site: ZeroSite) -> Bit4 {
    if four_state {
        return Bit4::X;
    }
    #[cfg(feature = "mutation-controls")]
    {
        use sc_equiv_model::rules::Mutation as M;
        let hit = matches!(
            (rules.mutation(), site),
            (Some(M::FreshReadsX), ZeroSite::Fresh)
                | (Some(M::InitFillX), ZeroSite::Init)
                | (Some(M::ArrayFillX), ZeroSite::Array)
                | (Some(M::ElemSelectFillX), ZeroSite::ElemSelect)
                | (Some(M::RegisterStartsX), ZeroSite::Register)
                | (Some(M::UndrivenFillX), ZeroSite::Undriven)
        );
        if hit {
            return Bit4::X;
        }
    }
    let _ = (rules, site);
    Bit4::Zero
}

/// A binary operator whose left operand is being mapped.
struct OpenBinary<'n> {
    e: &'n Node,
    ty: TypeInfo,
    nonzero_divisor: bool,
}

/// A binary operator. A chain `a op b op c ..` is read as `((a op b) op c) ..` (IEEE 1800-2023
/// 11.3.2: the binary operators associate left), so its length is the depth of
/// the left operands. They are followed with a list of the open operators, not with the stack: a
/// chain is one level of [`MAX_EXPR_DEPTH`] whatever its length. Cost `O(length)` memory.
fn binary(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let mut open = Vec::new();
    let mut at = e;
    let mut value = loop {
        let done =
            open_binary(ctx, at, &mut open).map_err(|d| crate::ast::place_unplaced(at, d))?;
        if let Some(value) = done {
            break value;
        }
        let left = child(ast, at, "left")?;
        if left.kind != "BinaryOp" {
            break map_expr(ctx, left)?;
        }
        at = left;
    };
    #[cfg(feature = "mutation-controls")]
    if ctx.rules.mutation() == Some(sc_equiv_model::rules::Mutation::ChainAppliedInReverse) {
        open.reverse();
    }
    while let Some(b) = open.pop() {
        let at = b.e;
        value = close_binary(ctx, &b, value).map_err(|d| crate::ast::place_unplaced(at, d))?;
    }
    Ok(value)
}

/// Reads what the operator `e` needs in front of its operands and puts it on `open`. An operator
/// whose operands have rules of their own is mapped here: its value.
fn open_binary<'n>(
    ctx: &mut ExprCtx<'_>,
    e: &'n Node,
    open: &mut Vec<OpenBinary<'n>>,
) -> R<Option<SigId>> {
    let ast = ctx.ast;
    let op = text(e, "op")?;
    crate::check("BinaryOperator", op).map_err(one)?;
    let ty = ctx.type_of(e)?;
    let rn = child(ast, e, "right")?;
    if op == "WildcardEquality" || op == "WildcardInequality" {
        let ln = child(ast, e, "left")?;
        return wildcard(ctx, e, ln, rn, op == "WildcardInequality", ty).map(Some);
    }
    // A zero divisor makes the whole result x (IEEE 1800-2023 11.4.3, p. 275).
    let nonzero_divisor = matches!(op, "Divide" | "Mod")
        && ctx
            .const_of(rn)?
            .is_some_and(|b| b.is_two_valued() && truth(&b) == Some(true));
    open.push(OpenBinary {
        e,
        ty,
        nonzero_divisor,
    });
    Ok(None)
}

/// The value of the operator `b` with the left operand `l`; maps the right operand.
fn close_binary(ctx: &mut ExprCtx<'_>, b: &OpenBinary<'_>, l: SigId) -> R<SigId> {
    let ast = ctx.ast;
    let OpenBinary {
        e,
        ty,
        nonzero_divisor,
    } = *b;
    let op = text(e, "op")?;
    let (ln, rn) = (child(ast, e, "left")?, child(ast, e, "right")?);
    let lt = ctx.type_of(ln)?;
    let rt = ctx.type_of(rn)?;
    let r = map_expr(ctx, rn)?;
    if op == "Power" {
        return power_expr(ctx, e, (l, lt.signed), (r, rt.signed), ty.width);
    }
    let cmp_signed = lt.signed && rt.signed;
    // The width every operand must have for the op, and the model op.
    let (mop, equal_operands, result_width) = match op {
        "Add" => (Op::Add, true, ty.width),
        "Subtract" => (Op::Sub, true, ty.width),
        "Multiply" => (Op::Mul, true, ty.width),
        "Divide" => (Op::Div { signed: ty.signed }, true, ty.width),
        "Mod" => (Op::Mod { signed: ty.signed }, true, ty.width),
        "BinaryAnd" => (Op::And, true, ty.width),
        "BinaryOr" => (Op::Or, true, ty.width),
        "BinaryXor" => (Op::Xor, true, ty.width),
        "BinaryXnor" => (Op::Xnor, true, ty.width),
        "Equality" | "CaseEquality" => (Op::Eq, true, 1),
        "Inequality" | "CaseInequality" => (Op::Ne, true, 1),
        "GreaterThanEqual" => (Op::Ge { signed: cmp_signed }, true, 1),
        "GreaterThan" => (Op::Gt { signed: cmp_signed }, true, 1),
        "LessThanEqual" => (Op::Le { signed: cmp_signed }, true, 1),
        "LessThan" => (Op::Lt { signed: cmp_signed }, true, 1),
        "LogicalAnd" => (Op::LogAnd, false, 1),
        "LogicalOr" => (Op::LogOr, false, 1),
        "LogicalShiftLeft" | "ArithmeticShiftLeft" => (Op::Shl, false, ty.width),
        "LogicalShiftRight" => (Op::Shr, false, ty.width),
        "ArithmeticShiftRight" => (if ty.signed { Op::AShr } else { Op::Shr }, false, ty.width),
        "LogicalImplication" => return implication(ctx, e, l, r, ty),
        "LogicalEquivalence" => return equivalence(ctx, e, l, r, ty),
        _ => return Err(unsupported(e, "an operator the mapping does not read")),
    };
    let (wl, wr) = (ctx.width(l), ctx.width(r));
    if equal_operands && wl != wr {
        return Err(invariant(
            e,
            &format!("the operands have {wl} and {wr} bits, but slang gives them one size"),
        ));
    }
    if matches!(mop, Op::Shl | Op::Shr | Op::AShr) {
        ctx.expect_width(e, l, ty.width, "the shifted operand")?;
    } else if matches!(
        op,
        "Add"
            | "Subtract"
            | "Multiply"
            | "Divide"
            | "Mod"
            | "BinaryAnd"
            | "BinaryOr"
            | "BinaryXor"
            | "BinaryXnor"
    ) {
        ctx.expect_width(e, l, ty.width, "the operands")?;
    }
    // IEEE 1800-2023 11.4.7 (p. 280): `0 && x` is 0 and `1 || x` is 1, so a logical
    // operator with a constant operand of that value is that constant whatever the other
    // operand is (x included) and reads nothing. A parameter that gates a path
    // (`FALL_THROUGH && valid`) then makes no edge, as it makes none in the value.
    if matches!(mop, Op::LogAnd | Op::LogOr) {
        let and = matches!(mop, Op::LogAnd);
        let dominated = [ctx.fold(l), ctx.fold(r)]
            .into_iter()
            .flatten()
            .any(|c| c.is_two_valued() && c.bits().contains(&Bit4::One) != and);
        if dominated {
            let out = ctx.constant(Bits4::new(vec![if and { Bit4::Zero } else { Bit4::One }]))?;
            return ctx.expect_width(e, out, ty.width, "the result");
        }
    }
    let out = ctx.emit(mop, &[l, r], result_width)?;
    if nonzero_divisor && ctx.is_defined(l) && ctx.is_defined(r) {
        // Defined operands and a divisor that is never zero: no x.
        ctx.set_defined(out, true);
    }
    ctx.expect_width(e, out, ty.width, "the result")
}

/// `a ** b` (IEEE 1800-2023 11.4.3, Table 11-4, p. 276). Two constants fold by [`power`]. The
/// constant base 2 with an exponent that is not a constant is `1 << b` in the width of the
/// base: a shift by an amount past the width gives 0, which is `2 ** b` modulo 2 to the width,
/// an exponent with an x bit gives x in every bit, as the table says, and a negative signed
/// exponent (its top bit set) gives 0, because 2 is none of 0, 1 and -1. Cost: one shift and,
/// for a signed exponent, one mux. Any other power with a variable operand is `EQV0159`.
fn power_expr(
    ctx: &mut ExprCtx<'_>,
    e: &Node,
    (l, l_signed): (SigId, bool),
    (r, r_signed): (SigId, bool),
    width: u32,
) -> R<SigId> {
    let base = ctx.fold(l);
    if let (Some(base), Some(exp)) = (&base, ctx.fold(r)) {
        ctx.expect_width(e, l, width, "the base")?;
        return ctx.constant(power(base, l_signed, &exp, r_signed));
    }
    let is_two = base.as_ref().is_some_and(|b| {
        b.is_two_valued()
            && b.bits()
                .iter()
                .enumerate()
                .all(|(i, x)| (*x == Bit4::One) == (i == 1))
    });
    if !is_two {
        return Err(one(Diagnostic::new(
            EQV0159,
            "a power has an operand that is not a constant and is not the base 2 with a \
                 variable exponent"
                .to_owned(),
        )
        .with_payload(crate::ast::at_payload(e))));
    }
    ctx.expect_width(e, l, width, "the base")?;
    let one_w = ctx.constant_i(1, width)?;
    let shifted = ctx.emit(Op::Shl, &[one_w, r], width)?;
    if !r_signed {
        return Ok(shifted);
    }
    let wr = ctx.width(r);
    let sign = ctx.emit(
        Op::Slice {
            lo: wr - 1,
            width: 1,
        },
        &[r],
        1,
    )?;
    // 0 shifted by the exponent is 0 for a defined exponent and x in every bit when a bit of
    // the exponent is x, as Table 11-4 says, whatever the sign bit.
    let zero = ctx.constant(Bits4::repeat(Bit4::Zero, width))?;
    let zero = ctx.emit(Op::Shl, &[zero, r], width)?;
    ctx.emit(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[sign, zero, shifted],
        width,
    )
}

/// `a ** b` of two constants, in the width of `a` (IEEE 1800-2023 11.4.3, Table 11-4, p. 276):
/// an x or z bit in either operand gives x; a negative exponent (a signed `b` with its top bit
/// set) gives x for a base 0, 1 for a base 1, 1 or -1 by the parity of `b` for a base -1 (a
/// signed `a` of all ones) and 0 otherwise; else `a` to the power `b` modulo 2 to the width,
/// with `0 ** 0` equal to 1. Cost: one square and multiply per bit of `b`, each quadratic in the
/// width of `a`.
pub(crate) fn power(a: &Bits4, a_signed: bool, b: &Bits4, b_signed: bool) -> Bits4 {
    let w = a.width();
    if !a.is_two_valued() || !b.is_two_valued() {
        return Bits4::repeat(Bit4::X, w);
    }
    let bits = |v: &Bits4| -> Vec<bool> { v.bits().iter().map(|x| *x == Bit4::One).collect() };
    let (av, bv) = (bits(a), bits(b));
    let to = |v: Vec<bool>| {
        Bits4::new(
            v.into_iter()
                .map(|x| if x { Bit4::One } else { Bit4::Zero })
                .collect(),
        )
    };
    let negative_b = b_signed && bv.last() == Some(&true);
    if negative_b {
        let zero = av.iter().all(|x| !x);
        let one = av.first() == Some(&true) && av.iter().skip(1).all(|x| !x);
        let minus_one = a_signed && !av.is_empty() && av.iter().all(|x| *x);
        return if zero {
            Bits4::repeat(Bit4::X, w)
        } else if minus_one {
            if bv.first() == Some(&true) {
                to(av)
            } else {
                Bits4::from_u64(w, 1)
            }
        } else if one {
            Bits4::from_u64(w, 1)
        } else {
            Bits4::from_u64(w, 0)
        };
    }
    // Product of two values modulo 2^w, bit 0 first.
    let mul = |x: &[bool], y: &[bool]| -> Vec<bool> {
        let mut out = vec![false; x.len()];
        for (i, &yi) in y.iter().enumerate() {
            if !yi {
                continue;
            }
            let mut carry = false;
            for j in i..x.len() {
                let s = u8::from(out[j]) + u8::from(x[j - i]) + u8::from(carry);
                out[j] = s & 1 == 1;
                carry = s >= 2;
            }
        }
        out
    };
    let mut result = vec![false; av.len()];
    if let Some(first) = result.first_mut() {
        *first = true;
    }
    for &bit in bv.iter().rev() {
        result = mul(&result, &result);
        if bit {
            result = mul(&result, &av);
        }
    }
    to(result)
}

/// Where a bit comes from through wiring ([`ExprCtx::wired_bits`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum WiredBit {
    /// A constant.
    Const(Bit4),
    /// The bit of a signal that is no wiring.
    Of(SigId, u32),
}

/// A piece of the right operand of a wildcard comparison.
enum Piece {
    /// A constant, whose x and z bits are wildcards.
    Const(Vec<Bit4>),
    /// A signal that holds no wildcard.
    Sig(SigId),
}

/// A piece of an expression that is cut at its constants, before anything is mapped.
enum Cut<'a> {
    /// A constant, least significant bit first.
    Const(Vec<Bit4>),
    /// An expression that is no constant.
    Expr(&'a Node),
}

/// Cuts the expression `n` into its constants and the rest, most significant piece first. The
/// operands of a concatenation are pieces of their own, because slang writes no constant for a
/// concatenation of literals; a zero extension of an unsigned operand puts zeros in front
/// (11.8.2). Constants next to each other are one piece.
fn cut<'n, 'a: 'n>(
    ctx: &mut ExprCtx<'a>,
    n: &'n Node,
    depth: u32,
    out: &mut Vec<Cut<'n>>,
) -> R<()> {
    if depth > MAX_EXPR_DEPTH {
        return Err(too_deep("the pattern"));
    }
    let ast = ctx.ast;
    if let Some(bits) = ctx.const_of(n)? {
        push_constant(out, bits.bits().to_vec());
        return Ok(());
    }
    match n.kind.as_str() {
        "Concatenation" => {
            for op in list_of(ast, n, "operands")? {
                cut(ctx, op, depth + 1, out)?;
            }
            return Ok(());
        }
        "Replication" => {
            let count_node = child(ast, n, "count")?;
            let count = ctx.const_index(count_node, "the multiplier of a replication")?;
            let inner = child(ast, n, "concat")?;
            // Each copy has a bit at least, and the type of the result bounds the copies.
            let copies = count.and_then(|c| u32::try_from(c).ok()).filter(|c| {
                *c == 0
                    || ctx
                        .type_of(n)
                        .is_ok_and(|t| u64::from(*c) <= u64::from(t.width))
            });
            let Some(copies) = copies else {
                return Err(unsupported(
                    n,
                    "the multiplier of a replication is x, z, negative or too large",
                ));
            };
            for _ in 0..copies {
                cut(ctx, inner, depth + 1, out)?;
            }
            return Ok(());
        }
        "Conversion" => {
            let operand = child(ast, n, "operand")?;
            let (from, to) = (ctx.type_of(operand)?, ctx.type_of(n)?);
            if !from.signed && !to.signed && to.four_state && to.width >= from.width {
                let pad = Bits4::repeat(Bit4::Zero, to.width - from.width);
                if pad.width() > 0 {
                    push_constant(out, pad.bits().to_vec());
                }
                return cut(ctx, operand, depth + 1, out);
            }
        }
        _ => {}
    }
    match ctx.constant_expression(n)? {
        Some(bits) => push_constant(out, bits.bits().to_vec()),
        None => out.push(Cut::Expr(n)),
    }
    Ok(())
}

/// Appends the constant `bits` below the pieces `out`; constants next to each other are one piece.
fn push_constant(out: &mut Vec<Cut<'_>>, mut bits: Vec<Bit4>) {
    if let Some(Cut::Const(high)) = out.last_mut() {
        bits.append(high);
        *high = bits;
    } else {
        out.push(Cut::Const(bits));
    }
}

/// The value of `n`, with its x and z bits, if it is a constant or made of constants only
/// (`{2'b1?, 2'd3}`), else `None`.
pub(crate) fn constant_pattern(ctx: &mut ExprCtx<'_>, n: &Node) -> R<Option<Bits4>> {
    let mut cuts = Vec::new();
    cut(ctx, n, 0, &mut cuts)?;
    Ok(match cuts.as_slice() {
        [Cut::Const(bits)] => Some(Bits4::new(bits.clone())),
        _ => None,
    })
}

/// The pieces of the right operand `n` of `==?`, most significant first. An operand that is no
/// constant is compared by value, so it must not hold an x, which would be a wildcard (11.4.6,
/// p. 280).
fn wildcard_pieces(ctx: &mut ExprCtx<'_>, n: &Node) -> R<Vec<Piece>> {
    let mut cuts = Vec::new();
    cut(ctx, n, 0, &mut cuts)?;
    let mut out = Vec::with_capacity(cuts.len());
    for piece in cuts {
        let n = match piece {
            Cut::Const(bits) => {
                out.push(Piece::Const(bits));
                continue;
            }
            Cut::Expr(n) => n,
        };
        let s = map_expr(ctx, n)?;
        if ctx.type_of(n)?.four_state && !ctx.is_defined(s) {
            return Err(unsupported(
                n,
                "an operand on the right of a wildcard comparison that is not a constant and may \
                 be x (its x and z bits would be wildcards)",
            ));
        }
        out.push(Piece::Sig(s));
    }
    Ok(out)
}

/// `a ==? b` and `a !=? b`: the x and z bits of the right operand are wildcards (IEEE 1800-2023
/// 11.4.6, p. 280). The operand is cut into constants, which are patterns, and signals without an
/// x ([`wildcard_pieces`]); the comparison is the `&` of the comparisons of the pieces, which is
/// 0 when a defined bit differs, else x when an x bit of `a` meets a bit that is no wildcard.
fn wildcard(
    ctx: &mut ExprCtx<'_>,
    e: &Node,
    ln: &Node,
    rn: &Node,
    negate: bool,
    ty: TypeInfo,
) -> R<SigId> {
    let pieces = wildcard_pieces(ctx, rn)?;
    let left = map_expr(ctx, ln)?;
    let width = |ctx: &ExprCtx<'_>, piece: &Piece| match piece {
        Piece::Const(b) => u32::try_from(b.len()).unwrap_or(u32::MAX),
        Piece::Sig(s) => ctx.width(*s),
    };
    let total: u64 = pieces
        .iter()
        .map(|piece| u64::from(width(ctx, piece)))
        .sum();
    if u64::from(ctx.width(left)) != total {
        return Err(invariant(
            e,
            "the operand and the pattern of a wildcard comparison differ in size",
        ));
    }
    if let [Piece::Const(bits)] = pieces.as_slice() {
        let pattern = Bits4::new(bits.clone());
        let op = if negate {
            Op::WildNe { pattern }
        } else {
            Op::WildEq { pattern }
        };
        let out = ctx.emit(op, &[left], 1)?;
        return ctx.expect_width(e, out, ty.width, "the result");
    }
    let mut hi = ctx.width(left);
    let mut acc: Option<SigId> = None;
    for piece in pieces {
        let w = width(ctx, &piece);
        hi -= w;
        let part = ctx.emit(Op::Slice { lo: hi, width: w }, &[left], w)?;
        let m = match piece {
            Piece::Const(bits) => ctx.emit(
                Op::WildEq {
                    pattern: Bits4::new(bits),
                },
                &[part],
                1,
            )?,
            Piece::Sig(s) => ctx.emit(Op::Eq, &[part, s], 1)?,
        };
        acc = Some(match acc {
            Some(a) => ctx.emit(Op::And, &[a, m], 1)?,
            None => m,
        });
    }
    let Some(mut out) = acc else {
        return Err(malformed(e, "right"));
    };
    if negate {
        out = ctx.emit(Op::LogNot, &[out], 1)?;
    }
    ctx.expect_width(e, out, ty.width, "the result")
}

/// `a -> b` is `!a || b` (IEEE 1800-2023 11.4.7, p. 280).
fn implication(ctx: &mut ExprCtx<'_>, e: &Node, l: SigId, r: SigId, ty: TypeInfo) -> R<SigId> {
    let not_l = ctx.emit(Op::LogNot, &[l], 1)?;
    let out = ctx.emit(Op::LogOr, &[not_l, r], 1)?;
    ctx.expect_width(e, out, ty.width, "the result")
}

/// `a <-> b` is `(a -> b) && (b -> a)`, which is `!a == !b` for the truth of each operand.
fn equivalence(ctx: &mut ExprCtx<'_>, e: &Node, l: SigId, r: SigId, ty: TypeInfo) -> R<SigId> {
    let not_l = ctx.emit(Op::LogNot, &[l], 1)?;
    let not_r = ctx.emit(Op::LogNot, &[r], 1)?;
    let out = ctx.emit(Op::Xnor, &[not_l, not_r], 1)?;
    ctx.expect_width(e, out, ty.width, "the result")
}

/// The condition of a `?:` node: the only condition, without a pattern or `&&&`.
pub(crate) fn condition_of<'a>(ast: &'a Ast, e: &Node) -> R<&'a Node> {
    match e.get("conditions") {
        Some(Value::List(items)) if items.len() == 1 => match items.first() {
            Some(Value::Obj(members)) => {
                if members.iter().any(|(k, _)| k == "pattern") {
                    return Err(unsupported(e, "a condition with a pattern"));
                }
                match members.iter().find(|(k, _)| k == "expr") {
                    Some((_, Value::Node(id))) => ast.node(*id).map_err(one),
                    _ => Err(malformed(e, "conditions")),
                }
            }
            _ => Err(malformed(e, "conditions")),
        },
        Some(Value::List(_)) => Err(unsupported(e, "a condition with `&&&`")),
        _ => Err(malformed(e, "conditions")),
    }
}

fn conditional(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let ty = ctx.type_of(e)?;
    let cond = condition_of(ast, e)?;
    let (left, right) = (child(ast, e, "left")?, child(ast, e, "right")?);
    // A known constant condition keeps the live arm only (11.4.11, p. 285).
    if let Some(bits) = ctx.const_of(cond)? {
        match truth(&bits) {
            Some(true) => return arm(ctx, e, left, ty),
            Some(false) => return arm(ctx, e, right, ty),
            None => {}
        }
    }
    let c = map_expr(ctx, cond)?;
    let sel = if ctx.width(c) > 1 {
        ctx.emit(Op::RedOr, &[c], 1)?
    } else {
        c
    };
    let a = arm(ctx, e, left, ty)?;
    let b = arm(ctx, e, right, ty)?;
    if !ctx.is_defined(sel)
        && !ctx.rules.plain_aggregates()
        && let Some(agg) = ctx.aggregate_units(e)?
    {
        return cond_aggregate(ctx, sel, a, b, ty, agg);
    }
    // A condition that may be x merges the arms (11.4.11, p. 285), also for a two-state
    // result: the x stays (the conversion rule of the semantics page).
    ctx.emit(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[sel, a, b],
        ty.width,
    )
}

/// The units of an unpacked aggregate that `?:` on an ambiguous condition compares (see
/// [`ExprCtx::aggregate_units`]).
struct Aggregate {
    /// An unpacked array (elements that match), not a struct (the whole value).
    array: bool,
    /// Each unit as (lowest bit, default value of its type), by increasing lowest bit.
    units: Vec<(u32, Bits4)>,
}

/// `sel ? a : b` over an unpacked aggregate whose condition may be x and whose units all have
/// the default x (IEEE 1800-2023 11.4.11, p. 286, Table 7-1, pp. 156 and 157): a 1 or a 0
/// picks an operand. On an ambiguous condition an unpacked struct is `a` when the operands are
/// logically equivalent (11.4.5: `==` is 1, so no bit is x), else x. An unpacked array is
/// combined element by element, down to elements that are no unpacked arrays: an element is
/// that of `a` where the elements match (every bit the same, an x matching an x), else x.
/// Either way the result holds for both values of the condition, so a 0 or 1 reading of the
/// unknown condition agrees with it. Cost: `O(width)` nodes, a fixed number per bit and unit.
fn cond_aggregate(
    ctx: &mut ExprCtx<'_>,
    sel: SigId,
    a: SigId,
    b: SigId,
    ty: TypeInfo,
    agg: Aggregate,
) -> R<SigId> {
    // The units tile the value by increasing lowest bit (`ExprCtx::aggregate_units`).
    let mut parts = Vec::with_capacity(agg.units.len());
    for (lo, default) in agg.units {
        let width = default.width();
        // An element where the arms differ is x, also where the type has a defined default
        // (a two-state member or an initial value): the don't care of the semantics page.
        let default = Bits4::repeat(Bit4::X, width);
        let (ak, bk) = if lo == 0 && width == ty.width {
            (a, b)
        } else {
            let at = Op::Slice { lo, width };
            (
                ctx.emit(at.clone(), &[a], width)?,
                ctx.emit(at, &[b], width)?,
            )
        };
        let same = if agg.array {
            identical(ctx, ak, bk, width)?
        } else {
            let eq = ctx.emit(Op::Eq, &[ak, bk], 1)?;
            ctx.emit(Op::TwoState, &[eq], 1)?
        };
        let d = ctx.constant(default)?;
        parts.push(ctx.emit(
            Op::Mux {
                form: SelectForm::Cond,
            },
            &[same, ak, d],
            width,
        )?);
    }
    // The first operand of a concatenation is the most significant.
    parts.reverse();
    let ambiguous = match parts.as_slice() {
        [one] => *one,
        _ => ctx.emit(Op::Concat, &parts, ty.width)?,
    };
    // Two-state selects: `is1` is 1 only for a condition that is 1, `is0` only for one that is
    // 0, so the ambiguous value is taken exactly when the condition is x or z.
    let is1 = ctx.emit(Op::TwoState, &[sel], 1)?;
    let not = ctx.emit(Op::LogNot, &[sel], 1)?;
    let is0 = ctx.emit(Op::TwoState, &[not], 1)?;
    let mux = SelectForm::Cond;
    let low = ctx.emit(Op::Mux { form: mux }, &[is0, b, ambiguous], ty.width)?;
    ctx.emit(Op::Mux { form: mux }, &[is1, a, low], ty.width)
}

/// A two-state bit that is 1 when `a` and `b` are the same in every bit, an x matching an x:
/// a bit is known when it reads 1 as itself or as its inverse after the two-state conversion,
/// which reads x as 0 (6.11.2, p. 110).
fn identical(ctx: &mut ExprCtx<'_>, a: SigId, b: SigId, width: u32) -> R<SigId> {
    let known = |ctx: &mut ExprCtx<'_>, s: SigId| -> R<SigId> {
        let is1 = ctx.emit(Op::TwoState, &[s], width)?;
        let inv = ctx.emit(Op::Not, &[s], width)?;
        let is0 = ctx.emit(Op::TwoState, &[inv], width)?;
        ctx.emit(Op::Or, &[is1, is0], width)
    };
    let (ka, kb) = (known(ctx, a)?, known(ctx, b)?);
    let both = ctx.emit(Op::And, &[ka, kb], width)?;
    let xnor = ctx.emit(Op::Xnor, &[a, b], width)?;
    let agree = ctx.emit(Op::TwoState, &[xnor], width)?;
    let same_known = ctx.emit(Op::And, &[both, agree], width)?;
    let either = ctx.emit(Op::Or, &[ka, kb], width)?;
    let both_x = ctx.emit(Op::Not, &[either], width)?;
    let bits = ctx.emit(Op::Or, &[same_known, both_x], width)?;
    ctx.emit(Op::RedAnd, &[bits], 1)
}

fn arm(ctx: &mut ExprCtx<'_>, e: &Node, arm: &Node, ty: TypeInfo) -> R<SigId> {
    let s = map_expr(ctx, arm)?;
    ctx.expect_width(e, s, ty.width, "an arm of the conditional operator")
}

/// A concatenation; `None` if every operand is an empty replication.
fn concat(ctx: &mut ExprCtx<'_>, e: &Node) -> R<Option<SigId>> {
    let ast = ctx.ast;
    let ty = ctx.type_of(e)?;
    let mut parts = Vec::new();
    for op in list_of(ast, e, "operands")? {
        let s = if op.kind == "Replication" {
            replicate(ctx, op)?
        } else {
            Some(map_expr(ctx, op)?)
        };
        parts.extend(s);
    }
    let out = match parts.as_slice() {
        [] => return Ok(None),
        [one] => *one,
        _ => ctx.emit(Op::Concat, &parts, ty.width)?,
    };
    Ok(Some(ctx.expect_width(
        e,
        out,
        ty.width,
        "the concatenation",
    )?))
}

/// A replication; `None` for a count of zero (IEEE 1800-2023 11.4.12.1, p. 287), which is an
/// empty operand.
fn replicate(ctx: &mut ExprCtx<'_>, e: &Node) -> R<Option<SigId>> {
    let ast = ctx.ast;
    let count_node = child(ast, e, "count")?;
    let Some(count) = ctx.const_index(count_node, "the multiplier of a replication")? else {
        return Err(unsupported(
            e,
            "the multiplier of a replication is x, z or too large",
        ));
    };
    let count = u32::try_from(count).map_err(|_| {
        unsupported(
            e,
            "the multiplier of a replication is negative or too large",
        )
    })?;
    if count == 0 {
        return Ok(None);
    }
    let inner = map_expr(ctx, child(ast, e, "concat")?)?;
    let width = ctx
        .width(inner)
        .checked_mul(count)
        .filter(|w| *w <= MAX_WIDTH)
        .ok_or_else(|| too_big("a replication"))?;
    let out = ctx.emit(Op::Repl(count), &[inner], width)?;
    let ty = ctx.type_of(e)?;
    Ok(Some(ctx.expect_width(
        e,
        out,
        ty.width,
        "the replication",
    )?))
}

/// The bits `[lo, lo + width)` of `v` (of `total` bits); where the part is outside the value
/// they are `fill`: x for a four-state value, 0 for a two-state one (IEEE 1800-2023 11.5.1,
/// p. 295).
fn const_part(
    ctx: &mut ExprCtx<'_>,
    v: SigId,
    total: u32,
    lo: i128,
    width: u32,
    fill: Bit4,
) -> R<SigId> {
    let hi = lo + i128::from(width);
    let in_lo = lo.max(0);
    let in_hi = hi.min(i128::from(total));
    if in_hi <= in_lo {
        return ctx.constant(Bits4::repeat(fill, width));
    }
    let slice = if in_lo == 0 && in_hi == i128::from(total) {
        v
    } else {
        let w = u32::try_from(in_hi - in_lo).map_err(|_| too_big("a part select"))?;
        let l = u32::try_from(in_lo).map_err(|_| too_big("a part select"))?;
        ctx.emit(Op::Slice { lo: l, width: w }, &[v], w)?
    };
    let mut parts = Vec::new();
    let above = u32::try_from(hi - in_hi).map_err(|_| too_big("a part select"))?;
    if above > 0 {
        parts.push(ctx.constant(Bits4::repeat(fill, above))?);
    }
    parts.push(slice);
    let below = u32::try_from(in_lo - lo).map_err(|_| too_big("a part select"))?;
    if below > 0 {
        parts.push(ctx.constant(Bits4::repeat(fill, below))?);
    }
    if let [only] = parts.as_slice() {
        Ok(*only)
    } else {
        ctx.emit(Op::Concat, &parts, width)
    }
}

/// What a dynamic part select reads from.
struct Source {
    v: SigId,
    total: u32,
    /// Whether the value is a four-state one (an outside read is x) or two-state (0).
    four_state: bool,
}

/// A part of `src` from a dynamic offset `s * index + c` in elements of `elem` bits: the lowest
/// bit is `(s * index + c) * elem`, `s` is 1 or -1. The offset is computed wide enough that a
/// negative one, read as unsigned, lies beyond the value, so a dynamic slice reads x for it.
///
/// A two-state value reads 0 outside (IEEE 1800-2023 11.5.1, p. 295), which the model's dynamic
/// slice cannot give, so the value is padded with zeros by `width - 1` bits below and `width`
/// bits above and a guard `offset <= total` selects the slice or 0. An index that may be x reads
/// x in every bit: the slice and the guard are x for it, and the result keeps the x (a
/// deviation from 11.5.1, see the semantics page). Cost: a copy of the value, `O(total + width)` bits.
#[allow(clippy::too_many_arguments, reason = "one formula")]
fn dynamic_part(
    ctx: &mut ExprCtx<'_>,
    src: &Source,
    index: SigId,
    index_signed: bool,
    ascending: bool,
    c: i128,
    elem: u32,
    width: u32,
) -> R<SigId> {
    let two_state = !src.four_state;
    let wi = ctx.width(index);
    let extra = if elem > 1 { ELEM_SLACK } else { 0 };
    let big = wi.max(24) + 1 + extra;
    let lo = if !ascending && c == 0 && elem == 1 && !index_signed && !two_state {
        index
    } else {
        let ext = ctx.resize(index, big, index_signed)?;
        let off = if ascending {
            let k = ctx.constant_i(c, big)?;
            ctx.emit(Op::Sub, &[k, ext], big)?
        } else if c == 0 {
            ext
        } else {
            let k = ctx.constant_i(c, big)?;
            ctx.emit(Op::Add, &[ext, k], big)?
        };
        if elem > 1 {
            let k = ctx.constant_i(i128::from(elem), big)?;
            ctx.emit(Op::Mul, &[off, k], big)?
        } else {
            off
        }
    };
    if !two_state {
        return ctx.emit(
            Op::DynSlice {
                width,
                base: Base::Up,
            },
            &[src.v, lo],
            width,
        );
    }
    let pad = width - 1;
    let mut parts = vec![ctx.constant(Bits4::repeat(Bit4::Zero, width))?, src.v];
    if pad > 0 {
        parts.push(ctx.constant(Bits4::repeat(Bit4::Zero, pad))?);
    }
    let padded_width = width + src.total + pad;
    let padded = ctx.emit(Op::Concat, &parts, padded_width)?;
    let lo2 = if pad > 0 {
        let k = ctx.constant_i(i128::from(pad), big)?;
        ctx.emit(Op::Add, &[lo, k], big)?
    } else {
        lo
    };
    let limit = ctx.constant_i(i128::from(pad) + i128::from(src.total), big)?;
    let guard = ctx.emit(Op::Le { signed: false }, &[lo2, limit], 1)?;
    let slice = ctx.emit(
        Op::DynSlice {
            width,
            base: Base::Up,
        },
        &[padded, lo2],
        width,
    )?;
    let zero = ctx.constant(Bits4::repeat(Bit4::Zero, width))?;
    let out = ctx.emit(
        Op::Mux {
            form: SelectForm::Cond,
        },
        &[guard, slice, zero],
        width,
    )?;
    // An index with an x bit makes the slice and the guard x, so the result is x in every bit,
    // for a two-state value as for a four-state one (the conversion rule of the semantics
    // page). A defined index needs no marking: in range the slice reads padded bits only, so
    // it is defined if the value is.
    if ctx.is_defined(index) {
        let defined = ctx.is_defined(src.v);
        ctx.set_defined(out, defined);
    }
    #[cfg(feature = "mutation-controls")]
    if ctx.rules.mutation() == Some(sc_equiv_model::rules::Mutation::XIndexReadsZero) {
        return ctx.emit(Op::TwoState, &[out], width);
    }
    Ok(out)
}

fn element_select(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let value = child(ast, e, "value")?;
    let selector = child(ast, e, "selector")?;
    let vt = match ctx.type_of(value) {
        Ok(t) => t,
        Err(d) if d.iter().any(|x| *x.code() == EQV0101) => return array::map_select(ctx, e),
        Err(d) => return Err(d),
    };
    let ty = ctx.type_of(e)?;
    let v = map_expr(ctx, value)?;
    let dim = vt.dim;
    let sel_ty = ctx.type_of(selector)?;
    let fill = start_bit(ctx.rules, vt.four_state, ZeroSite::ElemSelect);
    let out = if let Some(bits) = ctx.const_of(selector)? {
        match to_i64(&bits, sel_ty.signed) {
            Some(i) if dim.contains(i128::from(i)) => {
                let lo = dim.position(i128::from(i)) * i128::from(dim.elem);
                const_part(ctx, v, vt.width, lo, dim.elem, fill)?
            }
            _ => ctx.constant(Bits4::repeat(fill, dim.elem))?,
        }
    } else {
        let idx = map_expr(ctx, selector)?;
        // lowest bit = (s * i + c) * elem with s = 1, c = -right (descending) or s = -1, c = right.
        let c = if dim.descending() {
            -i128::from(dim.right)
        } else {
            i128::from(dim.right)
        };
        let src = Source {
            v,
            total: vt.width,
            four_state: vt.four_state,
        };
        if dim.elem > 1 {
            let rows = array::Rows {
                left: dim.left,
                right: dim.right,
                elem: dim.elem,
                four_state: vt.four_state,
            };
            array::select_read(ctx, v, &rows, idx, sel_ty.signed)?
        } else {
            dynamic_part(
                ctx,
                &src,
                idx,
                sel_ty.signed,
                !dim.descending(),
                c,
                dim.elem,
                dim.elem,
            )?
        }
    };
    ctx.expect_width(e, out, ty.width, "the selected element")
}

fn range_select(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let kind = text(e, "selectionKind")?;
    crate::check("RangeSelectionKind", kind).map_err(one)?;
    let value = child(ast, e, "value")?;
    let (ln, rn) = (child(ast, e, "left")?, child(ast, e, "right")?);
    let vt = match ctx.type_of(value) {
        Ok(t) => t,
        Err(d) if d.iter().any(|x| *x.code() == EQV0101) => return array::map_select(ctx, e),
        Err(d) => return Err(d),
    };
    let ty = ctx.type_of(e)?;
    let v = map_expr(ctx, value)?;
    let dim = vt.dim;
    let elem = i128::from(dim.elem);
    let fill = if vt.four_state { Bit4::X } else { Bit4::Zero };
    let out = if kind == "Simple" {
        let (Some(first), Some(second)) = (
            ctx.const_index(ln, "the bound of a part select")?,
            ctx.const_index(rn, "the bound of a part select")?,
        ) else {
            return Err(unsupported(e, "a bound of a part select is x or z"));
        };
        let (pa, pb) = (
            dim.position(i128::from(first)),
            dim.position(i128::from(second)),
        );
        let n = (pa - pb).unsigned_abs() + 1;
        let width = u32::try_from(n * elem.unsigned_abs())
            .ok()
            .filter(|w| *w <= MAX_WIDTH)
            .ok_or_else(|| too_big("a part select"))?;
        const_part(ctx, v, vt.width, pa.min(pb) * elem, width, fill)?
    } else {
        let Some(count) = ctx.const_index(rn, "the width of an indexed part select")? else {
            return Err(unsupported(
                e,
                "the width of an indexed part select is x or z",
            ));
        };
        let count = u32::try_from(count)
            .ok()
            .filter(|c| *c >= 1)
            .ok_or_else(|| unsupported(e, "the width of an indexed part select is not positive"))?;
        let width = count
            .checked_mul(dim.elem)
            .filter(|x| *x <= MAX_WIDTH)
            .ok_or_else(|| too_big("a part select"))?;
        let up = kind == "IndexedUp";
        let (ascending, w128, right) =
            (!dim.descending(), i128::from(count), i128::from(dim.right));
        // First element of the part, counted from the right bound:
        // descending: i - right (up) or i - w + 1 - right (down);
        // ascending: right - i - w + 1 (up) or right - i (down).
        let c = match (ascending, up) {
            (false, true) => -right,
            (false, false) => -right - w128 + 1,
            (true, true) => right - w128 + 1,
            (true, false) => right,
        };
        let idx_ty = ctx.type_of(ln)?;
        if let Some(bits) = ctx.const_of(ln)? {
            let Some(i) = to_i64(&bits, idx_ty.signed) else {
                return ctx.constant(Bits4::repeat(fill, width));
            };
            let first = if ascending {
                c - i128::from(i)
            } else {
                c + i128::from(i)
            };
            const_part(ctx, v, vt.width, first * elem, width, fill)?
        } else {
            let idx = map_expr(ctx, ln)?;
            let src = Source {
                v,
                total: vt.width,
                four_state: vt.four_state,
            };
            dynamic_part(ctx, &src, idx, idx_ty.signed, ascending, c, dim.elem, width)?
        }
    };
    ctx.expect_width(e, out, ty.width, "the selected part")
}

fn member_access(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let ty = ctx.type_of(e)?;
    let Some(Value::Link(l)) = e.get("member") else {
        return Err(malformed(e, "member"));
    };
    let field = ast.node(ast.target(l).map_err(one)?).map_err(one)?;
    if field.kind != "Field" {
        return Err(unsupported(
            e,
            "a member that is not a field of a packed struct or union",
        ));
    }
    let lo = match field.get("bitOffset") {
        Some(Value::Num(n)) => n
            .parse::<u32>()
            .map_err(|_| malformed(field, "bitOffset"))?,
        _ => return Err(malformed(field, "bitOffset")),
    };
    let ft = ctx.type_of(field)?;
    let value = child(ast, e, "value")?;
    let vt = ctx.type_of(value)?;
    let v = map_expr(ctx, value)?;
    if u64::from(lo) + u64::from(ft.width) > u64::from(vt.width) {
        return Err(invariant(e, "the field lies outside the aggregate"));
    }
    let out = if lo == 0 && ft.width == vt.width {
        v
    } else {
        ctx.emit(
            Op::Slice {
                lo,
                width: ft.width,
            },
            &[v],
            ft.width,
        )?
    };
    // A two-state member of a four-state struct or union is converted when it is read (7.2.1).
    let out = if vt.four_state && !ft.four_state {
        ctx.end_drive(out, e)?
    } else {
        out
    };
    ctx.expect_width(e, out, ty.width, "the field")
}

fn call(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let name = match e.get("subroutine") {
        Some(Value::Str(s)) => s.as_str(),
        Some(Value::Link(_)) => return user_call(ctx, e),
        _ => return Err(malformed(e, "subroutine")),
    };
    crate::check("SystemSubroutine", name).map_err(one)?;
    let ty = ctx.type_of(e)?;
    if matches!(
        name,
        "$clog2" | "$bits" | "$size" | "$high" | "$low" | "$left" | "$right"
    ) {
        // The value is the constant slang evaluated; the arguments (a type for `$bits`) are
        // not values and are not read.
        #[allow(clippy::single_match_else, reason = "a constant or the fallback")]
        return match e.get("constant") {
            Some(Value::Const(t)) => {
                let bits = parse_int(t, ty.target()).map_err(one)?;
                ctx.constant(bits)
            }
            _ => {
                // The width follows from the type of the argument alone; a type of no fixed size
                // has none here (20.6.2).
                if name == "$bits"
                    && let [arg] = call_args(ast, e)?.as_slice()
                {
                    let of = ctx.type_of(arg)?;
                    let bits = bits_of(ctx.rules, &of);
                    return ctx.constant(Bits4::from_u64(ty.width, bits));
                }
                // `$clog2` of a function argument that is a constant at the call, or of an
                // expression of constants that slang leaves to the reader.
                if name == "$clog2"
                    && let [arg] = call_args(ast, e)?.as_slice()
                    && let Some(bits) = constant_argument(ctx, arg)?
                    && let Some(n) = clog2_of(&bits)
                {
                    return ctx.constant(Bits4::from_u64(ty.width, n));
                }
                Err(one(Diagnostic::new(
                    EQV0157,
                    format!(
                        "`{name}` has no constant value from slang, and its argument is not a constant at this call"
                    ),
                )
                .with_payload(crate::ast::at_payload(e))))
            }
        };
    }
    let args = call_args(ast, e)?;
    let [arg] = args.as_slice() else {
        return Err(unsupported(e, "the call does not have one argument"));
    };
    let a = map_expr(ctx, arg)?;
    let w = ctx.width(a);
    match name {
        "$signed" | "$unsigned" => ctx.expect_width(e, a, ty.width, "the argument"),
        "$countones" | "$onehot0" | "$onehot"
            if !ctx.is_defined(a) && ctx.type_of(arg)?.four_state =>
        {
            Err(one(Diagnostic::new(
                EQV0120,
                format!("`{name}` is applied to a four-state value that may be x"),
            )
            .with_payload(crate::ast::at_payload(e))))
        }
        "$countones" => {
            let n = count_ones(ctx, a, w)?;
            let out = ctx.resize(n, ty.width, false)?;
            ctx.expect_width(e, out, ty.width, "the result")
        }
        "$onehot0" | "$onehot" => {
            let out = onehot(ctx, a, w, name == "$onehot")?;
            ctx.expect_width(e, out, ty.width, "the result")
        }
        _ => Err(unsupported(
            e,
            "a system function the mapping does not read",
        )),
    }
}

/// Whether `n` is a system function of the type of its argument (IEEE 1800-2023 20.6.2, 20.7), which
/// reads no value of it.
pub(crate) fn is_type_query(n: &Node) -> bool {
    n.kind == "Call"
        && matches!(
            n.get("subroutine"),
            Some(Value::Str(s))
                if matches!(s.as_str(), "$bits" | "$size" | "$high" | "$low" | "$left" | "$right")
        )
}

/// The value of `$bits` of an expression or type (IEEE 1800-2023 20.6.2): the number of bits of the
/// type, where a 4-state bit counts as one.
#[cfg_attr(
    not(feature = "mutation-controls"),
    allow(unused_variables, reason = "the seeded fault reads the rules")
)]
fn bits_of(rules: Rules, ty: &TypeInfo) -> u64 {
    #[cfg(feature = "mutation-controls")]
    if rules.mutation() == Some(sc_equiv_model::rules::Mutation::BitsOfOneElement) {
        return u64::from(ty.dim.elem);
    }
    u64::from(ty.width)
}

/// The value of the argument `arg` of a system function if it is a constant: one that slang wrote,
/// or an expression whose mapping reads constants only, such as a member of a struct parameter
/// (`Cfg.width / 8`). slang writes the value of a call only where it has evaluated it, and that is not
/// every place where the argument is a constant. The value is the one of the model rules for the
/// operators, by the fold of the mapped cone.
fn constant_argument(ctx: &mut ExprCtx<'_>, arg: &Node) -> R<Option<Bits4>> {
    if let Some(bits) = ctx.const_of(arg)? {
        return Ok(Some(bits));
    }
    let s = map_expr(ctx, arg)?;
    Ok(ctx.fold(s))
}

/// The ceiling of the base 2 logarithm of the unsigned value of `bits`, 0 for the value 0
/// (20.8.1), `None` if a bit is x or z.
fn clog2_of(bits: &Bits4) -> Option<u64> {
    if !bits.is_two_valued() {
        return None;
    }
    let ones = bits.bits().iter().filter(|b| **b == Bit4::One).count();
    let Some(high) = bits.bits().iter().rposition(|b| *b == Bit4::One) else {
        return Some(0);
    };
    let high = u64::try_from(high).ok()?;
    Some(if ones == 1 { high } else { high + 1 })
}

/// A call of a function in an expression: the call is inlined (IEEE 1800-2023 13.4).
fn user_call(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ty = ctx.type_of(e)?;
    let inl = crate::map::subprog::inline_call(ctx, e, &BTreeMap::new())?;
    if !inl.outs.is_empty() {
        return Err(one(Diagnostic::new(
            crate::codes::EQV0124,
            "the call has an output or inout argument inside an expression".to_owned(),
        )
        .with_payload(crate::ast::at_payload(e))));
    }
    let Some(v) = inl.value else {
        return Err(unsupported(
            e,
            "a call of a subroutine without a value in an expression",
        ));
    };
    ctx.expect_width(e, v, ty.width, "the value of the call")
}

/// `a inside {set}` (IEEE 1800-2023 11.4.13): the or of the matches of the members. A constant
/// member is compared with `==?`: its x and z bits are wildcards of that member; any other
/// member is compared with `==`. A range `[lo:hi]` is `a >= lo && a <= hi`. x on the left is
/// x unless a bit that is known decides, as for `==?`.
fn inside(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let ty = ctx.type_of(e)?;
    let ln = child(ast, e, "left")?;
    let lt = ctx.type_of(ln)?;
    let l = map_expr(ctx, ln)?;
    let Some(Value::List(items)) = e.get("rangeList") else {
        return Err(malformed(e, "rangeList"));
    };
    let mut acc: Option<SigId> = None;
    for it in items {
        let Value::Node(id) = it else {
            return Err(malformed(e, "rangeList"));
        };
        let item = ast.node(*id).map_err(one)?;
        let m = if item.kind == "ValueRange" {
            if text(item, "rangeKind")? != "Simple" {
                return Err(unsupported(item, "a range with a tolerance"));
            }
            let lo = map_expr(ctx, child(ast, item, "left")?)?;
            let hi = map_expr(ctx, child(ast, item, "right")?)?;
            let signed = lt.signed
                && ctx.type_of(child(ast, item, "left")?)?.signed
                && ctx.type_of(child(ast, item, "right")?)?.signed;
            if ctx.width(lo) != ctx.width(l) || ctx.width(hi) != ctx.width(l) {
                return Err(invariant(item, "the range and the operand differ in size"));
            }
            let ge = ctx.emit(Op::Ge { signed }, &[l, lo], 1)?;
            let le = ctx.emit(Op::Le { signed }, &[l, hi], 1)?;
            ctx.emit(Op::And, &[ge, le], 1)?
        } else if let Some(bits) = constant_pattern(ctx, item)? {
            if ctx.width(l) != bits.width() {
                return Err(invariant(item, "the member and the operand differ in size"));
            }
            if bits.is_two_valued() {
                let c = ctx.constant(bits)?;
                ctx.emit(Op::Eq, &[l, c], 1)?
            } else {
                let pattern = Bits4::new(
                    bits.bits()
                        .iter()
                        .map(|b| if *b == Bit4::Z { Bit4::X } else { *b })
                        .collect(),
                );
                ctx.emit(Op::WildEq { pattern }, &[l], 1)?
            }
        } else {
            let s = map_expr(ctx, item)?;
            if ctx.width(s) != ctx.width(l) {
                return Err(invariant(item, "the member and the operand differ in size"));
            }
            // The standard compares with `==?`, where x and z bits of the member are
            // wildcards (11.4.13). Wildcards are constant per member, so a member that may
            // carry an x is refused.
            if ctx.type_of(item)?.four_state && !ctx.is_defined(s) {
                return Err(unsupported(
                    item,
                    "a member of `inside` that is not a constant and may be x (its x and z bits would be wildcards)",
                ));
            }
            ctx.emit(Op::Eq, &[l, s], 1)?
        };
        acc = Some(match acc {
            Some(a) => ctx.emit(Op::Or, &[a, m], 1)?,
            None => m,
        });
    }
    let Some(r) = acc else {
        return Err(malformed(e, "rangeList"));
    };
    ctx.expect_width(e, r, ty.width, "the result")
}

/// A string literal: its value is the constant slang wrote, 8 bits per character (5.9).
fn string_literal(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let Some(Value::Const(t)) = e.get("constant") else {
        return Err(malformed(e, "constant"));
    };
    let ty = ctx.type_of(e)?;
    let bits = parse_int(t, ty.target()).map_err(one)?;
    if let Some(Value::Str(lit)) = e.get("literal")
        && !lit.contains('\\')
        && bits.width() as usize != 8 * lit.chars().count().max(1)
    {
        return Err(invariant(e, "a string literal is not 8 bits per character"));
    }
    ctx.constant(bits)
}

fn no_pattern(e: &Node, why: &str) -> Vec<Diagnostic> {
    one(Diagnostic::new(
        EQV0158,
        format!("the assignment pattern is not mapped: {why}"),
    )
    .with_payload(crate::ast::at_payload(e)))
}

/// One member of a struct or element of an array: width, state, the field node (a struct member
/// only) and the resolved type.
type Slot = (u32, bool, Option<NodeId>, NodeId);

/// The members of the struct (packed or unpacked) or the elements of the array (packed or
/// unpacked) type `tid` of `width` bits, in the order of their declaration; `None` for any other
/// type. [`join_slots`] puts their values together.
fn pattern_slots(ctx: &mut ExprCtx<'_>, tid: NodeId, width: u32) -> R<Option<Vec<Slot>>> {
    let ast = ctx.ast;
    let tnode = ast.node(tid).map_err(one)?;
    let mut slots: Vec<Slot> = Vec::new();
    match tnode.kind.as_str() {
        kind @ ("PackedStructType" | "UnpackedStructType") => {
            let mut fields: Vec<(u32, Slot)> = Vec::new();
            if let Some(Value::List(items)) = tnode.get("members") {
                for it in items {
                    let Value::Node(id) = it else { continue };
                    let f = ast.node(*id).map_err(one)?;
                    if f.kind != "Field" {
                        continue;
                    }
                    let lo = match f.get("bitOffset") {
                        Some(Value::Num(n)) => {
                            n.parse::<u32>().map_err(|_| malformed(f, "bitOffset"))?
                        }
                        _ => return Err(malformed(f, "bitOffset")),
                    };
                    let ft = ctx.type_of(f)?;
                    let ftid = ctx.resolved_type(f, "type")?;
                    fields.push((lo, (ft.width, ft.four_state, Some(*id), ftid)));
                }
            }
            fields.sort_by_key(|f| std::cmp::Reverse(f.0));
            let mut next = width;
            for (lo, slot) in &fields {
                if lo.checked_add(slot.0) != Some(next) {
                    return Err(invariant(tnode, "the fields do not tile the struct"));
                }
                next = *lo;
            }
            if next != 0 {
                return Err(invariant(tnode, "the fields do not tile the struct"));
            }
            slots.extend(fields.into_iter().map(|(_, slot)| slot));
            if kind == "UnpackedStructType" {
                // The first member is at bit 0 (see `array::elements`).
                slots.reverse();
            }
        }
        "PackedArrayType" => {
            let elem = ctx.type_ref(tnode, "elementType", 0)?;
            let etid = ctx.resolved_type(tnode, "elementType")?;
            let (l, r) = match tnode.get("range") {
                Some(Value::Str(s)) => parse_range(s).ok_or_else(|| malformed(tnode, "range"))?,
                _ => return Err(malformed(tnode, "range")),
            };
            let count = (i128::from(l) - i128::from(r)).unsigned_abs() + 1;
            if count.checked_mul(u128::from(elem.width)) != Some(u128::from(width)) {
                return Err(invariant(tnode, "the elements do not tile the array"));
            }
            for _ in 0..count {
                slots.push((elem.width, elem.four_state, None, etid));
            }
        }
        "FixedSizeUnpackedArrayType" => {
            // The outermost dimension, laid out as in `array::elements`.
            let Some((count, etid)) = crate::map::array::outer_level(ctx, tnode)? else {
                return Ok(None);
            };
            let elem = ctx.type_node(etid, 0)?;
            if count.checked_mul(u64::from(elem.width)) != Some(u64::from(width)) {
                return Err(invariant(tnode, "the elements do not tile the array"));
            }
            for _ in 0..count {
                slots.push((elem.width, elem.four_state, None, etid));
            }
        }
        _ => return Ok(None),
    }
    Ok(Some(slots))
}

/// The value of the type `tid` whose members or elements have the values `parts`, in the order
/// of [`pattern_slots`]: the first one is in the most significant bits (7.2.1, 7.4.1), in an
/// unpacked struct, whose layout is ours, in the least significant ones.
fn join_slots(ctx: &mut ExprCtx<'_>, tid: NodeId, mut parts: Vec<SigId>, width: u32) -> R<SigId> {
    if ctx.ast.node(tid).map_err(one)?.kind == "UnpackedStructType" {
        parts.reverse();
    }
    match parts.as_slice() {
        [one] => Ok(*one),
        _ => ctx.emit(Op::Concat, &parts, width),
    }
}

/// Whether a `default` setter gives a member of the type `tid` its value as a whole: a simple bit
/// vector (a scalar, a predefined integer or a packed array of a scalar, 6.11.1), and any other
/// type that is no array and no struct, so an enum and a packed union (IEEE 1800-2023 10.9.1 and
/// 10.9.2: the value is cast to the type of the member).
fn takes_default_whole(ctx: &ExprCtx<'_>, tid: NodeId) -> R<bool> {
    let ast = ctx.ast;
    let t = ast.node(tid).map_err(one)?;
    Ok(match t.kind.as_str() {
        "ScalarType" | "PredefinedIntegerType" | "EnumType" | "PackedUnionType" => true,
        "PackedArrayType" => {
            let et = ctx.resolved_type(t, "elementType")?;
            ast.node(et).map_err(one)?.kind == "ScalarType"
        }
        _ => false,
    })
}

/// A constant default setter `d` narrower than the member it covers, extended to `width` bits
/// (10.9.1 with 11.8.2): an unbased unsized literal (`'0`, `'1`, `'x`, `'z`) fills every bit with
/// its value; a signed default is sign-extended; any other default is zero-extended (11.8.2).
/// Only a context-independent primary is extended (an integer literal, an unbased unsized
/// literal, a named value, a conversion): the default is evaluated in the context of each
/// element (11.6.1), so `~4'd0` is `16'hFFFF` there, not the extension of `4'hF`. Any other
/// default, an integer literal whose leftmost bit is x or z, and a default that is no constant are
/// `EQV0158`. The constant and the type are the ones slang wrote.
fn extend_default(
    ctx: &mut ExprCtx<'_>,
    e: &Node,
    d: &Node,
    dsig: SigId,
    dt: TypeInfo,
    width: u32,
) -> R<SigId> {
    let narrower = || {
        no_pattern(
            e,
            "the default setter is narrower than a member it covers and is no constant, so it \
             would be extended",
        )
    };
    if !matches!(
        d.kind.as_str(),
        "IntegerLiteral" | "UnbasedUnsizedIntegerLiteral" | "NamedValue" | "Conversion"
    ) {
        return Err(no_pattern(
            e,
            "the default setter is narrower than a member it covers and depends on the width of \
             its context, so it would be extended",
        ));
    }
    let Some(value) = ctx.fold(dsig) else {
        return Err(narrower());
    };
    let mut bits = value.bits().to_vec();
    let Some(top) = bits.last().copied() else {
        return Err(narrower());
    };
    let pad = if d.kind == "UnbasedUnsizedIntegerLiteral" {
        bits[0]
    } else if matches!(top, Bit4::X | Bit4::Z) && d.kind == "IntegerLiteral" {
        // Whether the literal is sized is not in the AST: padding with x would be wrong for a
        // sized one (11.8.2 zero-extends), zero would be wrong for an unsized one (5.7.1).
        return Err(no_pattern(
            e,
            "the default setter is a literal with an x or z leftmost bit that would be extended",
        ));
    } else if dt.signed {
        top
    } else {
        Bit4::Zero
    };
    bits.resize(width as usize, pad);
    ctx.constant(Bits4::new(bits))
}

/// The value of a member of type `tid` that no setter names, from the `default` setter `d`
/// (10.9.1, 10.9.2): `d` itself if the member has the type of `d` or is no array and no struct
/// (cast to the member: equal width, the low bits when `d` is wider, [`extend_default`] when it is
/// narrower; an x or z bit of a constant is 0 in a two-state member, 6.11.2); otherwise the
/// default applies to each member or element of the member in the same way. `dsig` is `d` mapped
/// once.
fn default_member(
    ctx: &mut ExprCtx<'_>,
    e: &Node,
    d: &Node,
    dsig: SigId,
    tid: NodeId,
    depth: u32,
) -> R<SigId> {
    if depth > MAX_TYPE_DEPTH {
        return Err(too_deep("a type"));
    }
    let dt = ctx.type_of(d)?;
    let mt = ctx.type_node(tid, 0)?;
    let same = ctx.resolved_type(d, "type").is_ok_and(|x| x == tid);
    if same || takes_default_whole(ctx, tid)? {
        let out = match dt.width.cmp(&mt.width) {
            std::cmp::Ordering::Equal => Ok(dsig),
            std::cmp::Ordering::Greater => ctx.emit(
                Op::Slice {
                    lo: 0,
                    width: mt.width,
                },
                &[dsig],
                mt.width,
            ),
            std::cmp::Ordering::Less => {
                let out = extend_default(ctx, e, d, dsig, dt, mt.width)?;
                // `'1` fills the member in an assignment (5.7.1), and is the value 1 in the cast
                // that an enum needs (6.19.3, 6.24.1: the operand is self-determined). 10.9.2
                // asks for both, so only `'0`, which is 0 either way, is read.
                if d.kind == "UnbasedUnsizedIntegerLiteral"
                    && ctx.ast.node(tid).map_err(one)?.kind == "EnumType"
                    && ctx
                        .fold(out)
                        .is_none_or(|v| v.bits().iter().any(|b| *b != Bit4::Zero))
                {
                    return Err(no_pattern(
                        e,
                        "the default setter fills an enum with an unbased literal other than '0",
                    ));
                }
                Ok(out)
            }
        }?;
        if dt.four_state
            && !mt.four_state
            && let Some(v) = ctx.fold(out).filter(|v| !v.is_two_valued())
        {
            let known = v.bits().iter().map(|b| match b {
                Bit4::One => Bit4::One,
                _ => Bit4::Zero,
            });
            return ctx.constant(Bits4::new(known.collect()));
        }
        return Ok(out);
    }
    let Some(slots) = pattern_slots(ctx, tid, mt.width)? else {
        return Err(no_pattern(
            e,
            "the default setter covers a member of a type the mapping does not read",
        ));
    };
    let mut parts = Vec::with_capacity(slots.len());
    for (_, _, _, stid) in &slots {
        parts.push(default_member(ctx, e, d, dsig, *stid, depth + 1)?);
    }
    let out = join_slots(ctx, tid, parts, mt.width)?;
    ctx.expect_width(e, out, mt.width, "the member")
}

/// An assignment pattern of a struct or an array, packed or unpacked (IEEE 1800-2023 10.9.1, 10.9.2).
/// A pattern of a packed type slang folded to a constant is that constant. Any other is its
/// members put together ([`join_slots`]): a member from the pattern, or from the `default` setter
/// ([`default_member`]).
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one rule: the members of the target, then the setters of the pattern form"
)]
fn pattern(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let ty = ctx.type_of(e)?;
    let tid = ctx.resolved_type(e, "type")?;
    // The constant of an unpacked type is printed member by member (`[1,2]`): the setters below
    // give the same value.
    let packed = !matches!(
        ast.node(tid).map_err(one)?.kind.as_str(),
        "UnpackedStructType" | "FixedSizeUnpackedArrayType"
    );
    if packed && let Some(Value::Const(t)) = e.get("constant") {
        let bits = parse_int(t, ty.target()).map_err(one)?;
        return ctx.constant(bits);
    }
    let Some(slots) = pattern_slots(ctx, tid, ty.width)? else {
        return Err(no_pattern(e, "the target is not a struct or an array"));
    };
    let mut setters: Vec<Option<&Node>> = vec![None; slots.len()];
    let mut default: Option<&Node> = None;
    match e.kind.as_str() {
        "SimpleAssignmentPattern" => {
            let els = list_of(ast, e, "elements")?;
            if els.len() != slots.len() {
                return Err(invariant(
                    e,
                    "the number of elements is not the number of members",
                ));
            }
            for (i, x) in els.into_iter().enumerate() {
                setters[i] = Some(x);
            }
        }
        "ReplicatedAssignmentPattern" => {
            let count_node = child(ast, e, "count")?;
            let Some(count) = ctx.const_index(count_node, "the count of a replicated pattern")?
            else {
                return Err(no_pattern(e, "the count is x or too large"));
            };
            let els = list_of(ast, e, "elements")?;
            let total = usize::try_from(count)
                .ok()
                .and_then(|c| c.checked_mul(els.len()));
            if total != Some(slots.len()) || els.is_empty() {
                return Err(invariant(
                    e,
                    "the replicated elements are not as many as the members",
                ));
            }
            for (i, slot) in setters.iter_mut().enumerate() {
                *slot = Some(els[i % els.len()]);
            }
        }
        _ => {
            if e.get("typeSetters").is_some() || e.get("indexSetters").is_some() {
                return Err(no_pattern(e, "a type or index setter is not mapped"));
            }
            if let Some(Value::List(items)) = e.get("memberSetters") {
                for it in items {
                    let Value::Obj(o) = it else {
                        return Err(malformed(e, "memberSetters"));
                    };
                    let mut member = None;
                    let mut expr = None;
                    for (k, v) in o {
                        match (k.as_str(), v) {
                            ("member", Value::Link(l)) => {
                                member = Some(ast.target(l).map_err(one)?);
                            }
                            ("expr", Value::Node(id)) => expr = Some(*id),
                            _ => {}
                        }
                    }
                    let (Some(m), Some(x)) = (member, expr) else {
                        return Err(malformed(e, "memberSetters"));
                    };
                    let Some(i) = slots.iter().position(|s| s.2 == Some(m)) else {
                        return Err(invariant(e, "a setter names a member of another type"));
                    };
                    if setters[i].is_some() {
                        return Err(invariant(e, "a member has two setters"));
                    }
                    setters[i] = Some(ast.node(x).map_err(one)?);
                }
            }
            if e.get("defaultSetter").is_some() {
                default = Some(child(ast, e, "defaultSetter")?);
            }
        }
    }
    let dsig = match default {
        Some(d) => Some(map_expr(ctx, d)?),
        None => None,
    };
    let mut parts = Vec::with_capacity(slots.len());
    for (i, (w, _, _, mtid)) in slots.iter().enumerate() {
        let sig = if let Some(x) = setters[i] {
            let s = map_expr(ctx, x)?;
            ctx.expect_width(x, s, *w, "the member")?
        } else if let (Some(d), Some(ds)) = (default, dsig) {
            default_member(ctx, e, d, ds, *mtid, 0)?
        } else {
            return Err(invariant(
                e,
                "a member has no setter and there is no default",
            ));
        };
        parts.push(sig);
    }
    if parts.is_empty() {
        return Err(invariant(e, "an empty pattern"));
    }
    let out = join_slots(ctx, tid, parts, ty.width)?;
    ctx.expect_width(e, out, ty.width, "the pattern")
}

/// The number of 1 bits of `a` as an unsigned signal: a balanced adder tree, `w - 1` adders.
fn count_ones(ctx: &mut ExprCtx<'_>, a: SigId, w: u32) -> R<SigId> {
    let mut level: Vec<(SigId, u32)> = Vec::new();
    for k in 0..w {
        let bit = if w == 1 {
            a
        } else {
            ctx.emit(Op::Slice { lo: k, width: 1 }, &[a], 1)?
        };
        level.push((bit, 1));
    }
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        for pair in level.chunks(2) {
            if let [(x, wx), (y, wy)] = pair {
                let wn = (*wx).max(*wy) + 1;
                let xe = ctx.resize(*x, wn, false)?;
                let ye = ctx.resize(*y, wn, false)?;
                next.push((ctx.emit(Op::Add, &[xe, ye], wn)?, wn));
            } else if let Some(p) = pair.first() {
                next.push(*p);
            }
        }
        level = next;
    }
    level
        .first()
        .map(|p| p.0)
        .ok_or_else(|| one(Diagnostic::new(EQV0139, "$countones of a vector of 0 bits")))
}

/// `$onehot0(a)` is `(a & (a - 1)) == 0`; `$onehot(a)` is that and `|a`. Any x bit of `a`
/// makes `a - 1` all x, so the result is x.
fn onehot(ctx: &mut ExprCtx<'_>, a: SigId, w: u32, strict: bool) -> R<SigId> {
    let one_c = ctx.constant_i(1, w)?;
    let dec = ctx.emit(Op::Sub, &[a, one_c], w)?;
    let both = ctx.emit(Op::And, &[a, dec], w)?;
    let zero = ctx.constant_i(0, w)?;
    let at_most = ctx.emit(Op::Eq, &[both, zero], 1)?;
    if !strict {
        return Ok(at_most);
    }
    let any = ctx.emit(Op::RedOr, &[a], 1)?;
    ctx.emit(Op::LogAnd, &[at_most, any], 1)
}

fn conversion(ctx: &mut ExprCtx<'_>, e: &Node) -> R<SigId> {
    let ast = ctx.ast;
    let operand = child(ast, e, "operand")?;
    if operand.kind == "Streaming" {
        return stream::map_conversion(ctx, e, operand);
    }
    if matches!(e.get("conversionKind"), Some(Value::Str(k)) if k == "BitstreamCast") {
        return Err(unsupported(
            e,
            "a bit-stream cast of a value that is no streaming concatenation",
        ));
    }
    let to = ctx.type_of(e)?;
    let from = ctx.type_of(operand)?;
    // A four-state value converted to a two-state type: unknown bits become 0 (6.11.2, p. 110).
    if from.four_state
        && !to.four_state
        && let Some(Value::Const(t)) = e.get("constant")
    {
        let bits = parse_int(t, to.target()).map_err(one)?;
        return ctx.constant(bits);
    }
    let kind = match e.get("conversionKind") {
        Some(Value::Str(k)) => {
            crate::check("ConversionKind", k).map_err(one)?;
            Some(k.as_str())
        }
        None => None,
        Some(_) => return Err(malformed(e, "conversionKind")),
    };
    let mut s = map_expr(ctx, operand)?;
    if from.four_state && !to.four_state {
        s = ctx.end_drive(s, e)?;
    }
    let out = if to.width > from.width {
        let signed = if from.signed == to.signed {
            from.signed
        } else {
            // The operand and the target differ in sign. A conversion that propagates a type
            // into an operand extends by the sign of the target (11.8.2, p. 303); an implicit
            // conversion or a cast extends by the sign of the operand (11.8.3, p. 303; 6.24.1,
            // p. 139). Without the kind the mapping does not guess.
            match kind {
                Some("Propagated") => to.signed,
                Some(_) => from.signed,
                None => {
                    return Err(one(Diagnostic::new(
                        EQV0118,
                        "a widening conversion changes the sign and has no `conversionKind`"
                            .to_owned(),
                    )
                    .with_payload(crate::ast::at_payload(e))));
                }
            }
        };
        ctx.resize(s, to.width, signed)?
    } else {
        ctx.resize(s, to.width, false)?
    };
    #[cfg(feature = "mutation-controls")]
    let out = {
        use sc_equiv_model::rules::Mutation;
        match ctx.rules.mutation() {
            Some(Mutation::ConversionReadsZero) if from.four_state && !to.four_state => {
                ctx.emit(Op::TwoState, &[out], to.width)?
            }
            Some(Mutation::ConversionMakesX) if !to.four_state => {
                let x = ctx.constant(Bits4::repeat(Bit4::X, to.width))?;
                ctx.emit(Op::Xor, &[out, x], to.width)?
            }
            _ => out,
        }
    };
    ctx.expect_width(e, out, to.width, "the converted value")
}

// ---- declared names ----

/// The piece of a declared name for the identifier `name`; the characters the name grammar
/// reserves are quoted with a backslash.
#[must_use]
pub fn name_piece(name: &str, selectors: Vec<Selector>) -> NamePiece {
    let mut prefix = String::new();
    for c in name.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            prefix.push('\\');
        }
        prefix.push(c);
    }
    NamePiece {
        prefix,
        selectors,
        written: None,
    }
}

impl ExprCtx<'_> {
    /// The id of the type of `holder`, through type aliases and type parameters.
    pub(crate) fn resolved_type(&self, holder: &Node, key: &str) -> R<NodeId> {
        let ast = self.ast;
        let mut cur = match holder.get(key) {
            Some(Value::Node(id)) => *id,
            Some(Value::Link(l)) => ast.target(l).map_err(one)?,
            _ => return Err(malformed(holder, key)),
        };
        for _ in 0..=MAX_TYPE_DEPTH {
            let t = ast.node(cur).map_err(one)?;
            // A type parameter names the type its instance gives it (6.20.3), as an alias does.
            let key = match t.kind.as_str() {
                "TypeAlias" => "target",
                "TypeParameter" => "type",
                _ => return Ok(cur),
            };
            cur = match t.get(key) {
                Some(Value::Node(id)) => *id,
                Some(Value::Link(l)) => ast.target(l).map_err(one)?,
                _ => return Err(malformed(t, key)),
            };
        }
        Err(too_deep("a type"))
    }

    /// The selectors of the declared name of the symbol `holder`, from its type: one range
    /// `[left:right]` for each packed dimension as declared (the first index names the most
    /// significant element), and `[width-1:0]` for a predefined integer, an enum, a packed
    /// struct or a packed union. A one-bit scalar has none. Their product is the width of the
    /// type (IEEE 1800-2023 7.4.1, p. 143).
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::type_of`].
    pub fn declared_selectors(&mut self, holder: &Node) -> R<Vec<Selector>> {
        self.selectors_from(holder, "type")
    }

    /// As [`ExprCtx::declared_selectors`], for the type that the member `key` of `holder`
    /// names.
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::type_of`].
    pub(crate) fn selectors_from(&mut self, holder: &Node, key: &'static str) -> R<Vec<Selector>> {
        let ast = self.ast;
        let mut out = Vec::new();
        let mut key = key;
        let mut cur_holder = holder;
        for _ in 0..=MAX_TYPE_DEPTH {
            let id = self.resolved_type(cur_holder, key)?;
            let t = ast.node(id).map_err(one)?;
            match t.kind.as_str() {
                "PackedArrayType" | "FixedSizeUnpackedArrayType" => {
                    let (left, right) = match t.get("range") {
                        Some(Value::Str(s)) => {
                            parse_range(s).ok_or_else(|| malformed(t, "range"))?
                        }
                        _ => return Err(malformed(t, "range")),
                    };
                    out.push(Selector::Range {
                        msb: left,
                        lsb: right,
                    });
                    cur_holder = t;
                    key = "elementType";
                }
                "ScalarType" => return Ok(out),
                _ => {
                    let w = self.type_node(id, 0)?.width;
                    out.push(Selector::Range {
                        msb: i64::from(w) - 1,
                        lsb: 0,
                    });
                    return Ok(out);
                }
            }
        }
        Err(too_deep("a type"))
    }

    /// The declared name of the symbol `holder` with the pieces `path` (the last one is the
    /// symbol itself, without selectors).
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::declared_selectors`].
    pub fn decl_name(&mut self, holder: &Node, path: &[NamePiece]) -> R<DeclName> {
        let sel = self.declared_selectors(holder)?;
        let mut pieces = path.to_vec();
        if let Some(last) = pieces.last_mut() {
            last.selectors = sel;
        }
        Ok(DeclName::from_pieces(pieces))
    }

    /// The names of the bits of a register or latch `holder` (the items of a [`RegName`]): one
    /// item for each member of a packed struct, the first member holding the most significant
    /// bits, nested structs in turn; one item for any other type. `path` is as in
    /// [`ExprCtx::decl_name`].
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::declared_selectors`].
    pub fn reg_name(&mut self, holder: &Node, path: &[NamePiece]) -> R<RegName> {
        let mut out = Vec::new();
        let mut pieces = path.to_vec();
        self.collect_names(holder, &mut pieces, &mut out, (0, false))?;
        Ok(RegName(out))
    }

    /// As [`ExprCtx::reg_name`] for a variable that several registers hold parts of. The members of an
    /// unpacked struct have names here too; the first one holds the least significant bits.
    ///
    /// # Errors
    ///
    /// The errors of [`ExprCtx::declared_selectors`].
    pub(crate) fn part_names(&mut self, holder: &Node, path: &[NamePiece]) -> R<RegName> {
        let mut out = Vec::new();
        let mut pieces = path.to_vec();
        self.collect_names(holder, &mut pieces, &mut out, (0, true))?;
        Ok(RegName(out))
    }

    fn collect_names(
        &mut self,
        holder: &Node,
        pieces: &mut Vec<NamePiece>,
        out: &mut Vec<DeclName>,
        (depth, unpacked): (u32, bool),
    ) -> R<()> {
        if depth > MAX_TYPE_DEPTH {
            return Err(too_deep("a type"));
        }
        let ast = self.ast;
        let mut id = self.resolved_type(holder, "type")?;
        let mut t = ast.node(id).map_err(one)?;
        // An unpacked array of structs: the first element holds the most significant bits.
        let mut ranges = Vec::new();
        while unpacked && t.kind == "FixedSizeUnpackedArrayType" {
            let Some(Value::Str(s)) = t.get("range") else {
                return Err(malformed(t, "range"));
            };
            ranges.push(parse_range(s).ok_or_else(|| malformed(t, "range"))?);
            id = self.resolved_type(t, "elementType")?;
            t = ast.node(id).map_err(one)?;
        }
        if !ranges.is_empty()
            && matches!(t.kind.as_str(), "PackedStructType" | "UnpackedStructType")
        {
            let mut elements: Vec<Vec<Selector>> = vec![Vec::new()];
            for (left, right) in ranges {
                let n = left.abs_diff(right) + 1;
                if elements.len() as u64 * n > MAX_ELEMENT_NAMES {
                    return Err(not_representable("the names of a large array of structs"));
                }
                let step = if left <= right { 1 } else { -1 };
                let more = |of: &Vec<Selector>| {
                    let of = of.clone();
                    let at = std::iter::successors(Some(left), move |i| Some(i + step));
                    let at = at.take(usize::try_from(n).unwrap_or(0));
                    at.map(move |i| [of.as_slice(), &[Selector::Index(i)]].concat())
                };
                elements = elements.iter().flat_map(more).collect();
            }
            let Some(Value::List(items)) = t.get("members") else {
                return Err(malformed(t, "members"));
            };
            for of in elements {
                if let Some(last) = pieces.last_mut() {
                    last.selectors = of;
                }
                let is_unpacked = t.kind == "UnpackedStructType";
                self.collect_members((items, is_unpacked), pieces, out, (depth, unpacked))?;
            }
            if let Some(last) = pieces.last_mut() {
                last.selectors.clear();
            }
            return Ok(());
        }
        if t.kind == "UnpackedStructType" && !unpacked {
            // No rule names the bits of an unpacked struct held in a register.
            return Err(not_representable("a register of an unpacked struct type"));
        }
        if t.kind == "PackedStructType" || t.kind == "UnpackedStructType" {
            let Some(Value::List(items)) = t.get("members") else {
                return Err(malformed(t, "members"));
            };
            // An unpacked struct is no vector, so its variable has no range.
            let is_unpacked = t.kind == "UnpackedStructType";
            if let Some(last) = pieces.last_mut().filter(|_| is_unpacked) {
                last.selectors.clear();
            }
            return self.collect_members((items, is_unpacked), pieces, out, (depth, unpacked));
        }
        out.push(self.decl_name(holder, pieces)?);
        Ok(())
    }

    /// The names of the bits of the members `items` of a struct, those of the most significant bits first: the first
    /// member of a packed struct, and the last one of an unpacked one (its `bitOffset` is the highest).
    fn collect_members(
        &mut self,
        (items, last_first): (&[Value], bool),
        pieces: &mut Vec<NamePiece>,
        out: &mut Vec<DeclName>,
        (depth, unpacked): (u32, bool),
    ) -> R<()> {
        let ast = self.ast;
        let mut items: Vec<&Value> = items.iter().collect();
        if last_first {
            items.reverse();
        }
        for it in items {
            let Value::Node(fid) = it else { continue };
            let f = ast.node(*fid).map_err(one)?;
            if f.kind != "Field" {
                continue;
            }
            pieces.push(name_piece(&f.name, Vec::new()));
            self.collect_names(f, pieces, out, (depth + 1, unpacked))?;
            pieces.pop();
        }
        Ok(())
    }

    // ---- lvalues ----

    /// The parts of an lvalue, most significant first: an lvalue is a variable or net, a
    /// constant bit or part select of one, a member of a packed struct or union, or a
    /// concatenation of those (IEEE 1800-2023 10.3.2, 11.4.12).
    ///
    /// # Errors
    ///
    /// `EQV0101` for any other form (an index that is not constant, an unpacked array, a
    /// part outside the vector), `EQV0113` for a hierarchical name outside this body.
    pub fn lvalue_parts(&mut self, e: &Node) -> R<Vec<LvPart>> {
        if self.depth >= MAX_EXPR_DEPTH {
            return Err(too_deep("the lvalue"));
        }
        self.depth += 1;
        let r = self.lvalue_dispatch(e);
        self.depth -= 1;
        r
    }

    fn lvalue_single(&mut self, e: &Node) -> R<LvPart> {
        match self.lvalue_parts(e)?.as_slice() {
            [one_part] => Ok(*one_part),
            _ => Err(unsupported(e, "a select of a concatenation")),
        }
    }

    /// The lvalue `e` when it is an element or an indexed part of a vector chosen by an index
    /// that is not a constant: every placement the index can select, each with the 1-bit
    /// condition `index == value`. `None` if the index is a constant or `e` is another form.
    /// The vector may itself be an element that computed indices choose
    /// (`q[i][j].f[k +: 8]`): a placement is then one combination of the index values, with the
    /// `&` of the conditions (as in `ExprCtx::chain_places`).
    ///
    /// The condition is an `==` of the four-state index, so an index with an x bit has an x
    /// condition for every placement it can select (IEEE 1800-2023 11.4.5). A
    /// placement is listed for each index value whose window overlaps the vector; a partly
    /// outside window keeps its inside bits (11.5.1). Cost: one constant and one `==` for each
    /// index value, `O(vector bits)` nodes of `index width` bits, and one placement for each
    /// index value and each placement of the vector.
    ///
    /// # Errors
    ///
    /// `EQV0101` for a base that is not a chain of selects of one variable or a part width that is
    /// not a positive constant.
    pub fn dynamic_lvalue(&mut self, e: &Node) -> R<Option<DynLv>> {
        let ast = self.ast;
        if let Some(d) = self.part_of_chain(e)? {
            return Ok(Some(d));
        }
        if is_select_chain(ast, e)? {
            return self.select_chain(e);
        }
        let kind = match e.kind.as_str() {
            "ElementSelect" => None,
            "RangeSelect" => {
                let k = text(e, "selectionKind")?;
                if k == "Simple" {
                    return Ok(None);
                }
                Some(k == "IndexedUp")
            }
            _ => return Ok(None),
        };
        let value = child(ast, e, "value")?;
        let (selector, count_node) = match kind {
            None => (child(ast, e, "selector")?, None),
            Some(_) => (child(ast, e, "left")?, Some(child(ast, e, "right")?)),
        };
        if self.const_of(selector)?.is_some() {
            return Ok(None);
        }
        let vt = self.type_of(value)?;
        // The places of the vector, each with the condition of the indices that choose it.
        let (symbol, bases, base_four_state) = if let Some(chain) = self.chain_places(value)? {
            chain
        } else {
            let base = self.lvalue_single(value)?;
            (base.symbol, vec![(None, base.lo, base.width)], false)
        };
        let dim = vt.dim;
        let elem = i128::from(dim.elem);
        let n_elems = (i128::from(dim.left) - i128::from(dim.right)).abs() + 1;
        let count: i128 = match count_node {
            None => 1,
            Some(c) => {
                let c = self
                    .const_index(c, "the width of an assigned part")?
                    .filter(|c| *c >= 1)
                    .ok_or_else(|| unsupported(e, "a width that is not positive"))?;
                i128::from(c)
            }
        };
        let index = map_expr(self, selector)?;
        let ity = self.type_of(selector)?;
        let window = Window { dim, kind, count };
        let (d_lo, d_hi) = window.values();
        let mut placements = Vec::new();
        let mut d = d_lo;
        while d <= d_hi {
            let first = window.first(d);
            let (lo, hi) = (first.max(0), (first + count).min(n_elems));
            if lo < hi
                && let Some(bits) = index_const(d, ity.width, ity.signed)
            {
                let k = self.constant(bits)?;
                let hit = self.emit(Op::Eq, &[index, k], 1)?;
                let to_u32 = |x: i128| u32::try_from(x).map_err(|_| too_big("a select"));
                for (chosen, base_lo, _) in &bases {
                    let cond = match chosen {
                        Some(c) => self.emit(Op::And, &[*c, hit], 1)?,
                        None => hit,
                    };
                    placements.push(DynPlacement {
                        cond,
                        dest: base_lo + to_u32(lo * elem)?,
                        src: to_u32((lo - first) * elem)?,
                        width: to_u32((hi - lo) * elem)?,
                    });
                }
            }
            d += 1;
        }
        let width = u32::try_from(count * elem).map_err(|_| too_big("a part select"))?;
        Ok(Some(DynLv {
            symbol,
            width,
            placements,
            index_four_state: base_four_state || ity.four_state,
        }))
    }

    /// The write that the lvalue `e` stands for when a constant index of its selects lies outside
    /// the elements of what it selects from: a write of nothing (7.4.5, 11.5.1), whatever the
    /// other selects say. Only an index that reads a known variable of a loop counts; any
    /// other constant index outside the variable stays refused. `None` for every other lvalue.
    /// Cost: one fold for each select.
    pub(crate) fn write_of_nothing(&mut self, e: &Node) -> R<Option<DynLv>> {
        let ast = self.ast;
        let mut outside = false;
        let mut n = e;
        loop {
            match n.kind.as_str() {
                "ElementSelect" => {
                    let (value, selector) = (child(ast, n, "value")?, child(ast, n, "selector")?);
                    if self.reads_only_knowns(selector)
                        && let Some(bits) = self.const_of(selector)?
                        && let Some(i) = to_i64(&bits, self.type_of(selector)?.signed)
                    {
                        outside |= !self.type_of(value)?.dim.contains(i128::from(i));
                    }
                    n = value;
                }
                "RangeSelect" | "MemberAccess" => n = child(ast, n, "value")?,
                _ => break,
            }
        }
        if !outside {
            return Ok(None);
        }
        let Some(Value::Link(l)) = n.get("symbol") else {
            return Ok(None);
        };
        Ok(Some(DynLv {
            symbol: ast.target(l).map_err(one)?,
            width: self.type_of(e)?.width,
            placements: Vec::new(),
            index_four_state: false,
        }))
    }

    /// The lvalue `e` when it is a chain of element selects and members of packed structs over
    /// one variable (`a[i][j].f`) and at least one index is not a constant, else `None`.
    ///
    /// Every select places its element at the position of the index value; the placements of a
    /// chain are the products of the placements of its selects, each with the condition that
    /// all its indices have those values (the `&` of the `index == value` conditions, so an
    /// index with an x bit gives an x condition, 11.4.5). An index value outside its array writes
    /// nothing (11.5.1). Cost: one placement, one `==` and one `&` for each combination of index
    /// values: `O(product of the array lengths)`.
    ///
    /// # Errors
    ///
    /// `EQV0101` for a base that is not one static variable, a member that is not a field of a
    /// packed struct, a constant index outside its array, or a range select inside the chain
    /// (one on top of it is [`ExprCtx::part_of_chain`]).
    fn select_chain(&mut self, e: &Node) -> R<Option<DynLv>> {
        let Some((symbol, places, four_state)) = self.chain_places(e)? else {
            return Ok(None);
        };
        let Some(width) = places.first().map(|p| p.2) else {
            return Err(unsupported(e, "an lvalue that no index value can place"));
        };
        let mut placements = Vec::with_capacity(places.len());
        for (cond, lo, w) in places {
            let Some(cond) = cond else {
                return Err(unsupported(e, "an lvalue with no run-time index"));
            };
            placements.push(DynPlacement {
                cond,
                dest: lo,
                src: 0,
                width: w,
            });
        }
        Ok(Some(DynLv {
            symbol,
            width,
            placements,
            index_four_state: four_state,
        }))
    }

    /// The lvalue `e` when it is a part select with constant bounds (`[a:b]`, `[i+:w]`,
    /// `[i-:w]` with `i` a constant) of an element that a chain places through a computed index
    /// (`mem[addr][7:4]`), else `None`.
    ///
    /// Each placement of the chain writes the window of the select inside its element, with the
    /// declared range of the element type. A window partly outside the element writes only the
    /// bits inside it, and one wholly outside writes nothing (IEEE 1800-2023 11.5.1, p. 296); an
    /// element index outside the array has no placement, so it writes nothing (7.4.5, p. 156).
    /// Cost: one placement for each placement of the chain.
    ///
    /// # Errors
    ///
    /// The errors of `ExprCtx::chain_places`, `EQV0101` for a bound that is x or z or a width
    /// that is not positive. A bound that is not a constant gives `None`; the static rule refuses
    /// it.
    fn part_of_chain(&mut self, e: &Node) -> R<Option<DynLv>> {
        let ast = self.ast;
        if e.kind != "RangeSelect" {
            return Ok(None);
        }
        let value = child(ast, e, "value")?;
        if !matches!(value.kind.as_str(), "ElementSelect" | "MemberAccess") {
            return Ok(None);
        }
        let (ln, rn) = (child(ast, e, "left")?, child(ast, e, "right")?);
        if self.const_of(ln)?.is_none() || self.const_of(rn)?.is_none() {
            return Ok(None);
        }
        let Some((symbol, places, four_state)) = self.chain_places(value)? else {
            return Ok(None);
        };
        let dim = self.type_of(value)?.dim;
        let elem = i128::from(dim.elem);
        let bound = |me: &mut Self, n: &Node| -> R<i64> {
            me.const_index(n, "the bound of an assigned part")?
                .ok_or_else(|| unsupported(e, "a bound that is x or z"))
        };
        // The window in elements of the element type: its lowest position and its length.
        let (first, n) = if text(e, "selectionKind")? == "Simple" {
            let (a, b) = (bound(self, ln)?, bound(self, rn)?);
            let (pa, pb) = (dim.position(i128::from(a)), dim.position(i128::from(b)));
            (pa.min(pb), (pa - pb).abs() + 1)
        } else {
            let count = i128::from(bound(self, rn)?);
            if count < 1 {
                return Err(unsupported(e, "a width that is not positive"));
            }
            let i = i128::from(bound(self, ln)?);
            let up = text(e, "selectionKind")? == "IndexedUp";
            let (ascending, right) = (!dim.descending(), i128::from(dim.right));
            let c = match (ascending, up) {
                (false, true) => -right,
                (false, false) => -right - count + 1,
                (true, true) => right - count + 1,
                (true, false) => right,
            };
            (if ascending { c - i } else { c + i }, count)
        };
        let (wlo, ww) = (first * elem, n * elem);
        let width = u32::try_from(ww).map_err(|_| too_big("a part select"))?;
        let to_u32 = |x: i128| u32::try_from(x).map_err(|_| too_big("a select"));
        let mut placements = Vec::with_capacity(places.len());
        for (cond, lo, w) in places {
            let Some(cond) = cond else {
                return Err(unsupported(e, "an lvalue with no run-time index"));
            };
            // The bits of the window inside the element `[0, w)`.
            let (a, b) = (wlo.max(0), (wlo + ww).min(i128::from(w)));
            if a < b {
                placements.push(DynPlacement {
                    cond,
                    dest: lo + to_u32(a)?,
                    src: to_u32(a - wlo)?,
                    width: to_u32(b - a)?,
                });
            }
        }
        Ok(Some(DynLv {
            symbol,
            width,
            placements,
            index_four_state: four_state,
        }))
    }

    /// The placements `(condition, lowest bit, width)` of the chain `e` in its variable, and
    /// whether a four-state index takes part. `None` when no index of the chain is dynamic.
    #[allow(clippy::type_complexity, reason = "the private result of one walk")]
    fn chain_places(
        &mut self,
        e: &Node,
    ) -> R<Option<(NodeId, Vec<(Option<SigId>, u32, u32)>, bool)>> {
        let ast = self.ast;
        match e.kind.as_str() {
            "MemberAccess" => {
                let Some(Value::Link(l)) = e.get("member") else {
                    return Err(malformed(e, "member"));
                };
                let field = ast.node(ast.target(l).map_err(one)?).map_err(one)?;
                if field.kind != "Field" {
                    return Err(unsupported(
                        e,
                        "a member that is not a field of a packed struct or union",
                    ));
                }
                let lo = match field.get("bitOffset") {
                    Some(Value::Num(n)) => n
                        .parse::<u32>()
                        .map_err(|_| malformed(field, "bitOffset"))?,
                    _ => return Err(malformed(field, "bitOffset")),
                };
                let width = self.type_of(field)?.width;
                let Some((sym, places, fs)) = self.chain_places(child(ast, e, "value")?)? else {
                    return Ok(None);
                };
                let mut out = Vec::with_capacity(places.len());
                for (c, base, w) in places {
                    if lo + width > w {
                        return Err(unsupported(e, "a write outside the vector"));
                    }
                    out.push((c, base + lo, width));
                }
                Ok(Some((sym, out, fs)))
            }
            "ElementSelect" => {
                let value = child(ast, e, "value")?;
                let selector = child(ast, e, "selector")?;
                let dim = self.type_of(value)?.dim;
                let elem = dim.elem;
                let base = match self.chain_places(value)? {
                    Some(b) => Some(b),
                    None if self.const_of(selector)?.is_none() => {
                        let p = self.lvalue_single(value)?;
                        Some((p.symbol, vec![(None, p.lo, p.width)], false))
                    }
                    None => None,
                };
                let Some((sym, places, fs)) = base else {
                    return Ok(None);
                };
                let mut out = Vec::new();
                if let Some(bits) = self.const_of(selector)? {
                    let signed = self.type_of(selector)?.signed;
                    let Some(i) = to_i64(&bits, signed) else {
                        return Err(unsupported(e, "an index that is x or z"));
                    };
                    if !dim.contains(i128::from(i)) {
                        return Err(unsupported(e, "a write outside the vector"));
                    }
                    let off = u32::try_from(dim.position(i128::from(i)))
                        .map_err(|_| too_big("a select"))?
                        * elem;
                    for (c, lo, _) in places {
                        out.push((c, lo + off, elem));
                    }
                    return Ok(Some((sym, out, fs)));
                }
                let index = map_expr(self, selector)?;
                let ity = self.type_of(selector)?;
                let (lo_d, hi_d) = (
                    i128::from(dim.left.min(dim.right)),
                    i128::from(dim.left.max(dim.right)),
                );
                let mut d = lo_d;
                while d <= hi_d {
                    if let Some(bits) = index_const(d, ity.width, ity.signed) {
                        let k = self.constant(bits)?;
                        let hit = self.emit(Op::Eq, &[index, k], 1)?;
                        let off =
                            u32::try_from(dim.position(d)).map_err(|_| too_big("a select"))? * elem;
                        for (c, lo, _) in &places {
                            let cond = match c {
                                Some(c) => self.emit(Op::And, &[*c, hit], 1)?,
                                None => hit,
                            };
                            out.push((Some(cond), lo + off, elem));
                        }
                    }
                    d += 1;
                }
                Ok(Some((sym, out, fs || ity.four_state)))
            }
            _ => Ok(None),
        }
    }

    #[allow(clippy::too_many_lines, reason = "one case for each lvalue form")]
    fn lvalue_dispatch(&mut self, e: &Node) -> R<Vec<LvPart>> {
        let ast = self.ast;
        let part = |symbol: NodeId, lo: i128, width: u128, of: &LvPart| -> R<Vec<LvPart>> {
            let in_range =
                lo >= 0 && u128::try_from(lo).is_ok_and(|l| l + width <= u128::from(of.width));
            if !in_range {
                return Err(unsupported(e, "a write outside the vector"));
            }
            let lo = u32::try_from(lo).map_err(|_| too_big("a select"))?;
            let width = u32::try_from(width).map_err(|_| too_big("a select"))?;
            Ok(vec![LvPart {
                symbol,
                lo: of.lo + lo,
                width,
            }])
        };
        match e.kind.as_str() {
            "NamedValue" | "HierarchicalValue" => {
                let _ = self.type_of(e)?;
                let Some(Value::Link(l)) = e.get("symbol") else {
                    return Err(malformed(e, "symbol"));
                };
                let symbol = ast.target(l).map_err(one)?;
                if let Some((name, width)) = self.wire_syms.get(&symbol) {
                    if !self.wire_mode {
                        return Err(wire_in_logic(e, name));
                    }
                    return Ok(vec![LvPart {
                        symbol,
                        lo: 0,
                        width: *width,
                    }]);
                }
                // The signal of the variable, also while the loop rules know its value.
                let s = if let Some(s) = self.symbols.get(&symbol) {
                    *s
                } else {
                    let Named::Sig(s) = self.named(e)? else {
                        return Err(unsupported(e, "a constant as an lvalue"));
                    };
                    s
                };
                Ok(vec![LvPart {
                    symbol,
                    lo: 0,
                    width: self.width(s),
                }])
            }
            "ElementSelect" => {
                let value = child(ast, e, "value")?;
                let selector = child(ast, e, "selector")?;
                let vt = self.type_of(value)?;
                let base = self.lvalue_single(value)?;
                let dim = vt.dim;
                let Some(i) = self.const_index(selector, "the index of an assigned element")?
                else {
                    return Err(unsupported(e, "an index that is x or z"));
                };
                if !dim.contains(i128::from(i)) {
                    return Err(unsupported(e, "a write outside the vector"));
                }
                part(
                    base.symbol,
                    dim.position(i128::from(i)) * i128::from(dim.elem),
                    u128::from(dim.elem),
                    &base,
                )
            }
            "RangeSelect" => {
                let kind = text(e, "selectionKind")?;
                let value = child(ast, e, "value")?;
                let (ln, rn) = (child(ast, e, "left")?, child(ast, e, "right")?);
                let vt = self.type_of(value)?;
                let base = self.lvalue_single(value)?;
                let dim = vt.dim;
                let elem = i128::from(dim.elem);
                let bound = |me: &mut Self, n: &Node| -> R<i64> {
                    me.const_index(n, "the bound of an assigned part")?
                        .ok_or_else(|| unsupported(e, "a bound that is x or z"))
                };
                if kind == "Simple" {
                    let (a, b) = (bound(self, ln)?, bound(self, rn)?);
                    let (pa, pb) = (dim.position(i128::from(a)), dim.position(i128::from(b)));
                    let n = (pa - pb).unsigned_abs() + 1;
                    part(
                        base.symbol,
                        pa.min(pb) * elem,
                        n * elem.unsigned_abs(),
                        &base,
                    )
                } else {
                    let count = u128::try_from(bound(self, rn)?)
                        .ok()
                        .filter(|c| *c >= 1)
                        .ok_or_else(|| unsupported(e, "a width that is not positive"))?;
                    let i = bound(self, ln)?;
                    let up = kind == "IndexedUp";
                    let (ascending, w128, right) = (
                        !dim.descending(),
                        i128::try_from(count).map_err(|_| too_big("a part select"))?,
                        i128::from(dim.right),
                    );
                    let c = match (ascending, up) {
                        (false, true) => -right,
                        (false, false) => -right - w128 + 1,
                        (true, true) => right - w128 + 1,
                        (true, false) => right,
                    };
                    let first = if ascending {
                        c - i128::from(i)
                    } else {
                        c + i128::from(i)
                    };
                    part(
                        base.symbol,
                        first * elem,
                        count * elem.unsigned_abs(),
                        &base,
                    )
                }
            }
            "MemberAccess" => {
                let Some(Value::Link(l)) = e.get("member") else {
                    return Err(malformed(e, "member"));
                };
                let field = ast.node(ast.target(l).map_err(one)?).map_err(one)?;
                if field.kind != "Field" {
                    return Err(unsupported(
                        e,
                        "a member that is not a field of a packed struct or union",
                    ));
                }
                let lo = match field.get("bitOffset") {
                    Some(Value::Num(n)) => n
                        .parse::<u32>()
                        .map_err(|_| malformed(field, "bitOffset"))?,
                    _ => return Err(malformed(field, "bitOffset")),
                };
                let ft = self.type_of(field)?;
                let base = self.lvalue_single(child(ast, e, "value")?)?;
                part(base.symbol, i128::from(lo), u128::from(ft.width), &base)
            }
            "Concatenation" => {
                let mut out = Vec::new();
                for op in list_of(ast, e, "operands")? {
                    out.extend(self.lvalue_parts(op)?);
                }
                Ok(out)
            }
            _ => Err(unsupported(e, "an lvalue form the mapping does not read")),
        }
    }
}

/// Whether `e` is a member of a packed struct, or an element select of an element select or a
/// member: the forms [`ExprCtx::select_chain`] places.
fn is_select_chain(ast: &Ast, e: &Node) -> R<bool> {
    Ok(e.kind == "MemberAccess"
        || (e.kind == "ElementSelect"
            && matches!(
                child(ast, e, "value")?.kind.as_str(),
                "ElementSelect" | "MemberAccess"
            )))
}

/// One part of an lvalue: the bits `[lo, lo + width)` of the symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LvPart {
    /// The node of the variable or net.
    pub symbol: NodeId,
    /// The lowest bit written.
    pub lo: u32,
    /// The number of bits written.
    pub width: u32,
}

/// One way a run-time index can place a write: when `cond` is true, the bits
/// `[src, src + width)` of the value go to the bits `[dest, dest + width)` of the symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DynPlacement {
    /// The 1-bit condition `index == value`; x when the index may be this value.
    pub cond: SigId,
    /// The lowest bit written in the symbol.
    pub dest: u32,
    /// The lowest bit of the value that is written there.
    pub src: u32,
    /// The number of bits.
    pub width: u32,
}

/// An lvalue that a run-time index places: the symbol, the width of the value assigned, and every
/// placement the index can select. An index value outside every placement writes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DynLv {
    /// The node of the variable.
    pub symbol: NodeId,
    /// The number of bits of the value assigned.
    pub width: u32,
    /// The placements, in order of the index value.
    pub placements: Vec<DynPlacement>,
    /// Whether the index has a four-state type (a two-state index is never x).
    pub index_four_state: bool,
}

/// The constant of `width` bits for the index value `d`, if the index type can hold it.
pub(crate) fn index_const(d: i128, width: u32, signed: bool) -> Option<Bits4> {
    let fits = if signed {
        width >= 127 || (-(1i128 << (width - 1))..(1i128 << (width - 1))).contains(&d)
    } else {
        d >= 0 && (width >= 127 || d < (1i128 << width))
    };
    fits.then(|| {
        Bits4::new(
            (0..width)
                .map(|i| {
                    if d >> i.min(127) & 1 == 1 {
                        Bit4::One
                    } else {
                        Bit4::Zero
                    }
                })
                .collect(),
        )
    })
}
