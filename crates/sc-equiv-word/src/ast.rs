//! The typed view of the Word IR text form: a tree of the lines of the text, with the names of
//! the page. The tree keeps everything that the canonical text holds, so that `print` can write
//! it back.

/// A byte range of the text, start inclusive and end exclusive.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    /// First byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// A value name, without the `%`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Val {
    /// The characters after the `%`.
    pub name: String,
    /// The place of the token, `%` included.
    pub span: Span,
}

/// A type `iN`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ty {
    /// The width `N`, from 1 to 2^24.
    pub width: u32,
    /// The place of the token.
    pub span: Span,
}

/// A `dp_region` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Region {
    /// The number after the `#`.
    pub id: u32,
    /// The decoded name.
    pub name: String,
    /// The place of the line, without its line end.
    pub span: Span,
}

/// A region tag of a line, `#k`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegionRef {
    /// The number after the `#`.
    pub id: u32,
    /// The place of the token.
    pub span: Span,
}

/// The `loc` clause of a line: a byte range of a source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loc {
    /// The decoded file name.
    pub file: String,
    /// First byte of the range.
    pub start: u32,
    /// Second number of the range.
    pub end: u32,
    /// The place of the clause.
    pub span: Span,
}

/// `module` or `library`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleKind {
    /// A module with a body.
    Module,
    /// A library cell: ports only.
    Library,
}

/// Ops with a list of operands: `add and or xor concat sub mul divu divs modu mods shl shru shrs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOp {
    /// `add`
    Add,
    /// `and`
    And,
    /// `or`
    Or,
    /// `xor`
    Xor,
    /// `concat`
    Concat,
    /// `sub`
    Sub,
    /// `mul`
    Mul,
    /// `divu`
    Divu,
    /// `divs`
    Divs,
    /// `modu`
    Modu,
    /// `mods`
    Mods,
    /// `shl`
    Shl,
    /// `shru`
    Shru,
    /// `shrs`
    Shrs,
}

impl ListOp {
    /// Every list op.
    pub const ALL: [ListOp; 14] = [
        ListOp::Add,
        ListOp::And,
        ListOp::Or,
        ListOp::Xor,
        ListOp::Concat,
        ListOp::Sub,
        ListOp::Mul,
        ListOp::Divu,
        ListOp::Divs,
        ListOp::Modu,
        ListOp::Mods,
        ListOp::Shl,
        ListOp::Shru,
        ListOp::Shrs,
    ];

    /// The name of the op on the page.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ListOp::Add => "add",
            ListOp::And => "and",
            ListOp::Or => "or",
            ListOp::Xor => "xor",
            ListOp::Concat => "concat",
            ListOp::Sub => "sub",
            ListOp::Mul => "mul",
            ListOp::Divu => "divu",
            ListOp::Divs => "divs",
            ListOp::Modu => "modu",
            ListOp::Mods => "mods",
            ListOp::Shl => "shl",
            ListOp::Shru => "shru",
            ListOp::Shrs => "shrs",
        }
    }

    /// True for the ops that take 2 or more operands; the others take exactly 2.
    #[must_use]
    pub fn is_variadic(self) -> bool {
        matches!(
            self,
            ListOp::Add | ListOp::And | ListOp::Or | ListOp::Xor | ListOp::Concat
        )
    }
}

/// Ops with one operand and no attribute: `neg not and_r or_r xor_r zext sext`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnaryOp {
    /// `neg`
    Neg,
    /// `not`
    Not,
    /// `and_r`
    AndR,
    /// `or_r`
    OrR,
    /// `xor_r`
    XorR,
    /// `zext`
    Zext,
    /// `sext`
    Sext,
}

impl UnaryOp {
    /// Every unary op.
    pub const ALL: [UnaryOp; 7] = [
        UnaryOp::Neg,
        UnaryOp::Not,
        UnaryOp::AndR,
        UnaryOp::OrR,
        UnaryOp::XorR,
        UnaryOp::Zext,
        UnaryOp::Sext,
    ];

    /// The name of the op on the page.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            UnaryOp::Neg => "neg",
            UnaryOp::Not => "not",
            UnaryOp::AndR => "and_r",
            UnaryOp::OrR => "or_r",
            UnaryOp::XorR => "xor_r",
            UnaryOp::Zext => "zext",
            UnaryOp::Sext => "sext",
        }
    }
}

/// The predicate of an `icmp`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pred {
    /// `eq`
    Eq,
    /// `ne`
    Ne,
    /// `ult`
    Ult,
    /// `ule`
    Ule,
    /// `ugt`
    Ugt,
    /// `uge`
    Uge,
    /// `slt`
    Slt,
    /// `sle`
    Sle,
    /// `sgt`
    Sgt,
    /// `sge`
    Sge,
}

impl Pred {
    /// Every predicate.
    pub const ALL: [Pred; 10] = [
        Pred::Eq,
        Pred::Ne,
        Pred::Ult,
        Pred::Ule,
        Pred::Ugt,
        Pred::Uge,
        Pred::Slt,
        Pred::Sle,
        Pred::Sgt,
        Pred::Sge,
    ];

    /// The name of the predicate on the page.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Pred::Eq => "eq",
            Pred::Ne => "ne",
            Pred::Ult => "ult",
            Pred::Ule => "ule",
            Pred::Ugt => "ugt",
            Pred::Uge => "uge",
            Pred::Slt => "slt",
            Pred::Sle => "sle",
            Pred::Sgt => "sgt",
            Pred::Sge => "sge",
        }
    }
}

/// The kind of reset of a `reg`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResetKind {
    /// `rst sync`
    Sync,
    /// `rst async`
    Async,
}

/// The reset of a `reg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reset {
    /// Synchronous or asynchronous.
    pub kind: ResetKind,
    /// The reset signal.
    pub signal: Val,
    /// The reset value.
    pub value: Val,
}

/// The op of a line, by the names of the page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `input "name"`
    Input {
        /// The decoded port name.
        name: String,
    },
    /// `output "name" %v`, the form in a `module`.
    Output {
        /// The decoded port name.
        name: String,
        /// The driver.
        value: Val,
    },
    /// `%v = output "name" %i, ...`, the form in a `library`.
    OutputLib {
        /// The decoded port name.
        name: String,
        /// The inputs the port depends on.
        deps: Vec<Val>,
    },
    /// `const 0xH`
    Const {
        /// The lower-case hex digits after `0x`, without a leading zero.
        hex: String,
    },
    /// `dontcare`
    Dontcare,
    /// An op with a list of operands.
    List {
        /// Which op.
        op: ListOp,
        /// The operands.
        args: Vec<Val>,
    },
    /// An op with one operand.
    Unary {
        /// Which op.
        op: UnaryOp,
        /// The operand.
        arg: Val,
    },
    /// `icmp pred a, b`
    Icmp {
        /// The predicate.
        pred: Pred,
        /// The left operand.
        a: Val,
        /// The right operand.
        b: Val,
    },
    /// `slice a, L`
    Slice {
        /// The operand.
        arg: Val,
        /// The lowest bit.
        lo: u32,
    },
    /// `replicate a, N`
    Replicate {
        /// The operand.
        arg: Val,
        /// The number of copies.
        count: u32,
    },
    /// `mux s, t, f`
    Mux {
        /// The select.
        sel: Val,
        /// The value for a select of 1.
        t: Val,
        /// The value for a select of 0.
        f: Val,
    },
    /// `onehot_mux s, d0, d1, ...`
    OnehotMux {
        /// The select followed by the data values.
        args: Vec<Val>,
    },
    /// `tristate e, d`
    Tristate {
        /// The enable.
        en: Val,
        /// The data.
        data: Val,
    },
    /// `reg "name" clk, d [en e] [rst sync|async r, rv]`
    Reg {
        /// The decoded name of the register.
        name: String,
        /// The clock.
        clk: Val,
        /// The data.
        d: Val,
        /// The enable.
        en: Option<Val>,
        /// The reset.
        rst: Option<Reset>,
    },
    /// `latch "name" en, d`
    Latch {
        /// The decoded name.
        name: String,
        /// The enable.
        en: Val,
        /// The data.
        d: Val,
    },
    /// `clock_gate "name" clk, en, te`
    ClockGate {
        /// The decoded name.
        name: String,
        /// The clock.
        clk: Val,
        /// The enable.
        en: Val,
        /// The test enable.
        te: Val,
    },
    /// `inst "callee" "name" (args)`
    Inst {
        /// The name of the callee module.
        callee: String,
        /// The place of the callee string.
        callee_span: Span,
        /// The decoded instance name.
        name: String,
        /// The arguments.
        args: Vec<Val>,
    },
}

impl Op {
    /// The name of the op on the page (`icmp` for every predicate).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Op::Input { .. } => "input",
            Op::Output { .. } | Op::OutputLib { .. } => "output",
            Op::Const { .. } => "const",
            Op::Dontcare => "dontcare",
            Op::List { op, .. } => op.name(),
            Op::Unary { op, .. } => op.name(),
            Op::Icmp { .. } => "icmp",
            Op::Slice { .. } => "slice",
            Op::Replicate { .. } => "replicate",
            Op::Mux { .. } => "mux",
            Op::OnehotMux { .. } => "onehot_mux",
            Op::Tristate { .. } => "tristate",
            Op::Reg { .. } => "reg",
            Op::Latch { .. } => "latch",
            Op::ClockGate { .. } => "clock_gate",
            Op::Inst { .. } => "inst",
        }
    }
}

/// One line of a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The results, in order.
    pub results: Vec<Val>,
    /// The op.
    pub op: Op,
    /// The types of the results, in order.
    pub types: Vec<Ty>,
    /// The region tag.
    pub region: Option<RegionRef>,
    /// The source location.
    pub loc: Option<Loc>,
    /// The place of the line, without its line end.
    pub span: Span,
}

/// A `module` or `library` block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// Module or library.
    pub kind: ModuleKind,
    /// The decoded name.
    pub name: String,
    /// The place of the name string.
    pub name_span: Span,
    /// The lines of the block.
    pub lines: Vec<Line>,
}

/// A parsed text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WordText {
    /// The version of the header, always 1.
    pub version: u32,
    /// The `dp_region` lines, in order.
    pub regions: Vec<Region>,
    /// The modules and libraries, in order.
    pub modules: Vec<Module>,
}
