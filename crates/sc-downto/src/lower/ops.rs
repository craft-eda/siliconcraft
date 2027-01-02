//! Calls and the predefined operators (IEEE 1076-2008 9.2).

use downto::design::{BaseType, BinaryOp, Call, Callee, ExprId, Operation, TypeId, UnaryOp};
use sc_word::{OpKind, Pred, ValueId};
use std::rc::Rc;

use super::emit::{DRIVEN, Place, is_meta, is_one};
use super::expr::{Node, Val};
use super::shape::{Entry, Shape};
use super::unit::{Body, boolean};
use super::{R, Stop};
use crate::NoteKind;
use crate::vhdl::{Class, Dim, LOGIC_ANY, LOGIC_ONE, LOGIC_ZERO, Relation, Shift};

/// A logical operator: the op and whether its result is inverted.
pub(super) type Logic = (OpKind, bool);

impl Relation {
    fn pred(self, signed: bool) -> Pred {
        match (self, signed) {
            (Self::Eq, _) => Pred::Eq,
            (Self::Ne, _) => Pred::Ne,
            (Self::Lt, false) => Pred::Ult,
            (Self::Le, false) => Pred::Ule,
            (Self::Gt, false) => Pred::Ugt,
            (Self::Ge, false) => Pred::Uge,
            (Self::Lt, true) => Pred::Slt,
            (Self::Le, true) => Pred::Sle,
            (Self::Gt, true) => Pred::Sgt,
            (Self::Ge, true) => Pred::Sge,
        }
    }
}

/// Why a comparison with a weak value has no result.
const WEAK: &str = "comparison of 'L' or 'H' with an element that counts as driven, as every \
                    result of a signal, a choice or an operation does";

/// How the elements at one place of two values compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pair {
    Same,
    Different,
    /// Their bits decide.
    Bits,
    /// The bits of the hardware do not say it.
    Unknown,
}

/// Two elements for the predefined `=`, which compares the values of the type (IEEE 1076-2008
/// 9.2.3). A static metavalue differs from every driven element (16.8.2.4.4).
fn equal_pair(x: u8, y: u8) -> Pair {
    match (x, y) {
        (DRIVEN, DRIVEN) => Pair::Bits,
        (DRIVEN, p) | (p, DRIVEN) if is_meta(p) => Pair::Different,
        (DRIVEN, LOGIC_ZERO | LOGIC_ONE) | (LOGIC_ZERO | LOGIC_ONE, DRIVEN) => Pair::Bits,
        // The hardware has one value for the weak and the strong one.
        (DRIVEN, _) | (_, DRIVEN) => Pair::Unknown,
        _ if x == y => Pair::Same,
        _ => Pair::Different,
    }
}

/// Two elements for `?=` and `std_match`, where `'-'` matches any value and a weak value the
/// strong one (IEEE 1076-2008 9.2.3, 16.8.3).
fn match_pair(x: u8, y: u8) -> Pair {
    if x == LOGIC_ANY || y == LOGIC_ANY {
        Pair::Same
    } else if is_meta(x) || is_meta(y) {
        Pair::Unknown
    } else {
        Pair::Bits
    }
}

/// The value of an operator on one bit.
fn logic_of(op: BinaryOp) -> Option<Logic> {
    Some(match op {
        BinaryOp::And => (OpKind::And, false),
        BinaryOp::Or => (OpKind::Or, false),
        BinaryOp::Nand => (OpKind::And, true),
        BinaryOp::Nor => (OpKind::Or, true),
        BinaryOp::Xor => (OpKind::Xor, false),
        BinaryOp::Xnor => (OpKind::Xor, true),
        _ => return None,
    })
}

impl Body<'_, '_> {
    /// The value of a call, which has the type `ty`.
    pub(super) fn call(&mut self, call: &Call, ty: TypeId, at: Place<'_>) -> R<Val> {
        let operation = match &call.callee {
            Callee::Operation(operation) => operation,
            Callee::Subprogram(_) => return self.refuse(at, "call of a user subprogram"),
            Callee::Unknown(unknown) => {
                let why = self.explanation(*unknown);
                return self.refuse(at, why);
            }
        };
        let Some(ids) = call.arguments.iter().copied().collect::<Option<Vec<_>>>() else {
            return self.refuse(at, "call with an open parameter");
        };
        let mut args = Vec::with_capacity(ids.len());
        for id in &ids {
            args.push(self.get(*id)?);
        }
        match (operation, &*args) {
            (Operation::Unary(op), [a]) => self.unary(*op, a, at),
            (Operation::Binary(BinaryOp::Concat), [a, b]) => {
                self.concat([a, b], [ids[0], ids[1]], ty, at)
            }
            (Operation::Binary(op), [a, b]) => self.binary(*op, [a, b], ty, at),
            (Operation::Predefined(name), [a, b])
                if matches!(name.as_str(), "minimum" | "maximum") =>
            {
                self.extreme(name.as_str() == "maximum", false, [a, b], at)
            }
            (Operation::Attribute { attribute, .. }, [a])
                if matches!(attribute.as_str(), "pos" | "val") =>
            {
                self.position(a, attribute.as_str(), ty, at)
            }
            (Operation::Attribute { attribute, .. }, _) => {
                self.refuse(at, format!("attribute function `{attribute}`"))
            }
            (Operation::Predefined(name), _) => {
                self.refuse(at, format!("predefined function `{name}`"))
            }
            (
                Operation::Package {
                    declaration,
                    result,
                    ..
                },
                _,
            ) => self.package(*declaration, result.is_some(), (&args, ty), at),
            (Operation::Unary(_) | Operation::Binary(_), _) => {
                self.refuse(at, "operator with a wrong number of operands")
            }
        }
    }

    /// `T'pos(x)` and `T'val(x)`: the bits of an enumeration are its position numbers.
    fn position(&mut self, val: &Val, attribute: &str, ty: TypeId, at: Place<'_>) -> R<Val> {
        let result = self.typed(ty, None, at)?;
        let is_logic = |s: &Shape| matches!(s, Shape::Scalar(s) if s.class == Class::Logic);
        if is_logic(&val.shape) || is_logic(&result) {
            return self.refuse(at, format!("attribute `{attribute}` of std_ulogic"));
        }
        self.fit_to(val, &result, at)
    }

    /// The value of a condition.
    pub(super) fn truth(&self, v: ValueId) -> Val {
        self.val(v, boolean())
    }

    /// A condition that the constants decide. The note says so where a metavalue does.
    pub(super) fn decided(&mut self, v: bool, is_meta: bool, at: Place<'_>) -> Val {
        if is_meta {
            let text = format!("a comparison with a metavalue is always {v}");
            self.log.note(NoteKind::Comparison, at, text);
        }
        Val::new(Node::Number(v.into()), boolean())
    }

    pub(super) fn unary(&mut self, op: UnaryOp, a: &Val, at: Place<'_>) -> R<Val> {
        let is_integer = matches!(&*a.shape, Shape::Scalar(s) if s.class == Class::Integer);
        match op {
            UnaryOp::Condition => {
                // `'1'` and `'H'` give true (IEEE 1076-2008 9.2.9).
                if let Some([cell]) = self.odd_cells(a).as_deref() {
                    let (one, meta) = (is_one(*cell), is_meta(*cell));
                    return Ok(self.decided(one, meta, at));
                }
                let mut word = self.word_of(a, at)?;
                if let Some(meta) = self.has_meta_now(&[a], at)? {
                    word = self.without(word, meta, at)?;
                }
                Ok(self.truth(word))
            }
            UnaryOp::Not => self.not(a, at),
            UnaryOp::Plus => Ok(a.clone()),
            UnaryOp::Minus if is_integer => self.negated(a, 32, at),
            UnaryOp::Abs if is_integer => self.magnitude(a, 32, at),
            UnaryOp::Minus | UnaryOp::Abs => self.refuse(at, "sign operator of this type"),
            UnaryOp::And => self.reduce((OpKind::AndR, false), a, at),
            UnaryOp::Or => self.reduce((OpKind::OrR, false), a, at),
            UnaryOp::Nand => self.reduce((OpKind::AndR, true), a, at),
            UnaryOp::Nor => self.reduce((OpKind::OrR, true), a, at),
            UnaryOp::Xor => self.reduce((OpKind::XorR, false), a, at),
            UnaryOp::Xnor => self.reduce((OpKind::XorR, true), a, at),
        }
    }

    pub(super) fn not(&mut self, a: &Val, at: Place<'_>) -> R<Val> {
        if matches!(a.node, Node::Null) {
            return Ok(a.clone());
        }
        let word = self.operand(a, at)?;
        let word = self.ops.not(word, at)?;
        Ok(Val {
            loose: a.loose,
            ..self.val(word, Rc::clone(&a.shape))
        })
    }

    pub(super) fn reduce(&mut self, (op, inverted): Logic, a: &Val, at: Place<'_>) -> R<Val> {
        let Shape::Vector { elem, .. } = &*a.shape else {
            return self.refuse(at, "reduction of a value that is no vector");
        };
        let shape = Rc::new(Shape::bit(*elem));
        if matches!(a.node, Node::Null) {
            // `and` of no element is '1', and `or` and `xor` are '0' (IEEE 1076-2008 9.2.2).
            let value = (op == OpKind::AndR) != inverted;
            let word = self.ops.number(value.into(), 1, at)?;
            return Ok(self.val(word, shape));
        }
        let word = self.operand(a, at)?;
        let mut word = self.ops.nary(op, &[word], at)?;
        if inverted {
            word = self.ops.not(word, at)?;
        }
        Ok(self.val(word, shape))
    }

    /// `a` with `width` bits as a number with a sign, in the shape of `a`.
    fn wide(a: &Val, width: u32) -> Rc<Shape> {
        Rc::new(match &*a.shape {
            Shape::Scalar(_) => Shape::integer(width, true),
            other => other.resized(width),
        })
    }

    /// `-a` with at least `width` bits.
    pub(super) fn negated(&mut self, a: &Val, width: u32, at: Place<'_>) -> R<Val> {
        let own = a.shape.width() + u32::from(!a.shape.is_signed());
        let width = width.max(own);
        let word = self.fit(a, width, at)?;
        let word = self.ops.nary(OpKind::Neg, &[word], at)?;
        Ok(self.val(word, Self::wide(a, width)))
    }

    /// `abs a`: the negated value when `a` is negative.
    pub(super) fn magnitude(&mut self, a: &Val, width: u32, at: Place<'_>) -> R<Val> {
        if !a.shape.is_signed() {
            return Ok(a.clone());
        }
        let negated = self.negated(a, width, at)?;
        let width = negated.shape.width();
        let plain = self.fit(a, width, at)?;
        let sign = self.ops.extract(plain, width - 1, 1, at)?;
        let other = self.word_of(&negated, at)?;
        let word = self.ops.mux(sign, [other, plain], at)?;
        Ok(self.val(word, Rc::clone(&negated.shape)))
    }

    /// `minimum` and `maximum` of two values that `<` compares, as numbers or in the predefined
    /// order. The result is one of the operands, so its index range is that of either.
    pub(super) fn extreme(
        &mut self,
        is_max: bool,
        are_numbers: bool,
        [x, y]: [&Val; 2],
        at: Place<'_>,
    ) -> R<Val> {
        for val in [x, y] {
            self.no_choice("minimum or maximum of", val, &[], at)?;
        }
        let less = if are_numbers {
            self.compare(Relation::Lt, x, y, at)?
        } else {
            self.order(Relation::Lt, [x, y], at)?
        };
        // The result has the width that holds both operands.
        let (sx, sy) = (x.shape.is_signed(), y.shape.is_signed());
        let width = x.shape.width().max(y.shape.width()) + u32::from(sx != sy);
        let mut words = [self.fit(x, width, at)?, self.fit(y, width, at)?];
        if is_max {
            words.reverse();
        }
        let word = self.ops.mux(less, words, at)?;
        let shape = match &*x.shape {
            Shape::Scalar(s) => Shape::Scalar(super::shape::Scalar {
                width,
                signed: sx || sy,
                ..*s
            }),
            other => match x.shape.dim() {
                Some(dim) if dim.len == width => other.clone(),
                _ => other.resized(width),
            },
        };
        let loose = x.loose || y.loose || x.shape.dim() != y.shape.dim();
        Ok(Val {
            loose,
            ..self.val(word, Rc::new(shape))
        })
    }

    /// `a op b`, with the bit of `b` for each element of `a` when `b` is a scalar and `a` is an
    /// array, and the other way round. The result has the index range of the array on the left.
    pub(super) fn logical(
        &mut self,
        (op, inverted): Logic,
        [a, b]: [&Val; 2],
        at: Place<'_>,
    ) -> R<Val> {
        let (len, of) = match (&*a.shape, &*b.shape) {
            (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) => {
                if l.len != r.len {
                    let text = format!(
                        "logical operator on arrays of length {} and {}",
                        l.len, r.len
                    );
                    return self.refuse(at, text);
                }
                (l.len, a)
            }
            (Shape::Vector { dim, .. }, Shape::Scalar(_)) => (dim.len, a),
            (Shape::Scalar(_), Shape::Vector { dim, .. }) => (dim.len, b),
            (Shape::Scalar(_), Shape::Scalar(_)) => (1, a),
            _ => return self.refuse(at, "logical operator on composite values"),
        };
        if len == 0 {
            return Ok(of.clone());
        }
        let mut sides = [None, None];
        for (side, val) in sides.iter_mut().zip([a, b]) {
            let mut word = self.operand(val, at)?;
            if matches!(&*val.shape, Shape::Scalar(_)) {
                word = self.ops.replicate(word, len, at)?;
            }
            *side = Some(word);
        }
        let [Some(x), Some(y)] = sides else {
            return Err(Stop);
        };
        let mut word = self.ops.nary(op, &[x, y], at)?;
        if inverted {
            word = self.ops.not(word, at)?;
        }
        Ok(Val {
            loose: of.loose,
            ..self.val(word, Rc::clone(&of.shape))
        })
    }

    /// `a relation b` on the numbers that the operands hold, at a width that holds both.
    pub(super) fn compare(
        &mut self,
        relation: Relation,
        a: &Val,
        b: &Val,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (wa, wb) = (a.shape.width(), b.shape.width());
        let (sa, sb) = (a.shape.is_signed(), b.shape.is_signed());
        let width = if sa == sb {
            wa.max(wb)
        } else {
            (wa + u32::from(!sa)).max(wb + u32::from(!sb))
        };
        let (a, b) = (self.fit(a, width, at)?, self.fit(b, width, at)?);
        self.ops.icmp(relation.pred(sa || sb), [a, b], at)
    }

    /// The predefined order. That of arrays compares the elements from the left, so bits compare
    /// as an unsigned number whatever the type (IEEE 1076-2008 9.2.3). A static metavalue in an
    /// operand is an error (16.8.2.4.4).
    fn order(&mut self, relation: Relation, [a, b]: [&Val; 2], at: Place<'_>) -> R<ValueId> {
        if self.odd_cells(a).is_some() || self.odd_cells(b).is_some() {
            return self.refuse(at, "order of a value other than '0' and '1'");
        }
        for val in [a, b] {
            self.no_choice("order of", val, &[], at)?;
        }
        match (&*a.shape, &*b.shape) {
            (Shape::Scalar(_), Shape::Scalar(_)) => self.compare(relation, a, b, at),
            (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) => {
                // A null array is less than any other one.
                if l.len == 0 || r.len == 0 {
                    let [a, b] = [l, r].map(|dim| Val::integer(dim.len.into()));
                    return self.compare(relation, &a, &b, at);
                }
                if l.len != r.len {
                    return self.refuse(at, "order of arrays of different length");
                }
                let (a, b) = (self.word_of(a, at)?, self.word_of(b, at)?);
                self.ops.icmp(relation.pred(false), [a, b], at)
            }
            _ => self.refuse(at, "order of arrays of elements with several bits"),
        }
    }

    fn binary(&mut self, op: BinaryOp, [a, b]: [&Val; 2], ty: TypeId, at: Place<'_>) -> R<Val> {
        if let Some(logic) = logic_of(op) {
            return self.logical(logic, [a, b], at);
        }
        let relation = match op {
            BinaryOp::Lt | BinaryOp::MatchLt => Relation::Lt,
            BinaryOp::Le | BinaryOp::MatchLe => Relation::Le,
            BinaryOp::Gt | BinaryOp::MatchGt => Relation::Gt,
            _ => Relation::Ge,
        };
        match op {
            BinaryOp::Eq | BinaryOp::Ne => self.equality(op == BinaryOp::Eq, [a, b], at),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let word = self.order(relation, [a, b], at)?;
                Ok(self.truth(word))
            }
            BinaryOp::MatchEq | BinaryOp::MatchNe => {
                let val = self.matching((op == BinaryOp::MatchEq, false), [a, b], at)?;
                self.as_type(&val, ty, at)
            }
            BinaryOp::MatchLt | BinaryOp::MatchLe | BinaryOp::MatchGt | BinaryOp::MatchGe => {
                for val in [a, b] {
                    self.no_choice("order of", val, &[], at)?;
                }
                let word = self.compare(relation, a, b, at)?;
                let val = self.truth(word);
                self.as_type(&val, ty, at)
            }
            BinaryOp::Sll => self.shift(Shift::Left, a, b, at),
            BinaryOp::Srl => self.shift(Shift::Right, a, b, at),
            BinaryOp::Rol => self.shift(Shift::RotateLeft, a, b, at),
            BinaryOp::Ror => self.shift(Shift::RotateRight, a, b, at),
            // They fill with the last element, not with '0' (IEEE 1076-2008 9.2.4).
            BinaryOp::Sla | BinaryOp::Sra => {
                self.refuse(at, "predefined arithmetic shift of an array")
            }
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::Rem
            | BinaryOp::Pow => self.integer_op(op, [a, b], at),
            _ => self.refuse(at, "operator"),
        }
    }

    /// The result of a relation in the type `ty`: `std_ulogic`, `bit` or `boolean`.
    pub(super) fn as_type(&mut self, val: &Val, ty: TypeId, at: Place<'_>) -> R<Val> {
        let shape = self.typed(ty, None, at)?;
        self.fit_to(val, &shape, at)
    }

    /// The predefined `=` and `/=` of any type.
    fn equality(&mut self, is_equal: bool, [a, b]: [&Val; 2], at: Place<'_>) -> R<Val> {
        let relation = if is_equal { Relation::Eq } else { Relation::Ne };
        // Arrays of different length differ, and two null arrays are equal (IEEE 1076-2008
        // 9.2.3).
        if a.len() != b.len() {
            return Ok(self.decided(!is_equal, false, at));
        }
        if a.shape.width() == 0 && b.shape.width() == 0 {
            return Ok(self.decided(is_equal, false, at));
        }
        let is_number = |v: &Val| matches!(&*v.shape, Shape::Scalar(s) if s.class != Class::Logic);
        if is_number(a) && is_number(b) {
            let word = self.compare(relation, a, b, at)?;
            return Ok(self.truth(word));
        }
        if !a.shape.is_same(&b.shape) {
            return self.refuse(at, "equality of values of different composite types");
        }
        if let Some(val) = self.equality_now(is_equal, [a, b], at)? {
            return Ok(val);
        }
        let words = [self.word_of(a, at)?, self.word_of(b, at)?];
        if self.odd_cells(a).is_none() && self.odd_cells(b).is_none() {
            let word = self.ops.icmp(relation.pred(false), words, at)?;
            return Ok(self.truth(word));
        }
        self.equal_bits(is_equal, words, at)
    }

    /// `=` or `/=` of two values with the bits `x` and `y`, of which each element is static or
    /// driven.
    pub(super) fn equal_bits(
        &mut self,
        is_equal: bool,
        [x, y]: [ValueId; 2],
        at: Place<'_>,
    ) -> R<Val> {
        let relation = if is_equal { Relation::Eq } else { Relation::Ne };
        let (cells_a, cells_b) = (self.ops.cells(x), self.ops.cells(y));
        let has_meta = cells_a.iter().chain(&cells_b).any(|c| is_meta(*c));
        let pairs: Vec<Pair> = (cells_a.iter().zip(&cells_b))
            .map(|(x, y)| equal_pair(*x, *y))
            .collect();
        if pairs.contains(&Pair::Different) {
            return Ok(self.decided(!is_equal, has_meta, at));
        }
        // The same metavalue on both sides: the values of the type are equal, and the relation is
        // false for a synthesis tool (IEEE 1076-2008 16.8.2.4.4) unless both sides are static.
        let is_static = !cells_a.contains(&DRIVEN) && !cells_b.contains(&DRIVEN);
        if has_meta && !is_static {
            return self.refuse(
                at,
                "comparison of two values with the same metavalue in them",
            );
        }
        if pairs.contains(&Pair::Unknown) {
            return self.refuse(at, WEAK);
        }
        self.masked(relation, [(x, &cells_a), (y, &cells_b)], &pairs, at)
    }

    /// `=` or `/=` of the elements that [`Pair::Bits`] says; the others are the same. Each side is
    /// its bits with its cells.
    fn masked(
        &mut self,
        relation: Relation,
        sides: [(ValueId, &[u8]); 2],
        pairs: &[Pair],
        at: Place<'_>,
    ) -> R<Val> {
        if !pairs.contains(&Pair::Bits) {
            return Ok(self.decided(relation == Relation::Eq, false, at));
        }
        let mut words = sides.map(|s| s.0);
        if !pairs.iter().all(|p| *p == Pair::Bits) {
            let width = self.ops.width(words[0]);
            let is_kept = |i: u32| pairs[i as usize] == Pair::Bits;
            for (word, cells) in words.iter_mut().zip(sides.map(|s| s.1)) {
                *word = if cells.contains(&DRIVEN) {
                    let mask = self.ops.bits(width, is_kept, at)?;
                    self.ops.nary(OpKind::And, &[*word, mask], at)?
                } else {
                    let bit = |i: u32| is_kept(i) && is_one(cells[i as usize]);
                    self.ops.bits(width, bit, at)?
                };
            }
        }
        let word = self.ops.icmp(relation.pred(false), words, at)?;
        Ok(self.truth(word))
    }

    /// `?=` and `?/=` of two values of one length, as a condition, or `std_match` if `is_function`.
    pub(super) fn matching(
        &mut self,
        (is_equal, is_function): (bool, bool),
        [a, b]: [&Val; 2],
        at: Place<'_>,
    ) -> R<Val> {
        let width = a.shape.width();
        let is_flat = |v: &Val| matches!(&*v.shape, Shape::Scalar(_) | Shape::Vector { .. });
        if !is_flat(a) || !is_flat(b) || width != b.shape.width() || width == 0 {
            let text = "matching relation of arrays of different or no length";
            return self.refuse(at, text);
        }
        let relation = if is_equal { Relation::Eq } else { Relation::Ne };
        let (x, y) = (self.word_of(a, at)?, self.word_of(b, at)?);
        let has_choice = self.has_choice(a) || self.has_choice(b);
        if !has_choice && self.odd_cells(a).is_none() && self.odd_cells(b).is_none() {
            let word = self.ops.icmp(relation.pred(false), [x, y], at)?;
            return Ok(self.truth(word));
        }
        let (cells_a, cells_b) = (self.ops.cells(x), self.ops.cells(y));
        let pairs: Vec<Pair> = (cells_a.iter().zip(&cells_b))
            .map(|(x, y)| match_pair(*x, *y))
            .collect();
        if pairs.contains(&Pair::Unknown) {
            return self.refuse(at, "matching relation with a metavalue other than '-'");
        }
        let free = |i: u32| pairs[i as usize] == Pair::Same;
        if let Some(val) = self.matching_now((is_equal, is_function), [a, b], free, at)? {
            return Ok(val);
        }
        self.masked(relation, [(x, &cells_a), (y, &cells_b)], &pairs, at)
    }

    /// A shift of `val` by `count` places. The result has the index range of `val`.
    pub(super) fn shift(&mut self, shift: Shift, val: &Val, count: &Val, at: Place<'_>) -> R<Val> {
        let Shape::Vector { dim, .. } = &*val.shape else {
            return self.refuse(at, "shift of a value that is no vector");
        };
        let len = dim.len;
        if len == 0 {
            return Ok(val.clone());
        }
        let word = if let Node::Number(n) = count.node {
            let shift = if n < 0 { shift.reversed() } else { shift };
            self.moved(shift, val, n.unsigned_abs(), at)?
        } else {
            let a = self.operand(val, at)?;
            let amount = self.operand(count, at)?;
            let forward = self.shifted(shift, a, amount, at)?;
            if count.shape.is_signed() {
                let width = self.ops.width(amount);
                let sign = self.ops.extract(amount, width - 1, 1, at)?;
                let other = self.ops.nary(OpKind::Neg, &[amount], at)?;
                let back = self.shifted(shift.reversed(), a, other, at)?;
                self.ops.mux(sign, [back, forward], at)?
            } else {
                forward
            }
        };
        Ok(Val {
            loose: val.loose,
            ..Val::new(Node::Word(word), Rc::clone(&val.shape))
        })
    }

    /// `a` after a shift by the unsigned number `amount`.
    fn shifted(&mut self, shift: Shift, a: ValueId, amount: ValueId, at: Place<'_>) -> R<ValueId> {
        let kind = match shift {
            Shift::Left | Shift::LeftSigned | Shift::RotateLeft => OpKind::Shl,
            Shift::Right | Shift::RotateRight => OpKind::ShrU,
            Shift::RightSigned => OpKind::ShrS,
        };
        if !matches!(shift, Shift::RotateLeft | Shift::RotateRight) {
            return self.ops.shift(kind, a, amount, at);
        }
        let len = self.ops.width(a);
        let twice = self.ops.concat(&[a, a], at)?;
        let amount = self.modulo(amount, len, at)?;
        let twice = self.ops.shift(kind, twice, amount, at)?;
        let low = if shift == Shift::RotateLeft { len } else { 0 };
        self.ops.extract(twice, low, len, at)
    }

    /// The unsigned number `a mod n`.
    fn modulo(&mut self, a: ValueId, n: u32, at: Place<'_>) -> R<ValueId> {
        let width = self.ops.width(a);
        if n.is_power_of_two() {
            let bits = n.trailing_zeros().max(1);
            let low = self.ops.extract(a, 0, bits.min(width), at)?;
            return if n == 1 {
                self.ops.number(0, 1, at)
            } else {
                Ok(low)
            };
        }
        let wide = width.max(32 - n.leading_zeros());
        let a = self.ops.resize(a, wide, false, at)?;
        let n = self.ops.number(n.into(), wide, at)?;
        self.ops.nary(OpKind::ModU, &[a, n], at)
    }

    /// The bits of `val` after a shift by `n` places, which moves the elements.
    fn moved(&mut self, shift: Shift, val: &Val, n: u64, at: Place<'_>) -> R<ValueId> {
        let len = val.shape.width();
        let a = self.word_of(val, at)?;
        let rotation = || u32::try_from(n % u64::from(len)).unwrap_or(0);
        let places = u32::try_from(n).map_or(len, |n| n.min(len));
        let (low, kept, fill) = match shift {
            Shift::RotateLeft | Shift::RotateRight => {
                let n = rotation();
                // The lowest `cut` bits become the highest.
                let cut = if shift == Shift::RotateRight {
                    n
                } else {
                    len - n
                };
                if n == 0 {
                    return Ok(a);
                }
                let low = self.ops.extract(a, 0, cut, at)?;
                let high = self.ops.extract(a, cut, len - cut, at)?;
                return self.ops.concat(&[low, high], at);
            }
            _ if places == 0 => return Ok(a),
            Shift::Left | Shift::LeftSigned => (0, len - places, None),
            Shift::Right => (places, len - places, None),
            Shift::RightSigned => (places, len - places, Some(len - 1)),
        };
        let fill = match fill {
            Some(sign) => {
                let sign = self.ops.extract(a, sign, 1, at)?;
                self.ops.replicate(sign, places, at)?
            }
            None => self.ops.number(0, places, at)?,
        };
        if kept == 0 {
            return Ok(fill);
        }
        let rest = self.ops.extract(a, low, kept, at)?;
        let is_left = low == 0;
        let parts = if is_left { [rest, fill] } else { [fill, rest] };
        self.ops.concat(&parts, at)
    }

    /// `a & b` (IEEE 1076-2008 9.2.5).
    fn concat(&mut self, vals: [&Val; 2], ids: [ExprId; 2], ty: TypeId, at: Place<'_>) -> R<Val> {
        let base = self.word.ty(self.du, ty).base;
        let element = match self.types.get(ty.index()) {
            Some(Entry::Open { elem, .. }) => Rc::clone(elem),
            Some(Entry::Known(shape)) => shape.element().ok_or(Stop)?,
            Some(Entry::Bad(why)) => {
                let why = why.clone();
                return self.refuse(at, why);
            }
            None => return Err(Stop),
        };
        // An operand of the type of the result is an array, any other one an element.
        let is_array = ids.map(|id| self.base(id) == base);
        let mut len = 0u32;
        for (val, is_array) in vals.iter().zip(is_array) {
            len = len.saturating_add(if is_array { val.len().ok_or(Stop)? } else { 1 });
        }
        if len == 0 {
            return Ok(vals[1].clone());
        }
        let own = self.first_range(ty, len, at)?;
        let shape = self.typed(ty, own, at)?;
        if shape.dim().map(|d| d.len) != Some(len) {
            return self.refuse(
                at,
                "concatenation whose length differs from that of its type",
            );
        }
        // The left operand is in the high bits of a vector and in the low bits of any other
        // array.
        let mut parts = Vec::with_capacity(2);
        for (val, is_array) in vals.into_iter().zip(is_array) {
            let of = if is_array {
                let len = val.len().ok_or(Stop)?;
                super::shape::array(&element, shape.is_signed(), Dim::down(len))
                    .or_else(|e| self.refuse(at, e))?
            } else {
                Rc::clone(&element)
            };
            let val = self.fit_to(val, &of, at)?;
            if of.width() > 0 {
                parts.push(self.sized(&val, &of, at)?);
            }
        }
        if parts.is_empty() {
            return Ok(Val::new(Node::Null, shape));
        }
        if !matches!(&*shape, Shape::Vector { .. }) {
            parts.reverse();
        }
        let word = self.ops.concat(&parts, at)?;
        Ok(Val::new(Node::Word(word), shape))
    }

    fn base(&self, id: ExprId) -> BaseType {
        let ty = self.word.exprs[id.index()].ty;
        self.word.ty(self.du, ty).base
    }

    /// The index range of a new value of an array type with an open range: it begins at the left
    /// bound of the index subtype.
    fn first_range(&mut self, ty: TypeId, len: u32, at: Place<'_>) -> R<Option<Dim>> {
        let Some(Entry::Open {
            first: (left, is_down),
            ..
        }) = self.types.get(ty.index())
        else {
            return Ok(None);
        };
        let last = i64::from(len) - 1;
        let (left, right) = (*left, if *is_down { left - last } else { left + last });
        match (i32::try_from(left), i32::try_from(right)) {
            (Ok(left), Ok(right)) => Ok(Some(Dim { left, right, len })),
            _ => self.refuse(at, "array with an index above 32 bits"),
        }
    }

    /// An operator of an integer type at 32 bits, or at the width of a wider operand. A result
    /// outside the type is an error of the VHDL design, so no bit of a right result is lost.
    fn integer_op(&mut self, op: BinaryOp, [a, b]: [&Val; 2], at: Place<'_>) -> R<Val> {
        let is_integer =
            |v: &Val| matches!(&*v.shape, Shape::Scalar(s) if s.class == Class::Integer);
        if !is_integer(a) || !is_integer(b) {
            return self.refuse(at, "arithmetic operator of this type");
        }
        let (sa, sb) = (a.shape.is_signed(), b.shape.is_signed());
        let holds = |v: &Val| v.shape.width() + u32::from(!v.shape.is_signed());
        let width = holds(a).max(holds(b)).max(32);
        let shape = Rc::new(Shape::integer(width, true));
        let kind = match op {
            BinaryOp::Add => OpKind::Add,
            BinaryOp::Sub => OpKind::Sub,
            BinaryOp::Mul => OpKind::Mul,
            // Without a sign both forms agree, and a divider without one is smaller.
            BinaryOp::Div if !sa && !sb => OpKind::DivU,
            BinaryOp::Div => OpKind::DivS,
            BinaryOp::Mod | BinaryOp::Rem if !sa && !sb => OpKind::ModU,
            BinaryOp::Mod | BinaryOp::Rem => OpKind::ModS,
            _ => {
                if !matches!(a.node, Node::Number(2)) || sb {
                    return self.refuse(at, "exponentiation that is not static");
                }
                let one = self.ops.number(1, width, at)?;
                let n = self.operand(b, at)?;
                let word = self.ops.shift(OpKind::Shl, one, n, at)?;
                return Ok(self.val(word, shape));
            }
        };
        let (x, y) = (self.fit(a, width, at)?, self.fit(b, width, at)?);
        if matches!(op, BinaryOp::Div | BinaryOp::Mod | BinaryOp::Rem) {
            self.divisor(y, at);
        }
        let word = self.ops.nary(kind, &[x, y], at)?;
        let word = if op == BinaryOp::Mod && (sa || sb) {
            self.modulus(word, y, at)?
        } else {
            word
        };
        // Without a sign the quotient is no more than the dividend, and a remainder is less than
        // the divisor. That of `mod` has the sign of the divisor.
        let own = match op {
            BinaryOp::Div if !sa && !sb => a.shape.width(),
            BinaryOp::Rem if !sa && !sb => b.shape.width(),
            BinaryOp::Mod if !sb => b.shape.width(),
            _ => return Ok(self.val(word, shape)),
        };
        let word = self.ops.extract(word, 0, own, at)?;
        Ok(self.val(word, Rc::new(Shape::integer(own, false))))
    }

    /// Notes a divisor that is always 0, which is an error of the VHDL design (IEEE 1076-2008
    /// 9.2.7).
    pub(super) fn divisor(&mut self, b: ValueId, at: Place<'_>) {
        if self
            .ops
            .known(b)
            .is_some_and(|b| b.words().iter().all(|w| *w == 0))
        {
            let text = "the result of a division by 0 is undefined";
            self.log.note(NoteKind::Division, at, text);
        }
    }

    /// `a mod b` from `a rem b`: it has the sign of `b` (IEEE 1076-2008 9.2.7).
    pub(super) fn modulus(&mut self, rem: ValueId, b: ValueId, at: Place<'_>) -> R<ValueId> {
        let top = self.ops.width(rem) - 1;
        let signs = [
            self.ops.extract(rem, top, 1, at)?,
            self.ops.extract(b, top, 1, at)?,
        ];
        let differs = self.ops.nary(OpKind::Xor, &signs, at)?;
        let some = self.ops.nary(OpKind::OrR, &[rem], at)?;
        let is_off = self.ops.nary(OpKind::And, &[differs, some], at)?;
        let sum = self.ops.nary(OpKind::Add, &[rem, b], at)?;
        self.ops.mux(is_off, [sum, rem], at)
    }

    /// Whether the value has a metavalue, as `is_x` says it. A driven element has none.
    pub(super) fn is_x(&mut self, a: &Val, at: Place<'_>) -> R<Val> {
        let cells = self.odd_cells(a).unwrap_or_default();
        let is_x = cells.iter().any(|c| is_meta(*c));
        if !is_x && let Some(meta) = self.has_meta_now(&[a], at)? {
            return Ok(self.truth(meta));
        }
        Ok(self.decided(is_x, is_x, at))
    }

    /// `val` with the static elements that `new` gives for its own.
    pub(super) fn mapped(&mut self, val: &Val, new: impl Fn(u8) -> u8, at: Place<'_>) -> R<Val> {
        let Some(cells) = self.odd_cells(val) else {
            return Ok(val.clone());
        };
        let word = self.word_of(val, at)?;
        let word = self.ops.mapped(word, &cells, new, at)?;
        Ok(Val {
            node: Node::Word(word),
            ..val.clone()
        })
    }
}
