//! The equivalence model IR.
//!
//! A [`Model`] keeps its hierarchy until the miter. A [`Module`] is a table of signals
//! ([`Sig`]) with width, and the things that drive them: input ports, combinational [`Node`]s,
//! registers, latches, clock gates and instances. Every signal has exactly one driver and a
//! value in every step; [`crate::verify::verify`] checks it.
//!
//! The semantics of the ops are IEEE 1800 four-state semantics in the dual encoding (a value
//! rail and an x rail per bit); the blasters give the rules, this file only names the ops.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

pub use crate::name::{DeclName, NameError, NamePiece, RegName, Selector};
use craft_api::diag::Code;
use craft_core::hier_name::{Form, HierPath, SegError, seg};

/// A module of a model, by position in [`Model::modules`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct ModuleId(pub u32);

/// A signal of a module, by position in [`Module::sigs`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct SigId(pub u32);

impl SigId {
    /// The position as an index.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl ModuleId {
    /// The position as an index.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// One bit of a constant: 0, 1, x or z.
///
/// The model has two rails and no z rail (IEEE 1364.1-2002 5.5, with the operator semantics of
/// IEEE 1800-2023): a run-time value is 0, 1 or x. A constant keeps its z so that the
/// consumers can tell the three uses apart:
///
/// - x as a primary on the right side of an assignment is a don't care: the gold side reads it
///   as x, the implementation side as a free value;
/// - x, z or `?` in a `casez`, `casex` or `case inside` label, or in the constant right operand
///   of `==?` and `!=?`, is a wildcard: the mapper records it in the mask of the op
///   ([`Op::Select`], [`Op::WildEq`]) and the label or pattern bit is never read as a value;
/// - z as a primary on the right side of an assignment infers a three-state driver: the mapper
///   builds an [`Op::Tristate`], and a z constant that reaches any other logic is refused
///   (`blast::comb`, code `EQV0311`).
///
/// A constant x or z in a label bit that no wildcard covers is refused as well (`EQV0311`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Bit4 {
    /// 0.
    Zero,
    /// 1.
    One,
    /// Unknown.
    X,
    /// High impedance.
    Z,
}

impl Bit4 {
    /// The character of the bit in a binary literal: `0`, `1`, `x` or `z`.
    #[must_use]
    pub fn to_char(self) -> char {
        match self {
            Bit4::Zero => '0',
            Bit4::One => '1',
            Bit4::X => 'x',
            Bit4::Z => 'z',
        }
    }
}

/// A four-state constant. Bit 0 is the least significant bit.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Bits4(Vec<Bit4>);

impl Bits4 {
    /// A constant from its bits, bit 0 first.
    #[must_use]
    pub fn new(bits: Vec<Bit4>) -> Bits4 {
        Bits4(bits)
    }

    /// `width` copies of `bit`.
    #[must_use]
    pub fn repeat(bit: Bit4, width: u32) -> Bits4 {
        Bits4(vec![bit; width as usize])
    }

    /// The low `width` bits of `value`, zero extended past bit 63.
    #[must_use]
    pub fn from_u64(width: u32, value: u64) -> Bits4 {
        Bits4(
            (0..width)
                .map(|i| {
                    if i < 64 && value >> i & 1 == 1 {
                        Bit4::One
                    } else {
                        Bit4::Zero
                    }
                })
                .collect(),
        )
    }

    /// The number of bits.
    #[must_use]
    pub fn width(&self) -> u32 {
        u32::try_from(self.0.len()).unwrap_or(u32::MAX)
    }

    /// The bits, bit 0 first.
    #[must_use]
    pub fn bits(&self) -> &[Bit4] {
        &self.0
    }

    /// Whether no bit is x or z.
    #[must_use]
    pub fn is_two_valued(&self) -> bool {
        self.0.iter().all(|b| matches!(b, Bit4::Zero | Bit4::One))
    }
}

impl fmt::Display for Bits4 {
    /// `<width>'b` and the bits, most significant first.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}'b", self.0.len())?;
        self.0
            .iter()
            .rev()
            .try_for_each(|b| write!(f, "{}", b.to_char()))
    }
}

/// Direction of a port or an instance connection.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Dir {
    /// Into the module.
    In,
    /// Out of the module.
    Out,
}

/// The active clock edge of a register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Edge {
    /// Rising.
    Pos,
    /// Falling.
    Neg,
}

/// The active level of a reset or a latch enable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    /// Active while 1.
    High,
    /// Active while 0.
    Low,
}

/// How a dynamic slice counts from its index operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Base {
    /// `v[i +: width]`: the index names the lowest bit read.
    Up,
    /// `v[i -: width]`: the index names the highest bit read.
    Down,
}

/// The source form of a mux. The form only selects the mutation hook of the rules; every form
/// uses the same merge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SelectForm {
    /// `c ? a : b`.
    Cond,
    /// `if (c) a else b`.
    If,
    /// A `case` statement.
    Case,
    /// A `unique` selection.
    Unique,
    /// A `priority` selection.
    Priority,
}

/// An operation of a combinational node.
///
/// Operand order of [`Node::args`] is given per op. Widths are checked by
/// [`crate::verify::verify`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Op {
    /// A constant (no operands).
    Const(Bits4),
    /// Bitwise not (1 operand).
    Not,
    /// Bitwise and (2 operands of equal width).
    And,
    /// Bitwise or (2 operands of equal width).
    Or,
    /// Bitwise xor (2 operands of equal width).
    Xor,
    /// Bitwise xnor (2 operands of equal width).
    Xnor,
    /// Reduction and (1 operand, 1 bit result).
    RedAnd,
    /// Reduction or (1 operand, 1 bit result).
    RedOr,
    /// Reduction xor (1 operand, 1 bit result).
    RedXor,
    /// Reduction nand (1 operand, 1 bit result).
    RedNand,
    /// Reduction nor (1 operand, 1 bit result).
    RedNor,
    /// Reduction xnor (1 operand, 1 bit result).
    RedXnor,
    /// Conversion to a two-state value (1 operand): every x or z bit reads 0, the other bits are
    /// kept, and no bit of the result is x (IEEE 1800-2023 6.11.2, p. 110; the select of a
    /// two-state value with an index that is x reads 0, 11.5.1, p. 295). In `Encoding::Two`
    /// the operand has no x, so it is the identity.
    TwoState,
    /// Logical not (1 operand of any width, 1 bit result).
    LogNot,
    /// Logical and (2 operands of any width, 1 bit result).
    LogAnd,
    /// Logical or (2 operands of any width, 1 bit result).
    LogOr,
    /// Addition (2 operands of equal width).
    Add,
    /// Subtraction (2 operands of equal width).
    Sub,
    /// Negation (1 operand).
    Neg,
    /// Multiplication (2 operands of equal width, result of that width).
    Mul,
    /// Division (2 operands of equal width).
    Div {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Remainder (2 operands of equal width).
    Mod {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Less than (2 operands of equal width, 1 bit result).
    Lt {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Less or equal (2 operands of equal width, 1 bit result).
    Le {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Greater than (2 operands of equal width, 1 bit result).
    Gt {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Greater or equal (2 operands of equal width, 1 bit result).
    Ge {
        /// Whether the operands are signed.
        signed: bool,
    },
    /// Logical equality `==` (2 operands of equal width, 1 bit result).
    Eq,
    /// Logical inequality `!=`.
    Ne,
    /// Case equality `===`: the same as `==`, because a run-time value is never a real x.
    CaseEq,
    /// Case inequality `!==`: the same as `!=`.
    CaseNe,
    /// Wildcard equality `a ==? pattern` (1 operand). The right operand is a constant: its x
    /// and z bits are wildcards. A right operand that is not a constant is refused by the
    /// mapper.
    WildEq {
        /// The constant right operand, as wide as the operand.
        pattern: Bits4,
    },
    /// Wildcard inequality `!=?` (1 operand).
    WildNe {
        /// The constant right operand, as wide as the operand.
        pattern: Bits4,
    },
    /// Shift left (operands: value, amount; the amount has any width; result of the value width).
    Shl,
    /// Logical shift right (operands: value, amount).
    Shr,
    /// Arithmetic shift right (operands: value, amount).
    AShr,
    /// Concatenation (at least 1 operand; the first operand holds the most significant bits).
    Concat,
    /// Replication of the operand this many times.
    Repl(u32),
    /// A constant slice `lo +: width` of the operand.
    Slice {
        /// The lowest bit read.
        lo: u32,
        /// The number of bits.
        width: u32,
    },
    /// A dynamic slice (operands: value, index). A part outside the value, and an index with an
    /// x bit, read x.
    DynSlice {
        /// The number of bits.
        width: u32,
        /// How the index counts.
        base: Base,
    },
    /// Extension of the operand to a larger width.
    Ext {
        /// Whether the operand is sign extended (zero extended otherwise).
        signed: bool,
        /// The result width.
        width: u32,
    },
    /// A selection (operands: selector of any width, then-value, else-value of equal width).
    Mux {
        /// The source form.
        form: SelectForm,
    },
    /// An n-way selection, a `case`, `casez`, `casex` or `case inside` (operands: the selector
    /// of any width, then for each item its label (the width of the selector) and its value,
    /// then the default value; all values have equal width, at least one item). A label bit
    /// that `wild` marks matches both values of the selector bit and is never read. With a
    /// defined selector the first item whose label matches wins, else the default. With an x
    /// bit in the selector the result merges the values of the items that some value of the x
    /// bits takes (the first item that matches it), and the default value only if some value
    /// of the x bits matches no label. A label bit that is not a wildcard must be 0 or 1.
    Select {
        /// The source form.
        form: SelectForm,
        /// The wildcard mask of each item's label, bit 0 first, or empty when no label has a
        /// wildcard. Otherwise one entry per item, as wide as the selector.
        wild: Vec<Vec<bool>>,
    },
    /// A tristate driver: the value `d` while `en` is 1, else z. This is the only op that
    /// makes a z, and a z may not reach any other logic (see [`Bit4`]). It has no operands;
    /// the signals `en` (1 bit) and `d` are named in the op.
    Tristate {
        /// The enable.
        en: SigId,
        /// The driven value.
        d: SigId,
    },
    /// The resolution of several three-state drivers of one net (IEEE 1800-2023 6.6.1, Table
    /// 6-2): the operands are the driver nets (each the output of an [`Op::Tristate`], or a
    /// copy of one), all of the width of the result. A bit is not driven when no driver drives
    /// it, takes the value of the one driver that drives it, and is x when several drivers
    /// drive it with different values. A driver that is not a three-state net (a plain driver)
    /// is refused with `EQV0333`.
    Resolve,
    /// The bits of a net that nothing drives (IEEE 1364.1-2002 5.4): value x, a known drive
    /// of 0, and not a z source. It has no operands; its width is the width of the result.
    /// Its drive passes through copies like the drive of [`Op::Tristate`], so a port that is
    /// or copies it still compares its enable, but logic, the data of a conditional or select
    /// and a driver's enable and data read it as x, and in [`Op::Resolve`] it is a driver that
    /// is never on.
    Undriven,
    /// A fresh free value in every step (no operands). Used on the implementation side only.
    Free,
}

/// A combinational node: `out = op(args)`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Node {
    /// The operation.
    pub op: Op,
    /// The operands, in the order the op states.
    pub args: Vec<SigId>,
    /// The signal the node drives.
    pub out: SigId,
}

/// A signal: a width and, when it has a declared name, that name.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Sig {
    /// The number of bits, at least 1.
    pub width: u32,
    /// The declared name, when the signal has one.
    pub name: Option<DeclName>,
}

/// A port of a module. An input port drives its signal; an output port reads it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Port {
    /// The declared name; ports of a module and the connections of its instances are paired by
    /// the text of this name.
    pub name: DeclName,
    /// The direction.
    pub dir: Dir,
    /// The signal.
    pub sig: SigId,
}

/// A register.
///
/// Without `init` both models start it at a free value (the dual model with its x rail 0), on
/// each side of a miter independently. `init` comes only from a documented initial value.
///
/// Control order, highest priority first: the asynchronous reset (an x on it merges the reset
/// value with the held or next value), then the synchronous reset, then the enable. The
/// synchronous reset takes effect at the next step whether or not `en` is active, and `en` is
/// ignored while the synchronous reset is active. A mapper puts a reset in `sync_rst` only when
/// the RTL has this order; when the RTL lets the enable gate the reset, the reset belongs in
/// `d` instead.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reg {
    /// The declared names of the bits; an empty list means the register has no declared name.
    pub name: RegName,
    /// The clock (1 bit).
    pub clk: SigId,
    /// The active edge.
    pub edge: Edge,
    /// The next value.
    pub d: SigId,
    /// The enable (1 bit); the register holds while it is 0 and no reset is active.
    pub en: Option<SigId>,
    /// A synchronous reset (1 bit) and the value it loads.
    pub sync_rst: Option<(SigId, Bits4)>,
    /// An asynchronous reset (1 bit), its active level and the signal of the value it loads (as
    /// wide as `q`). Usually a constant: in the RTL one of the module or of every instance of it (`map::reset` of
    /// `fc-rtl` refuses any other). But a library cell with both `clear` and `preset`
    /// computes it from the two controls and the cell's Liberty `clear_preset_var1`/`var2`
    /// attributes (`cells::functional_module`), because the value depends on which control is
    /// active, not on `d` or `q`: a self-reference through `q` would make the merge of
    /// `seq::lower_async` a cycle, so the value signal must not read `q`.
    pub async_rst: Option<(SigId, Level, SigId)>,
    /// The documented initial value.
    pub init: Option<Bits4>,
    /// The stored value.
    pub q: SigId,
}

/// A latch, transparent while its enable has the active level.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Latch {
    /// The declared names of the bits; an empty list means no declared name.
    pub name: RegName,
    /// The enable (1 bit).
    pub en: SigId,
    /// The active level of the enable.
    pub en_level: Level,
    /// The input.
    pub d: SigId,
    /// The stored value.
    pub q: SigId,
}

/// A clock gate. The gated clock is enabled by `en | te`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ClockGate {
    /// The clock (1 bit).
    pub clk: SigId,
    /// The enable (1 bit).
    pub en: SigId,
    /// The test enable (1 bit).
    pub te: SigId,
    /// The gated clock (1 bit).
    pub gclk: SigId,
}

/// What an instance stands for.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum InstTarget {
    /// A module of the model.
    Module(ModuleId),
    /// A library cell.
    Cell(CellTarget),
}

/// A library cell: its name and, from the library, the combinational input dependencies of its
/// outputs.
///
/// The verifier reads the dependencies to find combinational loops through an instance of the
/// cell. Without them it takes every output to read every input, which is safe but refuses a
/// loop through a registered output.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CellTarget {
    /// The cell name.
    pub name: Arc<str>,
    /// For each output port, by the text of its name, the input ports that it reads
    /// combinationally. A registered output lists none. `None` means the library gives no
    /// dependencies; an output that the map does not name is taken to read every input as well.
    /// An output whose list names an input that the instance does not bind is taken to read
    /// every input too: the names may not match, and a wrong match must not hide a loop.
    ///
    /// The table is shared: a mapper builds one for each library cell and every instance of the
    /// cell clones the `Arc`, so an instance costs two reference counts, not a copy of the table.
    pub deps: Option<Arc<BTreeMap<String, Vec<String>>>>,
    /// The input ports that are clock pins of a cell that is not modelled (a memory view). Such a
    /// pin takes no value in a step: it is a clock, or refused (`EQV0344`). The enable of a gated clock is
    /// compared like an input pin. Shared as `deps` is.
    pub clock_pins: Arc<[String]>,
    /// Why the cell cannot change a logic value, when the library says so. `None` keeps every
    /// instance in the check. [`crate::left_out`] has the rule that uses it.
    pub inert: Option<Inert>,
    /// Why a cell with a function is a black box all the same (`cells::CellLib::model`). It is a
    /// text for the message about an instance without a partner; no decision reads it.
    pub unmodelled: Option<Arc<Unmodelled>>,
}

/// Why the model has no form for the function of a library cell.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Unmodelled {
    /// The code of the reason (`EQV0336` to `EQV0338`, `EQV0342`, `EQV0343`).
    pub code: Code,
    /// The reason, with the name of the cell.
    pub why: String,
}

/// Why a cell cannot change a logic value. It comes from the pins of the library cell, never
/// from its name or from the pins that an instance connects.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Inert {
    /// The cell has no signal pin (a tap, a filler, a decap).
    Supply,
    /// Every signal pin of the cell is an input and the cell has no state (an antenna diode).
    Inputs,
}

impl Inert {
    /// The word of a message and of the verdict record.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Supply => "supply_only",
            Self::Inputs => "inputs_only",
        }
    }
}

impl CellTarget {
    /// A cell without dependency data: every output reads every input.
    #[must_use]
    pub fn new(name: &str) -> CellTarget {
        CellTarget {
            name: Arc::from(name),
            deps: None,
            clock_pins: Arc::from([]),
            inert: None,
            unmodelled: None,
        }
    }

    /// The cell with the input ports that `output` reads combinationally.
    #[must_use]
    pub fn with_dep(mut self, output: &str, inputs: &[&str]) -> CellTarget {
        Arc::make_mut(self.deps.get_or_insert_with(|| Arc::new(BTreeMap::new()))).insert(
            output.to_owned(),
            inputs.iter().map(|s| (*s).to_owned()).collect(),
        );
        self
    }
}

/// One connection of an instance: the callee port, its direction and the signal bound to it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Conn {
    /// The text of the callee port name.
    pub port: String,
    /// The direction of the callee port.
    pub dir: Dir,
    /// The signal of the instantiating module: read for an input, driven for an output.
    pub sig: SigId,
}

/// An instance.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Inst {
    /// The instance name: the path from the module that holds the instance. One name for a
    /// gold design (see [`gold_inst_name`]); a netlist may name an instance by a path (see
    /// [`net_inst_name`]).
    pub name: HierPath,
    /// What it instantiates.
    pub target: InstTarget,
    /// The connections.
    pub conns: Vec<Conn>,
}

/// A module.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Module {
    /// The module name.
    pub name: String,
    /// The ports, in port order.
    pub ports: Vec<Port>,
    /// The signals.
    pub sigs: Vec<Sig>,
    /// The combinational nodes.
    pub nodes: Vec<Node>,
    /// The registers.
    pub regs: Vec<Reg>,
    /// The latches.
    pub latches: Vec<Latch>,
    /// The clock gates.
    pub clock_gates: Vec<ClockGate>,
    /// The instances.
    pub insts: Vec<Inst>,
}

/// One member of a wire: one bit of an `inout` port of the module that holds the wire, or of a
/// pin of one of its instances. Bits are numbered from the lowest declared bit, 0 first.
///
/// A wire is a pad wire (the `Analog` type and `attach` of FIRRTL, see the design page): it is
/// read and driven by no logic of the model. The `inout` ports of a module and the `inout`
/// pins of its instances are not ports and connections of the logic model; they are members
/// of its wires, and so are the output pin of a cell that drives a wire and the input pins of
/// cells that read it, which the logic model leaves out too (the structural check of the wires
/// covers them).
#[derive(Clone, PartialEq, Eq, Debug, PartialOrd, Ord)]
pub enum WireMember {
    /// An `inout` port bit of the module itself, by the text of the port name.
    Port {
        /// The port.
        name: String,
        /// The bit.
        bit: u32,
    },
    /// An `inout` port bit of the module that an instance of the module `insts[inst]`
    /// instantiates, or an `inout` pin bit of a library cell instance, by the text of its name.
    Pin {
        /// The position of the instance in [`Module::insts`].
        inst: u32,
        /// The pin or port.
        pin: String,
        /// The bit.
        bit: u32,
    },
    /// An output pin bit of a library cell instance that drives the wire.
    Drive {
        /// The position of the instance in [`Module::insts`].
        inst: u32,
        /// The pin.
        pin: String,
        /// The bit.
        bit: u32,
    },
    /// An input pin bit of a library cell instance that reads the wire: a load.
    Load {
        /// The position of the instance in [`Module::insts`].
        inst: u32,
        /// The pin.
        pin: String,
        /// The bit.
        bit: u32,
    },
}

/// One bit of a wire of a module: what is on it. The members of a wire are in the order the
/// mapper met them; nothing reads the order.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Wire {
    /// The members.
    pub members: Vec<WireMember>,
}

/// A model: modules with their hierarchy, and the top module.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Model {
    /// The modules, in creation order.
    pub modules: Vec<Module>,
    /// The top module.
    pub top: ModuleId,
    /// The wires of each module, by the position of the module in `modules`; a module with no
    /// entry has none. The wires are bookkeeping beside the logic: the structural check of the
    /// wires (`crate::wires`) reads them, the miter does not.
    pub wires: std::collections::BTreeMap<u32, Vec<Wire>>,
}

impl Model {
    /// Whether any module has a z source, see [`Module::has_z_source`]. The bit-blasters use it
    /// as the safe default for the inputs of a module (see `blast::comb`): a z can travel
    /// through ports, registers and instances.
    #[must_use]
    pub fn has_z_source(&self) -> bool {
        self.modules.iter().any(Module::has_z_source)
    }

    /// As [`Model::has_z_source`], without the three-state drivers: whether a z constant reaches
    /// logic. The encoder follows the z of a three-state driver exactly, so only this source
    /// makes it count every input as possibly z.
    #[must_use]
    pub fn has_z_constant_source(&self) -> bool {
        self.modules.iter().any(Module::has_z_constant_source)
    }
}

impl Module {
    /// Whether the module has a z source: a tristate driver, or a constant with a z bit that
    /// reaches something other than a wildcard bit of a select label. The z bits of a constant
    /// are followed through the ops that pass bits through unchanged (concatenation,
    /// replication, slices, extension, the data of a mux, select or dynamic slice), the same
    /// way as `blast::comb` follows them; a label bit under a wildcard mask is where a z is
    /// allowed.
    #[must_use]
    pub fn has_z_source(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| matches!(n.op, Op::Tristate { .. }))
            || self.has_z_constant_source()
    }

    /// As [`Module::has_z_source`], without the three-state drivers: a constant with a z bit
    /// that is read outside a wildcard label bit.
    #[must_use]
    pub fn has_z_constant_source(&self) -> bool {
        if !self
            .nodes
            .iter()
            .any(|n| matches!(&n.op, Op::Const(b) if b.bits().contains(&Bit4::Z)))
        {
            return false;
        }
        match self.z_constant_bits() {
            Some(z) => self.z_read_outside_labels(&z),
            // A loop: the verifier refuses it; count it as a source.
            None => true,
        }
    }

    /// The bits of every node result that come from a z bit of a constant, or `None` when the
    /// nodes have a loop.
    fn z_constant_bits(&self) -> Option<BTreeMap<SigId, Vec<bool>>> {
        let mut def: BTreeMap<SigId, usize> = BTreeMap::new();
        for (i, n) in self.nodes.iter().enumerate() {
            def.insert(n.out, i);
        }
        let mut waiting = vec![0usize; self.nodes.len()];
        let mut users: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut ready = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            for a in &n.args {
                if let Some(&j) = def.get(a) {
                    waiting[i] += 1;
                    users.entry(j).or_default().push(i);
                }
            }
            if waiting[i] == 0 {
                ready.push(i);
            }
        }
        let mut z: BTreeMap<SigId, Vec<bool>> = BTreeMap::new();
        let mut done = 0usize;
        while let Some(i) = ready.pop() {
            let n = &self.nodes[i];
            let args: Vec<Vec<bool>> = n
                .args
                .iter()
                .map(|a| crate::blast::bits_of(self, &z, *a))
                .collect();
            let width = self.sigs.get(n.out.index()).map_or(0, |s| s.width);
            z.insert(
                n.out,
                crate::blast::taint(&n.op, &args, width, |b| b == Bit4::Z, false),
            );
            done += 1;
            for &u in users.get(&i).map(Vec::as_slice).unwrap_or_default() {
                waiting[u] -= 1;
                if waiting[u] == 0 {
                    ready.push(u);
                }
            }
        }
        (done == self.nodes.len()).then_some(z)
    }

    /// Whether a z bit in `z` reaches an operand of real logic, a label bit that no wildcard
    /// covers, a tristate driver, a port, a register, a latch, a clock gate or an instance.
    fn z_read_outside_labels(&self, z: &BTreeMap<SigId, Vec<bool>>) -> bool {
        let any = |s: SigId| z.get(&s).is_some_and(|b| b.iter().any(|b| *b));
        let by_node = self.nodes.iter().any(|n| {
            if let Op::Tristate { en, d } = n.op {
                return any(en) || any(d);
            }
            let logic = crate::blast::logic_operands(&n.op, n.args.len())
                .into_iter()
                .any(|k| any(n.args[k]));
            let label = match &n.op {
                Op::Select { wild, .. } => {
                    (1..n.args.len().saturating_sub(1)).step_by(2).any(|k| {
                        let mask = wild.get(k / 2);
                        z.get(&n.args[k]).is_some_and(|bits| {
                            bits.iter()
                                .enumerate()
                                .any(|(j, b)| *b && mask.is_none_or(|m| m.get(j) != Some(&true)))
                        })
                    })
                }
                _ => false,
            };
            logic || label
        });
        by_node
            || self.ports.iter().any(|p| p.dir == Dir::Out && any(p.sig))
            || self.regs.iter().any(|r| {
                any(r.clk)
                    || any(r.d)
                    || r.en.is_some_and(any)
                    || r.sync_rst.as_ref().is_some_and(|x| any(x.0))
                    || r.async_rst.as_ref().is_some_and(|x| any(x.0))
            })
            || self.latches.iter().any(|l| any(l.en) || any(l.d))
            || self
                .clock_gates
                .iter()
                .any(|c| any(c.clk) || any(c.en) || any(c.te))
            || self
                .insts
                .iter()
                .any(|i| i.conns.iter().any(|c| c.dir == Dir::In && any(c.sig)))
    }
}

/// The name of an instance of an RTL or Word IR design: one name, never a path.
///
/// # Errors
/// `EQV0353` when `text` contains `/`; `EQV0354` when it is empty.
pub fn gold_inst_name(text: &str) -> Result<HierPath, craft_api::diag::Diagnostic> {
    match seg(text) {
        Ok(s) => Ok(HierPath::root().join(s)),
        Err(SegError::Empty) => Err(craft_api::diag::Diagnostic::new(
            crate::codes::EQV0354,
            "an instance name is empty".to_owned(),
        )),
        Err(e @ SegError::Separator { .. }) => Err(craft_api::diag::Diagnostic::new(
            crate::codes::EQV0353,
            format!("the instance name `{text}` of the design is refused: {e}"),
        )),
    }
}

/// The name of an instance of a netlist: a path of names separated by `/`.
///
/// # Errors
/// `EQV0354` when `text` is empty or has an empty part.
pub fn net_inst_name(text: &str) -> Result<HierPath, craft_api::diag::Diagnostic> {
    match HierPath::parse(Form::Flat, text) {
        Ok(p) if !p.is_root() => Ok(p),
        _ => Err(craft_api::diag::Diagnostic::new(
            crate::codes::EQV0354,
            format!("the instance name `{text}` has an empty part"),
        )),
    }
}
