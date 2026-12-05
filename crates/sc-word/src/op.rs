//! Op kinds and the specs that build ops.

use crate::bits::Bits;
use crate::ids::{ValueId, WModuleId};
use crate::ty::Ty;

/// What an op does. The codes are stored in checkpoints and never change.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum OpKind {
    /// A module input.
    Input = 1,
    /// A module output.
    Output = 2,
    /// A constant.
    Const = 3,
    /// A value that optimisation may pick freely.
    Undef = 4,
    /// A value that is fixed: the operand where it is defined, one fixed value elsewhere.
    Freeze = 5,
    /// Sum of two or more values.
    Add = 10,
    /// Difference.
    Sub = 11,
    /// Product of two values.
    Mul = 12,
    /// Unsigned quotient.
    DivU = 13,
    /// Signed quotient.
    DivS = 14,
    /// Unsigned remainder.
    ModU = 15,
    /// Signed remainder.
    ModS = 16,
    /// Two's complement negation.
    Neg = 17,
    /// Bitwise and of two or more values.
    And = 20,
    /// Bitwise or of two or more values.
    Or = 21,
    /// Bitwise xor of two or more values.
    Xor = 22,
    /// Bitwise not.
    Not = 23,
    /// And of all bits.
    AndR = 24,
    /// Or of all bits.
    OrR = 25,
    /// Xor of all bits.
    XorR = 26,
    /// Integer comparison.
    Icmp = 30,
    /// Shift left.
    Shl = 40,
    /// Logical shift right.
    ShrU = 41,
    /// Arithmetic shift right.
    ShrS = 42,
    /// A range of bits.
    Extract = 50,
    /// Concatenation, first operand most significant.
    Concat = 51,
    /// Repetition of a value.
    Replicate = 52,
    /// Zero extension.
    Zext = 53,
    /// Sign extension.
    Sext = 54,
    /// A range of bits at a computed start.
    Shiftx = 55,
    /// Two-way select.
    Mux = 60,
    /// Select by a one-hot select value.
    OnehotMux = 61,
    /// Tri-state driver.
    Tristate = 70,
    /// Edge-triggered register.
    Reg = 80,
    /// Level-sensitive latch.
    Latch = 81,
    /// Clock gate.
    ClockGate = 82,
    /// Instance of another module.
    Inst = 90,
    /// An array of equal integer elements.
    ArrayCreate = 100,
    /// One element of an array.
    ArrayGet = 101,
    /// An array with one element replaced.
    ArrayInject = 102,
    /// The same bits as another type.
    Bitcast = 103,
    /// A memory of equal rows: state with write ports and read ports.
    Memory = 110,
    /// A combinational read of one row of a memory.
    ReadPort = 111,
    /// A write of one row of a memory at the clock edge.
    WritePort = 112,
    /// A sum of terms, each a value or a product of two values, with a sign, an extension and
    /// a constant left shift.
    Macc = 113,
}

impl OpKind {
    /// Every kind, in code order.
    pub const ALL: [OpKind; 45] = [
        OpKind::Input,
        OpKind::Output,
        OpKind::Const,
        OpKind::Undef,
        OpKind::Freeze,
        OpKind::Add,
        OpKind::Sub,
        OpKind::Mul,
        OpKind::DivU,
        OpKind::DivS,
        OpKind::ModU,
        OpKind::ModS,
        OpKind::Neg,
        OpKind::And,
        OpKind::Or,
        OpKind::Xor,
        OpKind::Not,
        OpKind::AndR,
        OpKind::OrR,
        OpKind::XorR,
        OpKind::Icmp,
        OpKind::Shl,
        OpKind::ShrU,
        OpKind::ShrS,
        OpKind::Extract,
        OpKind::Concat,
        OpKind::Replicate,
        OpKind::Zext,
        OpKind::Sext,
        OpKind::Shiftx,
        OpKind::Mux,
        OpKind::OnehotMux,
        OpKind::Tristate,
        OpKind::Reg,
        OpKind::Latch,
        OpKind::ClockGate,
        OpKind::Inst,
        OpKind::ArrayCreate,
        OpKind::ArrayGet,
        OpKind::ArrayInject,
        OpKind::Bitcast,
        OpKind::Memory,
        OpKind::ReadPort,
        OpKind::WritePort,
        OpKind::Macc,
    ];

    /// The pinned code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The kind with `code`, or `None`.
    #[must_use]
    pub fn from_code(code: u8) -> Option<OpKind> {
        OpKind::ALL.iter().copied().find(|k| k.code() == code)
    }

    /// The text name, such as `word.add`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            OpKind::Input => "word.input",
            OpKind::Output => "word.output",
            OpKind::Const => "word.const",
            OpKind::Undef => "word.undef",
            OpKind::Freeze => "word.freeze",
            OpKind::Add => "word.add",
            OpKind::Sub => "word.sub",
            OpKind::Mul => "word.mul",
            OpKind::DivU => "word.divu",
            OpKind::DivS => "word.divs",
            OpKind::ModU => "word.modu",
            OpKind::ModS => "word.mods",
            OpKind::Neg => "word.neg",
            OpKind::And => "word.and",
            OpKind::Or => "word.or",
            OpKind::Xor => "word.xor",
            OpKind::Not => "word.not",
            OpKind::AndR => "word.and_r",
            OpKind::OrR => "word.or_r",
            OpKind::XorR => "word.xor_r",
            OpKind::Icmp => "word.icmp",
            OpKind::Shl => "word.shl",
            OpKind::ShrU => "word.shru",
            OpKind::ShrS => "word.shrs",
            OpKind::Extract => "word.extract",
            OpKind::Concat => "word.concat",
            OpKind::Replicate => "word.replicate",
            OpKind::Zext => "word.zext",
            OpKind::Sext => "word.sext",
            OpKind::Shiftx => "word.shiftx",
            OpKind::Mux => "word.mux",
            OpKind::OnehotMux => "word.onehot_mux",
            OpKind::Tristate => "word.tristate",
            OpKind::Reg => "word.reg",
            OpKind::Latch => "word.latch",
            OpKind::ClockGate => "word.clock_gate",
            OpKind::Inst => "word.inst",
            OpKind::ArrayCreate => "word.array_create",
            OpKind::ArrayGet => "word.array_get",
            OpKind::ArrayInject => "word.array_inject",
            OpKind::Bitcast => "word.bitcast",
            OpKind::Memory => "word.memory",
            OpKind::ReadPort => "word.read_port",
            OpKind::WritePort => "word.write_port",
            OpKind::Macc => "word.macc",
        }
    }
}

/// How a `word.macc` term extends its operands that are narrower than the result.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Ext {
    /// No operand of the term is narrower than the result.
    None = 0,
    /// Zero extension.
    Zext = 1,
    /// Sign extension.
    Sext = 2,
}

impl Ext {
    /// The text word of an extension, `None` for [`Ext::None`].
    #[must_use]
    pub const fn word(self) -> Option<&'static str> {
        match self {
            Ext::None => None,
            Ext::Zext => Some("zext"),
            Ext::Sext => Some("sext"),
        }
    }
}

/// One term of a `word.macc`: `sign * ext(a) [* ext(b)] * 2^shift`, taken modulo `2^W`, with
/// every operand extended to the result width `W` first. A constant addend is a plain term on
/// a `word.const`, a constant factor a product term on one.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MaccTerm {
    /// The term is subtracted, not added.
    pub sub: bool,
    /// The first (or only) factor.
    pub a: ValueId,
    /// The second factor of a product term.
    pub b: Option<ValueId>,
    /// How the factors narrower than the result are extended; both factors of a product use
    /// the same extension. [`Ext::None`] exactly when no factor is narrower.
    pub ext: Ext,
    /// The constant left shift of the term, below the result width.
    pub shift: u32,
}

/// The predicate of a `word.icmp`. The codes are stored in attributes.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Pred {
    /// Equal.
    Eq = 0,
    /// Not equal.
    Ne = 1,
    /// Unsigned less than.
    Ult = 2,
    /// Unsigned less or equal.
    Ule = 3,
    /// Unsigned greater than.
    Ugt = 4,
    /// Unsigned greater or equal.
    Uge = 5,
    /// Signed less than.
    Slt = 6,
    /// Signed less or equal.
    Sle = 7,
    /// Signed greater than.
    Sgt = 8,
    /// Signed greater or equal.
    Sge = 9,
}

impl Pred {
    /// The pinned code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }

    /// The predicate with `code`, or `None`.
    #[must_use]
    pub fn from_code(code: u32) -> Option<Pred> {
        [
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
        ]
        .into_iter()
        .find(|p| u32::from(p.code()) == code)
    }
}

/// How a register resets.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum ResetKind {
    /// At the next clock edge, whatever the enable: the reset has priority over the enable.
    Sync,
    /// At the next clock edge while the enable is 1: the enable has priority over the reset.
    /// Needs an enable.
    SyncEn,
    /// At once. The reset value must be the result of a `word.const` op.
    Async,
}

/// The reset of a register.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Reset {
    /// Sync or async.
    pub kind: ResetKind,
    /// The reset signal, one bit, active high.
    pub signal: ValueId,
    /// The value the register takes.
    pub value: ValueId,
}

/// A source location: a byte range of a file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SrcSpan<'a> {
    /// The file name.
    pub file: &'a str,
    /// The first byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

/// What to build. `WordIr::add_op` checks it and makes the op.
#[derive(Copy, Clone, Debug)]
pub enum OpSpec<'a> {
    /// A module input.
    Input {
        /// The port name.
        name: &'a str,
        /// The width in bits.
        width: u32,
    },
    /// A module output.
    Output {
        /// The port name.
        name: &'a str,
        /// The driving value.
        value: ValueId,
    },
    /// An output of a library module: a port with a width and no driver. `deps` are the inputs
    /// of the module that reach it through combinational logic of the cell, in input order. Only
    /// a library module takes it, and it takes no other op than ports.
    LibraryOutput {
        /// The port name.
        name: &'a str,
        /// The width in bits.
        width: u32,
        /// The inputs that it depends on combinationally, ascending.
        deps: &'a [ValueId],
    },
    /// A constant.
    Const(&'a Bits),
    /// A constant array: `bits` holds all elements, element 0 in the lowest bits.
    ConstArray {
        /// The bits of the elements.
        bits: &'a Bits,
        /// The width of an element, which divides the width of `bits`.
        elem: u32,
    },
    /// A value that may be anything.
    Undef {
        /// The width in bits.
        width: u32,
    },
    /// An op whose operands are a plain list: `add` to `xor_r`, `shl` to `shrs`, `concat`.
    Nary {
        /// The kind.
        kind: OpKind,
        /// The operands.
        args: &'a [ValueId],
    },
    /// An integer comparison.
    Icmp {
        /// The predicate.
        pred: Pred,
        /// The left operand.
        a: ValueId,
        /// The right operand.
        b: ValueId,
    },
    /// A range of bits.
    Extract {
        /// The operand.
        a: ValueId,
        /// The lowest bit taken.
        low: u32,
        /// The number of bits.
        width: u32,
    },
    /// A range of `width` bits starting at the computed unsigned start `start`; bits at or
    /// above the width of the operand are free (`undef`).
    Shiftx {
        /// The operand.
        a: ValueId,
        /// The start, an unsigned integer of any width.
        start: ValueId,
        /// The number of bits.
        width: u32,
    },
    /// A sum of terms; the result width is `width`. See [`MaccTerm`].
    Macc {
        /// The terms in order, at least two.
        terms: &'a [MaccTerm],
        /// The result width in bits.
        width: u32,
    },
    /// A repetition.
    Replicate {
        /// The operand.
        a: ValueId,
        /// How often, at least 1.
        count: u32,
    },
    /// A zero or sign extension.
    Ext {
        /// `Zext` or `Sext`.
        kind: OpKind,
        /// The operand.
        a: ValueId,
        /// The result width, above the operand width.
        width: u32,
    },
    /// A two-way select.
    Mux {
        /// The select, one bit.
        sel: ValueId,
        /// The value when `sel` is 1.
        t: ValueId,
        /// The value when `sel` is 0.
        f: ValueId,
    },
    /// A select by a one-hot select value.
    OnehotMux {
        /// The select, one bit per data value.
        sel: ValueId,
        /// The data values, at least two.
        data: &'a [ValueId],
    },
    /// A fixed value: the operand where it is defined, one fixed value elsewhere.
    Freeze {
        /// The operand, of any type.
        a: ValueId,
    },
    /// An array of the operands, element 0 first.
    ArrayCreate {
        /// The elements, at least one, all of one width.
        args: &'a [ValueId],
    },
    /// An element of an array.
    ArrayGet {
        /// The array.
        a: ValueId,
        /// The index, an integer; an index of at least the number of elements gives `undef`.
        i: ValueId,
    },
    /// An array with one element replaced.
    ArrayInject {
        /// The array.
        a: ValueId,
        /// The index, an integer; an index of at least the number of elements changes nothing.
        i: ValueId,
        /// The new element, of the element width of `a`.
        v: ValueId,
    },
    /// The same bits as another type of the same total width.
    Bitcast {
        /// The operand, of any type.
        a: ValueId,
        /// The result type.
        to: Ty,
    },
    /// A memory: `rows` rows of `width` bits and no port yet. Its value is the handle that the
    /// port ops name, of the type `!array<rows x iwidth>` (the contents, row 0 in the lowest
    /// bits); no other op reads it.
    Memory {
        /// The name of the memory, unique among the memories of the module.
        name: &'a str,
        /// The number of rows, at least 1.
        rows: u32,
        /// The width of a row in bits.
        width: u32,
    },
    /// A combinational read of the row `addr` of a memory. An address of at least the number
    /// of rows gives a free value.
    ReadPort {
        /// The memory.
        mem: ValueId,
        /// The address, an integer of any width.
        addr: ValueId,
    },
    /// A write at the rising edge of `clk`: when `en` is 1, the bits of row `addr` that `mask`
    /// selects take the bits of `data`. An address of at least the number of rows writes
    /// nothing. The write ports of one memory apply in the order of their `priority`, so the
    /// higher one wins where two write the same bit. The op has no result.
    WritePort {
        /// The memory.
        mem: ValueId,
        /// The clock, one bit; the same value for every write port of a memory.
        clk: ValueId,
        /// The address, an integer of any width.
        addr: ValueId,
        /// The enable, one bit.
        en: ValueId,
        /// The data, one row wide.
        data: ValueId,
        /// The per-bit write mask, one row wide: a bit of 1 writes that bit of the row.
        mask: ValueId,
        /// The priority of the port among the write ports of its memory: a later (higher)
        /// port wins where two write one bit. The priorities of a memory rise strictly in the
        /// order of its ports (`WRD0155`).
        priority: u32,
    },
    /// A tri-state driver.
    Tristate {
        /// The enable, one bit.
        en: ValueId,
        /// The driven value.
        data: ValueId,
    },
    /// A rising-edge register.
    Reg {
        /// The name of the register: the declared name of each bit it holds, in the form of
        /// [`bit_names`](crate::bit_names) (`q[7:4]` for the bits 7 to 4 of `q`). The bits of
        /// two registers, latches or clock gates of a module never share a name.
        name: &'a str,
        /// The clock, one bit.
        clk: ValueId,
        /// The data input.
        d: ValueId,
        /// The enable, one bit.
        en: Option<ValueId>,
        /// The reset.
        reset: Option<Reset>,
    },
    /// A latch.
    Latch {
        /// The name, as for a register.
        name: &'a str,
        /// The enable, one bit.
        en: ValueId,
        /// The data input.
        d: ValueId,
    },
    /// A clock gate.
    ClockGate {
        /// The name, as for a register.
        name: &'a str,
        /// The clock.
        clk: ValueId,
        /// The enable.
        en: ValueId,
        /// The test enable.
        te: ValueId,
    },
    /// An instance of another module.
    Inst {
        /// The module.
        callee: WModuleId,
        /// The instance name.
        name: &'a str,
        /// One value per input of the callee, in port order.
        args: &'a [ValueId],
    },
}

#[cfg(test)]
mod tests {
    use crate::{OpKind, Pred};

    #[test]
    fn op_codes_are_pinned() {
        use OpKind::*;
        let table = [
            (1, Input, "word.input"),
            (2, Output, "word.output"),
            (3, Const, "word.const"),
            (4, Undef, "word.undef"),
            (5, Freeze, "word.freeze"),
            (10, Add, "word.add"),
            (11, Sub, "word.sub"),
            (12, Mul, "word.mul"),
            (13, DivU, "word.divu"),
            (14, DivS, "word.divs"),
            (15, ModU, "word.modu"),
            (16, ModS, "word.mods"),
            (17, Neg, "word.neg"),
            (20, And, "word.and"),
            (21, Or, "word.or"),
            (22, Xor, "word.xor"),
            (23, Not, "word.not"),
            (24, AndR, "word.and_r"),
            (25, OrR, "word.or_r"),
            (26, XorR, "word.xor_r"),
            (30, Icmp, "word.icmp"),
            (40, Shl, "word.shl"),
            (41, ShrU, "word.shru"),
            (42, ShrS, "word.shrs"),
            (50, Extract, "word.extract"),
            (51, Concat, "word.concat"),
            (52, Replicate, "word.replicate"),
            (53, Zext, "word.zext"),
            (54, Sext, "word.sext"),
            (55, Shiftx, "word.shiftx"),
            (60, Mux, "word.mux"),
            (61, OnehotMux, "word.onehot_mux"),
            (70, Tristate, "word.tristate"),
            (80, Reg, "word.reg"),
            (81, Latch, "word.latch"),
            (82, ClockGate, "word.clock_gate"),
            (90, Inst, "word.inst"),
            (100, ArrayCreate, "word.array_create"),
            (101, ArrayGet, "word.array_get"),
            (102, ArrayInject, "word.array_inject"),
            (103, Bitcast, "word.bitcast"),
            (110, Memory, "word.memory"),
            (111, ReadPort, "word.read_port"),
            (112, WritePort, "word.write_port"),
            (113, Macc, "word.macc"),
        ];
        assert_eq!(OpKind::ALL.len(), table.len());
        for (i, (code, kind, name)) in table.iter().enumerate() {
            assert_eq!(kind.code(), *code);
            assert_eq!(OpKind::from_code(*code), Some(*kind));
            assert_eq!(kind.name(), *name);
            assert_eq!(OpKind::ALL[i], *kind);
        }
        for code in [0, 6, 18, 27, 56, 104, 109, 114, 255] {
            assert_eq!(OpKind::from_code(code), None, "{code}");
        }
        for code in 0..=u8::MAX {
            let known = table.iter().any(|t| t.0 == code);
            assert_eq!(OpKind::from_code(code).is_some(), known, "{code}");
        }
        let preds = [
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
        for (i, p) in preds.iter().enumerate() {
            assert_eq!(u32::from(p.code()), u32::try_from(i).unwrap());
            assert_eq!(Pred::from_code(u32::try_from(i).unwrap()), Some(*p));
        }
        assert_eq!(Pred::from_code(10), None);
    }
}
