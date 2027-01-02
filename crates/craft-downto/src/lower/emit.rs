//! The ops of one module, and what is known of the constants in them.
//!
//! An op that constant operands decide is its value ([`craft_word::fold::decide`]), and a part of a
//! concatenation is a part of one of its operands where it lies in one.

use craft_api::diag::Diagnostic;
use craft_frontend::codes::RTL0252;
use craft_word::fold::{Decided, Operand, decide};
use craft_word::{Bits, OpId, OpKind, OpSpec, Pred, SrcSpan, Ty, ValueId, WModuleId, WordIr};
use std::collections::BTreeMap;
use std::rc::Rc;

use super::free::{Free, Side};
use super::meta::Metas;
use super::trace::{OFF, WEAK};
use super::{R, Stop};
use crate::vhdl::{LOGIC_OFF, LOGIC_ONE, LOGIC_WEAK, LOGIC_ZERO};

/// A cell that the hardware drives: `'0'` or `'1'`, whether or not it is known which.
pub(super) const DRIVEN: u8 = 9;

/// The most operands that a part is followed through. A chain of parts of parts is as long as the
/// source makes it.
const LOOK: usize = 64;

/// The widest constant that a part is cut from while the ops are made. The bits of an operand are
/// copied for that, so many parts of a wide table would cost the square of it.
const CUT: u32 = 1 << 12;

/// Whether a cell is a metavalue (IEEE 1076-2008 16.8.2.3).
pub(super) fn is_meta(cell: u8) -> bool {
    !is_plain(cell) && !LOGIC_WEAK.contains(&cell)
}

/// Whether the bit of a cell says all of it: it is `'0'`, `'1'` or driven.
pub(super) fn is_plain(cell: u8) -> bool {
    [LOGIC_ZERO, LOGIC_ONE, DRIVEN].contains(&cell)
}

/// Whether a static cell is 1 in the hardware (IEEE 1076-2008 16.8.2.4.2).
pub(super) fn is_one(cell: u8) -> bool {
    cell == LOGIC_ONE || cell == LOGIC_WEAK[1]
}

/// A run of bits of a value that no move made.
#[derive(Clone, Copy, Debug)]
pub(super) struct Leaf {
    /// `None` for zeros.
    pub(super) of: Option<ValueId>,
    pub(super) low: u32,
    pub(super) width: u32,
}

/// The strong value of a weak one (IEEE 1076-2008 16.8.2.4.2).
pub(super) fn strong(cell: u8) -> u8 {
    match cell {
        _ if cell == LOGIC_WEAK[0] => LOGIC_ZERO,
        _ if cell == LOGIC_WEAK[1] => LOGIC_ONE,
        _ => cell,
    }
}

/// What the cells of a value are beside `'0'` and `'1'`: [`OFF`] and [`WEAK`].
fn traits(cells: &[u8]) -> u8 {
    let of = |c: &u8| match *c {
        LOGIC_OFF => OFF,
        c if LOGIC_WEAK.contains(&c) => WEAK,
        _ => 0,
    };
    cells.iter().map(of).fold(0, |all, one| all | one)
}

/// The cell of a static bit.
fn cell_of(bit: bool) -> u8 {
    if bit { LOGIC_ONE } else { LOGIC_ZERO }
}

/// A place in the sources of the caller.
#[derive(Clone, Copy, Debug)]
pub(super) struct Place<'a> {
    pub(super) path: &'a std::sync::Arc<str>,
    pub(super) start: u32,
    pub(super) end: u32,
}

/// Adds ops to one module.
pub(super) struct Ops<'b> {
    pub(super) ir: &'b mut WordIr,
    pub(super) m: WModuleId,
    /// The error of the Word IR that ends the lowering.
    pub(super) fault: &'b mut Option<Diagnostic>,
    /// The cells of each constant that is a static value of the report, the lowest first. Any
    /// other constant is what the hardware has, so a value without an entry is driven.
    fixed: BTreeMap<ValueId, Rc<[u8]>>,
    /// Whether one of them has a cell that its bit does not say.
    has_odd: bool,
    /// What a value without an entry in `fixed` can be beside 0 and 1, if it is not in its bits.
    hidden: BTreeMap<ValueId, u8>,
    /// The value with a place of its own that a value of `hidden` was made from.
    origins: BTreeMap<ValueId, ValueId>,
    /// The placeholders of [`Ops::only`], each with what it keeps of what its value can be.
    pub(super) strips: BTreeMap<ValueId, u8>,
    /// The lowest bit of each operand of a concatenation, from the last operand on.
    offsets: BTreeMap<ValueId, Rc<[u32]>>,
    /// The results of [`Ops::put`]. Their ops do not say that they move bits.
    puts: BTreeMap<ValueId, Put>,
    pub(super) free: Free,
    pub(super) metas: Metas,
}

/// A value with others of its elements from a start that depends on values.
#[derive(Clone, Copy, Debug)]
pub(super) struct Put {
    pub(super) base: ValueId,
    pub(super) start: ValueId,
    pub(super) new: ValueId,
    /// The width of an element. The start is that of one.
    pub(super) elem: u32,
}

impl<'b> Ops<'b> {
    pub(super) fn new(ir: &'b mut WordIr, m: WModuleId, fault: &'b mut Option<Diagnostic>) -> Self {
        Self {
            ir,
            m,
            fault,
            fixed: BTreeMap::new(),
            has_odd: false,
            hidden: BTreeMap::new(),
            origins: BTreeMap::new(),
            strips: BTreeMap::new(),
            offsets: BTreeMap::new(),
            puts: BTreeMap::new(),
            free: Free::default(),
            metas: Metas::default(),
        }
    }

    /// The value of `result`; an error ends the lowering.
    pub(super) fn done<T>(&mut self, result: Result<T, Diagnostic>) -> R<T> {
        result.map_err(|d| {
            self.fault.get_or_insert(d);
            Stop
        })
    }

    pub(super) fn op(&mut self, spec: OpSpec<'_>, at: Place<'_>) -> R<OpId> {
        let span = SrcSpan {
            file: at.path,
            start: at.start,
            end: at.end,
        };
        let op = self.ir.add_op(self.m, spec, None, Some(span));
        self.done(op)
    }

    pub(super) fn value(&mut self, spec: OpSpec<'_>, at: Place<'_>) -> R<ValueId> {
        let op = self.op(spec, at)?;
        Ok(ValueId::new(self.ir.op_results(op).start))
    }

    pub(super) fn width(&self, v: ValueId) -> u32 {
        self.ir.value_width(v)
    }

    /// The value that constant operands make of an op. It is static only where the op moves the
    /// cells of static constants, and driven after any other op. A constant whose bits do not
    /// say its cells stays an operand of a move.
    fn decided(
        &mut self,
        kind: OpKind,
        attr: [u32; 2],
        width: u32,
        args: &[ValueId],
        at: Place<'_>,
    ) -> R<Option<ValueId>> {
        let moves = matches!(
            kind,
            OpKind::Concat | OpKind::Extract | OpKind::Replicate | OpKind::Sext | OpKind::Zext
        );
        let gives_on = moves || matches!(kind, OpKind::Shl | OpKind::ShrU | OpKind::ShrS);
        let is_kept = |v| gives_on && (self.is_odd(v) || self.hidden.contains_key(&v));
        let constant = |v: &ValueId| self.known(*v).filter(|_| !is_kept(*v));
        let constants: Vec<Option<Bits>> = args.iter().map(constant).collect();
        if constants.iter().all(Option::is_none) {
            return Ok(None);
        }
        let operands: Vec<Operand<'_>> = constants
            .iter()
            .map(|c| c.as_ref().map_or(Operand::Opaque, Operand::Const))
            .collect();
        let value = match decide(kind, attr, width, &operands) {
            None => return Ok(None),
            Some((_, Decided::Arg(i))) => args[i],
            Some((_, Decided::Const(bits))) => {
                let value = self.value(OpSpec::Const(&bits), at)?;
                if moves && args.iter().all(|a| self.fixed.contains_key(a)) {
                    let cells = (0..width).map(|i| cell_of(bits.bit(i))).collect();
                    self.fixed.insert(value, cells);
                }
                value
            }
        };
        if moves {
            return Ok(Some(value));
        }
        self.of_hardware(value, at).map(Some)
    }

    /// An op with a list of operands.
    pub(super) fn nary(&mut self, kind: OpKind, args: &[ValueId], at: Place<'_>) -> R<ValueId> {
        let widths = args.iter().map(|a| self.width(*a));
        let width = match kind {
            OpKind::XorR | OpKind::AndR | OpKind::OrR => 1,
            OpKind::Concat => widths.fold(0, u32::saturating_add),
            _ => widths.max().unwrap_or(0),
        };
        match self.decided(kind, [0, 0], width, args, at)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Nary { kind, args }, at),
        }
    }

    pub(super) fn not(&mut self, a: ValueId, at: Place<'_>) -> R<ValueId> {
        self.nary(OpKind::Not, &[a], at)
    }

    pub(super) fn mux(&mut self, sel: ValueId, [t, f]: [ValueId; 2], at: Place<'_>) -> R<ValueId> {
        if let Some(sel) = self.known(sel) {
            return Ok(if sel.bit(0) { t } else { f });
        }
        // The hardware chooses, so the value has the bits of the arms and no static element:
        // `'H'` and `'1'` are the same there.
        if t == f {
            return self.of_hardware(t, at);
        }
        if let Some(sides) = self.sides([t, f]) {
            // The value reads only the bits that both arms have.
            let chosen = if sides.iter().any(|(_, side)| *side == Side::Both) {
                self.value(OpSpec::Mux { sel, t, f }, at)?
            } else {
                f
            };
            return self.joined(&sides, [t, f, chosen], at);
        }
        if let Some(elem) = self.view(t).or_else(|| self.view(f)) {
            // The choice of arrays stays one, so that a store of the array is one too.
            let (t, f) = (self.rows(t, elem, at)?, self.rows(f, elem, at)?);
            let array = self.value(OpSpec::Mux { sel, t, f }, at)?;
            return self.flat(array, at);
        }
        let width = self.width(t);
        let hidden = self.traits(t) | self.traits(f);
        match self.decided(OpKind::Mux, [0, 0], width, &[sel, t, f], at)? {
            Some(value) if hidden == 0 => Ok(value),
            Some(value) if self.known(value).is_some() => {
                let arm = if self.traits(t) != 0 { t } else { f };
                self.hide(value, hidden, arm);
                Ok(value)
            }
            // The op keeps the arms, so that a driver with a weak one is seen.
            _ => self.value(OpSpec::Mux { sel, t, f }, at),
        }
    }

    /// A constant with the bits of `v` that is not static, if `v` is one that is.
    fn of_hardware(&mut self, v: ValueId, at: Place<'_>) -> R<ValueId> {
        match self.known(v).filter(|_| self.fixed.contains_key(&v)) {
            Some(bits) => {
                let value = self.value(OpSpec::Const(&bits), at)?;
                let hidden = self.traits(v);
                self.hide(value, hidden, v);
                Ok(value)
            }
            None => Ok(v),
        }
    }

    /// Says that the constant `v`, made from the value `of`, can be `what` beside its bits.
    pub(super) fn hide(&mut self, v: ValueId, what: u8, of: ValueId) {
        if what != 0 {
            self.hidden.insert(v, what);
            self.origins.insert(v, self.origin(of));
        }
    }

    /// The value that the strength of the constant `v` comes from.
    pub(super) fn origin(&self, v: ValueId) -> ValueId {
        self.origins.get(&v).copied().unwrap_or(v)
    }

    /// Whether `v` is a static constant.
    pub(super) fn is_static(&self, v: ValueId) -> bool {
        self.fixed.contains_key(&v)
    }

    /// What `v` itself can be beside 0 and 1, when it is a constant or undefined: [`OFF`] for
    /// `'Z'` and [`WEAK`] for `'L'` and `'H'`.
    pub(super) fn traits(&self, v: ValueId) -> u8 {
        match self.fixed.get(&v) {
            Some(cells) => traits(cells),
            None => self.hidden.get(&v).copied().unwrap_or(0),
        }
    }

    /// The value of an op that another crate asks for.
    pub(super) fn built(&mut self, spec: OpSpec<'_>, at: Place<'_>) -> Result<ValueId, Diagnostic> {
        let value = match spec {
            OpSpec::Mux { sel, t, f } => self.mux(sel, [t, f], at),
            OpSpec::Icmp { pred, a, b } => self.icmp(pred, [a, b], at),
            OpSpec::Nary { kind, args } => self.nary(kind, args, at),
            OpSpec::Replicate { a, count } => self.replicate(a, count, at),
            spec => self.value(spec, at),
        };
        value.map_err(|Stop| {
            let fault = self.fault.clone();
            fault.unwrap_or_else(|| Diagnostic::new(RTL0252, "an op has no value and no error"))
        })
    }

    pub(super) fn icmp(&mut self, pred: Pred, [a, b]: [ValueId; 2], at: Place<'_>) -> R<ValueId> {
        match self.decided(OpKind::Icmp, [pred.code().into(), 0], 1, &[a, b], at)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Icmp { pred, a, b }, at),
        }
    }

    /// The values side by side, the most significant first.
    pub(super) fn concat(&mut self, args: &[ValueId], at: Place<'_>) -> R<ValueId> {
        if let [one] = args {
            return Ok(*one);
        }
        let value = self.nary(OpKind::Concat, args, at)?;
        if self.ir.op_kind(self.ir.value_op(value)) == OpKind::Concat {
            let mut low = 0;
            let offsets = args.iter().rev().map(|a| {
                let here = low;
                low += self.ir.value_width(*a);
                here
            });
            let offsets = offsets.collect();
            self.offsets.insert(value, offsets);
        }
        Ok(value)
    }

    /// The `width` bits of `a` from bit `low` up.
    pub(super) fn extract(
        &mut self,
        a: ValueId,
        low: u32,
        width: u32,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (a, low) = self.source(a, low, width);
        if low == 0 && width == self.width(a) {
            return Ok(a);
        }
        let decided = if self.width(a) <= CUT {
            self.decided(OpKind::Extract, [low, 0], width, &[a], at)?
        } else {
            None
        };
        match decided {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Extract { a, low, width }, at),
        }
    }

    /// The value that the `width` bits of `a` from bit `low` up are a part of, and the lowest of
    /// them there, when the parts and the concatenations between are looked through.
    pub(super) fn source(&self, mut a: ValueId, mut low: u32, width: u32) -> (ValueId, u32) {
        for _ in 0..LOOK {
            if low == 0 && width == self.width(a) {
                break;
            }
            if self.metas.is_sum(a) {
                break;
            }
            let op = self.ir.value_op(a);
            if self.ir.op_kind(op) == OpKind::Extract {
                low += self.ir.op_attr(op)[0];
                a = self.ir.op_args(op)[0];
                continue;
            }
            let Some(offsets) = self.offsets.get(&a) else {
                break;
            };
            let i = offsets.partition_point(|o| *o <= low) - 1;
            let end = offsets.get(i + 1).copied();
            if end.is_some_and(|end| low + width > end) {
                break;
            }
            low -= offsets[i];
            let args = self.ir.op_args(op);
            a = args[args.len() - 1 - i];
        }
        (a, low)
    }

    pub(super) fn replicate(&mut self, a: ValueId, count: u32, at: Place<'_>) -> R<ValueId> {
        if count == 1 {
            return Ok(a);
        }
        let width = self.width(a).saturating_mul(count);
        match self.decided(OpKind::Replicate, [count, 0], width, &[a], at)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Replicate { a, count }, at),
        }
    }

    /// `a` with `width` bits: its low bits, or extended by its sign or by zeros.
    pub(super) fn resize(
        &mut self,
        a: ValueId,
        width: u32,
        signed: bool,
        at: Place<'_>,
    ) -> R<ValueId> {
        let own = self.width(a);
        if width <= own {
            return self.extract(a, 0, width, at);
        }
        let kind = if signed { OpKind::Sext } else { OpKind::Zext };
        match self.decided(kind, [0, 0], width, &[a], at)? {
            Some(value) => Ok(value),
            None => self.value(OpSpec::Ext { kind, a, width }, at),
        }
    }

    /// `a` shifted by `amount`, an unsigned number of any width. The op takes an amount of the
    /// width of `a`, so the high bits of a wider one are tested here.
    pub(super) fn shift(
        &mut self,
        kind: OpKind,
        a: ValueId,
        amount: ValueId,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (wa, wb) = (self.width(a), self.width(amount));
        let low = self.resize(amount, wa, false, at)?;
        let shifted = self.nary(kind, &[a, low], at)?;
        if wb <= wa {
            return Ok(shifted);
        }
        let high = self.extract(amount, wa, wb - wa, at)?;
        let is_out = self.nary(OpKind::OrR, &[high], at)?;
        let fill = if kind == OpKind::ShrS {
            let sign = self.extract(a, wa - 1, 1, at)?;
            self.replicate(sign, wa, at)?
        } else {
            self.number(0, wa, at)?
        };
        self.mux(is_out, [fill, shifted], at)
    }

    /// The word `a` as an array of elements of `elem` bits.
    pub(super) fn rows(&mut self, a: ValueId, elem: u32, at: Place<'_>) -> R<ValueId> {
        let to = Ty::Array {
            len: self.width(a) / elem,
            elem,
        };
        let op = self.ir.value_op(a);
        match self.ir.op_kind(op) {
            OpKind::Bitcast if self.ir.value_ty(self.ir.op_args(op)[0]) == to => {
                Ok(self.ir.op_args(op)[0])
            }
            _ => self.value(OpSpec::Bitcast { a, to }, at),
        }
    }

    /// The bits of an array as a word.
    pub(super) fn flat(&mut self, a: ValueId, at: Place<'_>) -> R<ValueId> {
        let to = Ty::Int(self.width(a));
        self.value(OpSpec::Bitcast { a, to }, at)
    }

    /// The casts of a cast back to the first type, each with the value that it gives back.
    pub(super) fn casts(&self) -> BTreeMap<ValueId, ValueId> {
        let source = |v: ValueId| {
            let op = self.ir.value_op(v);
            (self.ir.op_kind(op) == OpKind::Bitcast).then(|| self.ir.op_args(op)[0])
        };
        let ops = self.ir.ops_of(self.m).into_iter();
        let casts = ops.filter(|op| self.ir.op_kind(*op) == OpKind::Bitcast);
        let values = casts.map(|op| ValueId::new(self.ir.op_results(op).start));
        values
            .filter_map(|v| {
                let first = source(source(v)?)?;
                (self.ir.value_ty(first) == self.ir.value_ty(v)).then_some((v, first))
            })
            .collect()
    }

    /// The width of the elements when `v` has the bits of an array with elements of several bits.
    pub(super) fn view(&self, v: ValueId) -> Option<u32> {
        let op = self.ir.value_op(v);
        if self.ir.op_kind(op) != OpKind::Bitcast {
            return None;
        }
        match self.ir.value_ty(self.ir.op_args(op)[0]) {
            Ty::Array { elem, .. } if elem > 1 => Some(elem),
            _ => None,
        }
    }

    /// The word `a`, made of elements of `elem` bits, with `v` in the place of the one at `index`.
    /// An index past the last one changes nothing.
    pub(super) fn inject(
        &mut self,
        a: ValueId,
        elem: u32,
        (index, v): (ValueId, ValueId),
        at: Place<'_>,
    ) -> R<ValueId> {
        let a = self.rows(a, elem, at)?;
        let array = self.value(OpSpec::ArrayInject { a, i: index, v }, at)?;
        self.flat(array, at)
    }

    /// The word `a` with `v` in the place of its bits from bit `low` up.
    pub(super) fn replace(
        &mut self,
        a: ValueId,
        low: u32,
        v: ValueId,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (all, end) = (self.width(a), low + self.width(v));
        let mut parts = Vec::with_capacity(3);
        if end < all {
            parts.push(self.extract(a, end, all - end, at)?);
        }
        parts.push(v);
        if low > 0 {
            parts.push(self.extract(a, 0, low, at)?);
        }
        self.concat(&parts, at)
    }

    /// The word `base` with the bits of `new` in the place of its own from bit `start` up. Bits
    /// past the last one are dropped.
    ///
    /// The bits go there with a shift, and a shifted mask says which ones they are, so the logic
    /// is that of two shifters for a slice of any width.
    pub(super) fn put(&mut self, put: Put, at: Place<'_>) -> R<ValueId> {
        let Put {
            base, start, new, ..
        } = put;
        let (width, count) = (self.width(base), self.width(new));
        let ones = self.bits(count, |_| true, at)?;
        // A constant stays as narrow as the slice: the op is not folded.
        let mut moved = |a| {
            let kind = OpKind::Zext;
            let wide = self.value(OpSpec::Ext { kind, a, width }, at)?;
            self.shift(OpKind::Shl, wide, start, at)
        };
        let (mask, new) = (moved(ones)?, moved(new)?);
        let others = self.not(mask, at)?;
        // The result is a new value for every call, which stands for what it was made from.
        let mut pair = |kind, args: [ValueId; 2]| {
            let args = &args;
            self.value(OpSpec::Nary { kind, args }, at)
        };
        let kept = pair(OpKind::And, [base, others])?;
        let all = pair(OpKind::Or, [kept, new])?;
        self.puts.insert(all, put);
        Ok(all)
    }

    /// What [`Ops::put`] made `v` from.
    pub(super) fn put_in(&self, v: ValueId) -> Option<&Put> {
        self.puts.get(&v)
    }

    /// The element at `index` of `a`, which is made of elements of `elem` bits. An index past the
    /// last one gives an undefined value.
    pub(super) fn element(
        &mut self,
        a: ValueId,
        elem: u32,
        index: ValueId,
        at: Place<'_>,
    ) -> R<ValueId> {
        if elem == 1 {
            let spec = OpSpec::Shiftx {
                a,
                start: index,
                width: 1,
            };
            return self.value(spec, at);
        }
        let a = self.rows(a, elem, at)?;
        self.value(OpSpec::ArrayGet { a, i: index }, at)
    }

    /// `a`, a number without a sign, times `by`, with all its bits.
    pub(super) fn times(&mut self, a: ValueId, by: u32, at: Place<'_>) -> R<ValueId> {
        if by == 1 {
            return Ok(a);
        }
        let width = self.width(a) + by.ilog2() + 1;
        let (a, by) = (
            self.resize(a, width, false, at)?,
            self.number(by.into(), width, at)?,
        );
        self.nary(OpKind::Mul, &[a, by], at)
    }

    /// The bits of a constant, and nothing for any other value.
    pub(super) fn known(&self, v: ValueId) -> Option<Bits> {
        let op = self.ir.value_op(v);
        (self.ir.op_kind(op) == OpKind::Const).then(|| self.ir.const_bits(op))
    }

    pub(super) fn undef(&mut self, width: u32, at: Place<'_>) -> R<ValueId> {
        self.value(OpSpec::Undef { width }, at)
    }

    /// The low `width` bits of `v` in two's complement.
    pub(super) fn number(&mut self, v: i64, width: u32, at: Place<'_>) -> R<ValueId> {
        self.bits(width, |i| (v >> i.min(63)) & 1 == 1, at)
    }

    pub(super) fn bits(
        &mut self,
        width: u32,
        bit: impl Fn(u32) -> bool,
        at: Place<'_>,
    ) -> R<ValueId> {
        let bits = self.pack(width, bit)?;
        self.value(OpSpec::Const(&bits), at)
    }

    pub(super) fn pack(&mut self, width: u32, bit: impl Fn(u32) -> bool) -> R<Bits> {
        let mut words = vec![0u32; width.div_ceil(32) as usize];
        for i in (0..width).filter(|i| bit(*i)) {
            words[(i / 32) as usize] |= 1 << (i % 32);
        }
        self.done(Bits::from_words(width, &words))
    }

    /// The constant of these cells of a static value, the lowest first, of which there is at least
    /// one. A metavalue is undefined (IEEE 1076-2008 16.8.2.4.9).
    pub(super) fn constant(&mut self, cells: &[u8], at: Place<'_>) -> R<ValueId> {
        self.runs(cells, true, at)
    }

    fn runs(&mut self, cells: &[u8], is_static: bool, at: Place<'_>) -> R<ValueId> {
        let mut parts = Vec::new();
        for run in cells.chunk_by(|a, b| is_meta(*a) == is_meta(*b)) {
            let width = u32::try_from(run.len()).map_err(|_| Stop)?;
            let value = if is_meta(run[0]) {
                self.undef(width, at)?
            } else {
                self.bits(width, |i| is_one(run[i as usize]), at)?
            };
            if is_static {
                self.has_odd |= !run.iter().all(|c| is_plain(*c));
                self.fixed.insert(value, run.into());
            } else if traits(run) != 0 {
                self.hidden.insert(value, traits(run));
            }
            parts.push(value);
        }
        parts.reverse();
        self.concat(&parts, at)
    }

    /// The bits of a signal that these cells are the value of. A reader of a signal sees what the
    /// hardware has, so no cell is static there.
    pub(super) fn driven(&mut self, cells: &[u8], at: Place<'_>) -> R<ValueId> {
        self.runs(cells, false, at)
    }

    /// Whether a value of the module can have a cell that its bits do not hold.
    pub(super) fn has_odd(&self) -> bool {
        self.has_odd
    }

    /// The cells of `v`, the lowest first, if it is a static constant that no move made.
    pub(super) fn fixed(&self, v: ValueId) -> Option<&[u8]> {
        self.fixed.get(&v).map(|c| &**c)
    }

    /// Whether `v` is a static constant with such a cell.
    fn is_odd(&self, v: ValueId) -> bool {
        self.has_odd && (self.fixed.get(&v)).is_some_and(|c| !c.iter().all(|c| is_plain(*c)))
    }

    /// `v` with other static cells. `cells` are those of `v`, and `new` gives the one in place of
    /// each that is not driven.
    pub(super) fn mapped(
        &mut self,
        v: ValueId,
        cells: &[u8],
        new: impl Fn(u8) -> u8,
        at: Place<'_>,
    ) -> R<ValueId> {
        let to = |c: u8| if c == DRIVEN { c } else { new(c) };
        let mut parts = Vec::new();
        let mut low = 0;
        for run in cells.chunk_by(|a, b| (to(*a) == *a) == (to(*b) == *b)) {
            let width = u32::try_from(run.len()).map_err(|_| Stop)?;
            parts.push(if to(run[0]) == run[0] {
                self.extract(v, low, width, at)?
            } else {
                let cells: Vec<u8> = run.iter().map(|c| to(*c)).collect();
                self.constant(&cells, at)?
            });
            low += width;
        }
        parts.reverse();
        self.concat(&parts, at)
    }

    /// The cells of `v`, the lowest first. Each is that of the static constant that an op moved
    /// there, or [`DRIVEN`].
    pub(super) fn cells(&self, v: ValueId) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.width(v) as usize);
        for Leaf { of, low, width } in self.leaves(v, |v| v) {
            match of.and_then(|v| self.fixed.get(&v)) {
                Some(cells) => out.extend_from_slice(&cells[low as usize..(low + width) as usize]),
                None => out.extend(std::iter::repeat_n(DRIVEN, width as usize)),
            }
        }
        out
    }

    /// Whether `v` is a static value without bits, such as `'X'`.
    pub(super) fn is_undefined(&self, v: ValueId) -> bool {
        self.ir.op_kind(self.ir.value_op(v)) == OpKind::Undef && self.fixed.contains_key(&v)
    }

    /// The bits that the moves in `v` bring there, the lowest first. `next` gives what stands for
    /// a value, which is the value itself if nothing does.
    pub(super) fn leaves(&self, v: ValueId, next: impl Fn(ValueId) -> ValueId) -> Vec<Leaf> {
        let mut out = Vec::new();
        // The parts that are left, the lowest on top, each with how many values it was followed
        // through that another one stands for. A signal can have a part of itself as its value.
        let whole = Leaf {
            of: Some(v),
            low: 0,
            width: self.width(v),
        };
        let mut todo = vec![(whole, 0)];
        while let Some((leaf, depth)) = todo.pop() {
            let Leaf { of, low, width } = leaf;
            let Some(v) = of.filter(|v| !self.fixed.contains_key(v)) else {
                out.push(leaf);
                continue;
            };
            let other = next(v);
            if other != v && depth < LOOK {
                let of = Some(other);
                todo.push((Leaf { of, ..leaf }, depth + 1));
                continue;
            }
            let op = self.ir.value_op(v);
            let args = self.ir.op_args(op);
            let mut parts = Vec::new();
            match self.ir.op_kind(op) {
                OpKind::Extract => parts.push(Leaf {
                    of: Some(args[0]),
                    low: low + self.ir.op_attr(op)[0],
                    width,
                }),
                OpKind::Concat => {
                    let (mut at, end) = (0, low + width);
                    for &arg in args.iter().rev() {
                        let top = at + self.width(arg);
                        let (from, to) = (low.max(at), end.min(top));
                        if from < to {
                            parts.push(Leaf {
                                of: Some(arg),
                                low: from - at,
                                width: to - from,
                            });
                        }
                        at = top;
                    }
                }
                kind @ (OpKind::Replicate | OpKind::Sext | OpKind::Zext) => {
                    let (a, own) = (args[0], self.width(args[0]));
                    let (mut at, end) = (low, low + width);
                    while at < end {
                        let (of, low, width) = match kind {
                            OpKind::Replicate => {
                                (Some(a), at % own, (own - at % own).min(end - at))
                            }
                            _ if at < own => (Some(a), at, own.min(end) - at),
                            OpKind::Sext => (Some(a), own - 1, 1),
                            _ => (None, 0, end - at),
                        };
                        parts.push(Leaf { of, low, width });
                        at += width;
                    }
                }
                _ => out.push(leaf),
            }
            todo.extend(parts.into_iter().rev().map(|part| (part, depth)));
        }
        out
    }
}
