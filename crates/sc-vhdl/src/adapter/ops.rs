//! Calls and the predefined operators (IEEE 1076-2008 9.2).

use downto::design::{
    self, BinaryOp, Call, Callee, ExprId, Known, Operation, SpanId, UnaryOp, Value,
};
use sc_frontend::exchange::model::{BinOp, Expr, UnaryOp as XUnary};

use super::expr::{DRIVEN, MAYBE, Node, Val, all_logic};
use super::shape::{Class, Dim, LOGIC_ANY, LOGIC_ONE, LOGIC_WEAK, LOGIC_ZERO, Shape, part};
use super::{Adapter, Mark, R, Stop};

/// Why a comparison is refused.
const UNSURE: &str = "comparison with a value that can be a metavalue";

/// The most comparisons that an equality of composite values is written as.
const MAX_LEAVES: usize = 4096;

/// A logical operator: the operation and whether its result is inverted.
pub(super) type Logic = (BinOp, bool);

/// An ordinary relation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Relation {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Relation {
    fn op(self) -> BinOp {
        match self {
            Self::Eq => BinOp::Eq,
            Self::Ne => BinOp::Ne,
            Self::Lt => BinOp::Lt,
            Self::Le => BinOp::Le,
            Self::Gt => BinOp::Gt,
            Self::Ge => BinOp::Ge,
        }
    }
}

/// A shift or rotation. A negative number of places shifts the other way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shift {
    Left,
    Right,
    /// To the left; the other way it is [`Shift::RightSigned`].
    LeftSigned,
    /// To the right with copies of the sign bit; the other way it is [`Shift::Left`].
    RightSigned,
    RotateLeft,
    RotateRight,
}

impl Shift {
    fn reversed(self) -> Self {
        match self {
            Self::Left => Self::Right,
            Self::Right | Self::RightSigned => Self::Left,
            Self::LeftSigned => Self::RightSigned,
            Self::RotateLeft => Self::RotateRight,
            Self::RotateRight => Self::RotateLeft,
        }
    }
}

/// How the elements at one place of two arrays compare.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pair {
    Same,
    Different,
    /// Their bits decide.
    Bits,
    /// The exchange cannot decide it.
    Unknown,
}

/// Two elements for the predefined `=`, which compares the values of the type (IEEE 1076-2008
/// 9.2.3).
fn equal_pair(x: u8, y: u8) -> Pair {
    let bit = |p| [LOGIC_ZERO, LOGIC_ONE].contains(&p);
    match (x, y) {
        (MAYBE, _) | (_, MAYBE) => Pair::Unknown,
        (DRIVEN, DRIVEN) => Pair::Bits,
        (DRIVEN, p) | (p, DRIVEN) if bit(p) => Pair::Bits,
        // The exchange holds the weak values as 0 and 1.
        (DRIVEN, p) | (p, DRIVEN) if LOGIC_WEAK.contains(&p) => Pair::Unknown,
        _ if x == y => Pair::Same,
        _ => Pair::Different,
    }
}

/// Two elements for `?=` and `std_match`, where `'-'` matches any value.
fn match_pair(x: u8, y: u8) -> Pair {
    let plain = |p| [LOGIC_ZERO, LOGIC_ONE, DRIVEN].contains(&p);
    if x == LOGIC_ANY || y == LOGIC_ANY {
        Pair::Same
    } else if plain(x) && plain(y) {
        Pair::Bits
    } else {
        Pair::Unknown
    }
}

impl Adapter<'_> {
    pub(super) fn call(&mut self, call: &Call, e: &design::Expr) -> R<Val> {
        let outer = std::mem::take(&mut self.meta_operand);
        let mut val = self.operation(call, e)?;
        let meta = std::mem::replace(&mut self.meta_operand, outer);
        // The result can have a metavalue where an operand has one. An operation that decides it
        // sets the elements itself. So does one that copies elements, since only such a result
        // can have a weak value: the bodies of all others read it as '0' or '1'.
        if val.logic.is_none() && meta && val.shape.flags().1 {
            val.logic = Some(vec![MAYBE; val.elements().len()]);
        }
        val.logic = val.logic.and_then(all_logic);
        Ok(val)
    }

    fn operation(&mut self, call: &Call, e: &design::Expr) -> R<Val> {
        let span = e.span;
        let operation = match &call.callee {
            Callee::Operation(operation) => operation,
            Callee::Subprogram(_) => return self.refuse(span, "call of a user subprogram"),
            Callee::Unknown(_) => return Err(Stop),
        };
        let Some(args) = call.arguments.iter().copied().collect::<Option<Vec<_>>>() else {
            return self.refuse(span, "call with an open parameter");
        };
        match (operation, &*args) {
            (Operation::Unary(op), [a]) => self.unary(*op, *a, span),
            (Operation::Binary(op), [a, b]) => self.binary(*op, (*a, *b), e),
            (Operation::Predefined(name), [a, b])
                if matches!(name.as_str(), "minimum" | "maximum") =>
            {
                let vals = [self.expr(*a)?, self.expr(*b)?];
                self.extreme(name.as_str() == "maximum", false, vals, span)
            }
            (Operation::Attribute { attribute, .. }, [a])
                if matches!(attribute.as_str(), "pos" | "val") =>
            {
                let val = self.expr(*a)?;
                self.position(&val, attribute.as_str(), e.ty, span)
            }
            (Operation::Attribute { attribute, .. }, _) => {
                self.refuse(span, format!("attribute function `{attribute}`"))
            }
            (Operation::Predefined(name), _) => {
                self.refuse(span, format!("predefined function `{name}`"))
            }
            (
                Operation::Package {
                    declaration,
                    result,
                    ..
                },
                _,
            ) => self.package(*declaration, *result, &args, e),
            (Operation::Unary(_) | Operation::Binary(_), _) => {
                self.refuse(span, "operator with a wrong number of operands")
            }
        }
    }

    /// `T'pos(x)` and `T'val(x)`: the bits of an enumeration are its position numbers.
    fn position(
        &mut self,
        val: &Val,
        attribute: &str,
        ty: Known<design::TypeId>,
        span: SpanId,
    ) -> R<Val> {
        let result = self.known_shape(self.unit, ty, span)?;
        let logic = |s: &Shape| {
            matches!(
                s,
                Shape::Scalar {
                    class: Class::Logic,
                    ..
                }
            )
        };
        if logic(&val.shape) || logic(&result) {
            return self.refuse(span, format!("attribute `{attribute}` of std_ulogic"));
        }
        let Some(width) = result.width() else {
            return self.refuse(span, format!("attribute `{attribute}` of a composite type"));
        };
        let e = self.fit(val, width, result.flags(), span)?;
        Ok(Val::new(
            Node::Expr(e),
            self.bits(width, result.flags(), None),
            result,
        ))
    }

    /// An operation whose operands and result have `width` bits.
    pub(super) fn arithmetic(
        &mut self,
        op: BinOp,
        (a, b): (&Val, &Val),
        (width, flags): (u32, (bool, bool)),
        shape: Shape,
        span: SpanId,
    ) -> R<Val> {
        let a = self.fit(a, width, flags, span)?;
        let b = self.fit(b, width, flags, span)?;
        let ty = self.bits(width, flags, None);
        let span = self.span(span);
        Ok(self.packed_value(Expr::Binary { op, a, b, ty, span }, ty, shape))
    }

    fn apply(&mut self, op: XUnary, a: &Val, shape: Shape, span: SpanId) -> R<Val> {
        let Some(width) = shape.width() else {
            return self.refuse(span, "operator on a composite value");
        };
        let a = self.node(a, span)?;
        let ty = self.bits(width, shape.flags(), None);
        let span = self.span(span);
        Ok(self.packed_value(Expr::Unary { op, a, ty, span }, ty, shape))
    }

    pub(super) fn unary(&mut self, op: UnaryOp, id: ExprId, span: SpanId) -> R<Val> {
        let a = self.expr(id)?;
        let integer = matches!(
            a.shape,
            Shape::Scalar {
                class: Class::Integer,
                ..
            }
        );
        match op {
            UnaryOp::Condition if a.logic.is_some() => match a.elements()[..] {
                [MAYBE] => self.refuse(span, "condition of a value that can be a metavalue"),
                [DRIVEN] => Err(Stop),
                [p] => {
                    let on = p == LOGIC_ONE || p == LOGIC_WEAK[1];
                    Ok(self.bit(on, Shape::BOOLEAN, span))
                }
                _ => Err(Stop),
            },
            UnaryOp::Condition => {
                let one = self.bit(true, a.shape.clone(), span);
                self.arithmetic(
                    BinOp::Eq,
                    (&a, &one),
                    (1, a.shape.flags()),
                    Shape::BOOLEAN,
                    span,
                )
                .map(|v| self.as_boolean(v))
            }
            UnaryOp::Not => self.not(&a, span),
            UnaryOp::Plus => Ok(a),
            UnaryOp::Minus if integer => self.negated(&a, 32, span),
            UnaryOp::Abs if integer => self.magnitude(a, 32, span),
            UnaryOp::Minus | UnaryOp::Abs => self.refuse(span, "sign operator of this type"),
            UnaryOp::And => self.reduce(XUnary::AndR, &a, span),
            UnaryOp::Or => self.reduce(XUnary::OrR, &a, span),
            UnaryOp::Nand => self.reduce(XUnary::NandR, &a, span),
            UnaryOp::Nor => self.reduce(XUnary::NorR, &a, span),
            UnaryOp::Xor => self.reduce(XUnary::XorR, &a, span),
            UnaryOp::Xnor => self.reduce(XUnary::XnorR, &a, span),
        }
    }

    pub(super) fn not(&mut self, a: &Val, span: SpanId) -> R<Val> {
        self.apply(XUnary::Not, a, a.shape.clone(), span)
    }

    pub(super) fn reduce(&mut self, op: XUnary, a: &Val, span: SpanId) -> R<Val> {
        let Shape::Vector { elem, .. } = a.shape else {
            return self.refuse(span, "reduction of a value that is no vector");
        };
        let shape = Shape::Scalar {
            class: elem,
            width: 1,
            signed: false,
        };
        self.apply(op, a, shape, span)
    }

    /// `-a` with at least `width` bits, signed.
    pub(super) fn negated(&mut self, a: &Val, width: u32, span: SpanId) -> R<Val> {
        let width = width.max(a.shape.width().unwrap_or(0));
        let (_, four) = a.shape.flags();
        let e = self.fit(a, width, (true, four), span)?;
        let ty = self.bits(width, (true, four), None);
        let shape = resized(&a.shape, width, true);
        let span = self.span(span);
        Ok(self.packed_value(
            Expr::Unary {
                op: XUnary::Neg,
                a: e,
                ty,
                span,
            },
            ty,
            shape,
        ))
    }

    /// `abs a`: the negated value when `a` is negative.
    pub(super) fn magnitude(&mut self, a: Val, width: u32, span: SpanId) -> R<Val> {
        let a = self.once(a, span)?;
        let zero = self.integer(0, span);
        let negative = self.compare(Relation::Lt, &a, &zero, span)?;
        let again = self.again(&a);
        let negated = self.negated(&again, width, span)?;
        let plain = self.again(&a);
        self.choose(&negative, &negated, &plain, span)
    }

    /// `c ? a : b` with the type of `a`, which `b` fits.
    pub(super) fn choose(&mut self, c: &Val, a: &Val, b: &Val, span: SpanId) -> R<Val> {
        let Some((width, flags)) = self.packed(a.ty) else {
            return self.refuse(span, "choice of composite values");
        };
        let c = self.node(c, span)?;
        let when_true = self.fit(a, width, flags, span)?;
        let when_false = self.fit(b, width, flags, span)?;
        let ty = self.bits(width, flags, None);
        let span = self.span(span);
        let e = Expr::Cond {
            c,
            a: when_true,
            b: when_false,
            ty,
            span,
        };
        Ok(self.packed_value(e, ty, a.shape.clone()))
    }

    /// `minimum` and `maximum` of two values that `<` compares, as numbers or in the predefined
    /// order. The result is one of the operands, so its index range is that of either.
    pub(super) fn extreme(
        &mut self,
        max: bool,
        numbers: bool,
        [x, y]: [Val; 2],
        span: SpanId,
    ) -> R<Val> {
        self.ordered(&x, &y, span)?;
        let (x, y) = (self.once(x, span)?, self.once(y, span)?);
        let less = if numbers {
            self.compare(Relation::Lt, &x, &y, span)?
        } else {
            self.unsigned_order(Relation::Lt, &x, &y, span)?
        };
        // The result has the width that holds both operands.
        let ((sx, fx), (sy, fy)) = (x.shape.flags(), y.shape.flags());
        let width = x.shape.width().max(y.shape.width()).unwrap_or(1) + u32::from(sx != sy);
        let flags = (sx || sy, fx || fy);
        let mut fitted = [None, None];
        for (side, val) in fitted.iter_mut().zip([&x, &y]) {
            let val = self.again(val);
            let node = self.fit(&val, width, flags, span)?;
            let shape = resized(&val.shape, width, flags.0);
            *side = Some(Val::new(
                Node::Expr(node),
                self.bits(width, flags, None),
                shape,
            ));
        }
        let [Some(a), Some(b)] = fitted else {
            return Err(Stop);
        };
        let mut val = if max {
            self.choose(&less, &b, &a, span)?
        } else {
            self.choose(&less, &a, &b, span)?
        };
        if let (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) = (&x.shape, &y.shape) {
            val = val.ranged(*l);
            val.loose = x.loose || y.loose || l != r;
        }
        Ok(val)
    }

    /// `a op b`, with the bits of `b` for each element of `a` when `b` is a scalar and `a` is
    /// an array, and the other way round.
    pub(super) fn logical(
        &mut self,
        (op, inverted): Logic,
        a: &Val,
        b: &Val,
        span: SpanId,
    ) -> R<Val> {
        let (len, shape) = match (&a.shape, &b.shape) {
            (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) => {
                if l.len != r.len {
                    return self.refuse(
                        span,
                        format!(
                            "logical operator on arrays of length {} and {}",
                            l.len, r.len
                        ),
                    );
                }
                (l.len, a.shape.clone())
            }
            (Shape::Vector { dim, .. }, Shape::Scalar { .. }) => (dim.len, a.shape.clone()),
            (Shape::Scalar { .. }, Shape::Vector { dim, .. }) => (dim.len, b.shape.clone()),
            (Shape::Scalar { .. }, Shape::Scalar { .. }) => (1, a.shape.clone()),
            _ => return self.refuse(span, "logical operator on composite values"),
        };
        if len == 0 {
            return self.refuse(span, "null array as an operand");
        }
        let flags = (shape.flags().0, a.shape.flags().1 || b.shape.flags().1);
        let mut sides = [0; 2];
        for (side, val) in sides.iter_mut().zip([a, b]) {
            *side = if matches!(val.shape, Shape::Scalar { .. }) && len > 1 {
                let bit = self.fit(val, 1, flags, span)?;
                let ty = self.bits(len, flags, None);
                let span = self.span(span);
                self.push(Expr::Repl {
                    count: len,
                    a: bit,
                    ty,
                    span,
                })
            } else {
                self.fit(val, len, flags, span)?
            };
        }
        let ty = self.bits(len, flags, None);
        let [a, b] = sides;
        let at = self.span(span);
        let val = self.packed_value(
            Expr::Binary {
                op,
                a,
                b,
                ty,
                span: at,
            },
            ty,
            shape,
        );
        if inverted {
            self.not(&val, span)
        } else {
            Ok(val)
        }
    }

    /// The result of a comparison, which the exchange gives as one two-state bit.
    fn as_boolean(&mut self, val: Val) -> Val {
        let ty = self.bits(1, (false, false), None);
        if let Node::Expr(e) = val.node
            && let Some(Expr::Binary { ty: own, .. }) = self.module.exprs.get_mut(e as usize)
        {
            *own = ty;
        }
        Val {
            ty,
            shape: Shape::BOOLEAN,
            ..val
        }
    }

    /// `a relation b` on the numbers that the operands hold, at a width that holds both.
    pub(super) fn compare(&mut self, r: Relation, a: &Val, b: &Val, span: SpanId) -> R<Val> {
        let (Some(wa), Some(wb)) = (a.shape.width(), b.shape.width()) else {
            return self.refuse(span, "relation of composite values");
        };
        let ((sa, fa), (sb, fb)) = (a.shape.flags(), b.shape.flags());
        let width = if sa == sb {
            wa.max(wb)
        } else {
            (wa + u32::from(!sa)).max(wb + u32::from(!sb))
        };
        let flags = (sa || sb, fa || fb);
        let val = self.arithmetic(r.op(), (a, b), (width, flags), Shape::BOOLEAN, span)?;
        Ok(self.as_boolean(val))
    }

    /// Whether an operand of a comparison of numbers has a metavalue, which decides it. The
    /// weak values are refused, since the exchange holds them as 0 and 1.
    pub(super) fn meta(&mut self, vals: [&Val; 2], span: SpanId) -> R<bool> {
        let has = |p: fn(&u8) -> bool| {
            vals.iter()
                .filter_map(|v| v.logic.as_ref())
                .flatten()
                .any(p)
        };
        if has(|p| LOGIC_WEAK.contains(p)) {
            return self.refuse(span, "comparison with the weak values 'L' and 'H'");
        }
        if has(|p| ![LOGIC_ZERO, LOGIC_ONE, DRIVEN, MAYBE].contains(p)) {
            return Ok(true);
        }
        if has(|p| *p == MAYBE) {
            return self.refuse(span, UNSURE);
        }
        Ok(false)
    }

    /// Refuses operands whose predefined order is not that of their bits as a number.
    fn ordered(&mut self, a: &Val, b: &Val, span: SpanId) -> R<()> {
        if self.meta([a, b], span)? {
            return self.refuse(span, "order of a std_ulogic value other than '0' and '1'");
        }
        if let (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) = (&a.shape, &b.shape)
            && l.len != r.len
        {
            return self.refuse(span, "order of arrays of different length");
        }
        Ok(())
    }

    fn binary(
        &mut self,
        op: BinaryOp,
        (left, right): (ExprId, ExprId),
        e: &design::Expr,
    ) -> R<Val> {
        let span = e.span;
        let logic = match op {
            BinaryOp::And => Some((BinOp::And, false)),
            BinaryOp::Or => Some((BinOp::Or, false)),
            BinaryOp::Nand => Some((BinOp::And, true)),
            BinaryOp::Nor => Some((BinOp::Or, true)),
            BinaryOp::Xor => Some((BinOp::Xor, false)),
            BinaryOp::Xnor => Some((BinOp::Xnor, false)),
            _ => None,
        };
        if let Some(logic) = logic {
            let (a, b) = (self.expr(left)?, self.expr(right)?);
            return self.logical(logic, &a, &b, span);
        }
        match op {
            BinaryOp::Eq | BinaryOp::Ne => self.equality(op == BinaryOp::Eq, left, right, span),
            BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                let (a, b) = (self.expr(left)?, self.expr(right)?);
                self.ordered(&a, &b, span)?;
                let relation = match op {
                    BinaryOp::Lt => Relation::Lt,
                    BinaryOp::Le => Relation::Le,
                    BinaryOp::Gt => Relation::Gt,
                    _ => Relation::Ge,
                };
                self.unsigned_order(relation, &a, &b, span)
            }
            BinaryOp::MatchEq | BinaryOp::MatchNe => {
                let vals = [self.expr(left)?, self.expr(right)?];
                let val = self.matching(op == BinaryOp::MatchEq, vals, span)?;
                self.as_type_of(&val, e)
            }
            BinaryOp::MatchLt | BinaryOp::MatchLe | BinaryOp::MatchGt | BinaryOp::MatchGe => {
                let (a, b) = (self.expr(left)?, self.expr(right)?);
                if self.meta([&a, &b], span)? {
                    return self.refuse(span, "matching order with a metavalue");
                }
                let relation = match op {
                    BinaryOp::MatchLt => Relation::Lt,
                    BinaryOp::MatchLe => Relation::Le,
                    BinaryOp::MatchGt => Relation::Gt,
                    _ => Relation::Ge,
                };
                let val = self.compare(relation, &a, &b, span)?;
                self.as_type_of(&val, e)
            }
            BinaryOp::Sll | BinaryOp::Srl | BinaryOp::Rol | BinaryOp::Ror => {
                let (a, count) = (self.expr(left)?, self.expr(right)?);
                let shift = match op {
                    BinaryOp::Sll => Shift::Left,
                    BinaryOp::Srl => Shift::Right,
                    BinaryOp::Rol => Shift::RotateLeft,
                    _ => Shift::RotateRight,
                };
                self.shift(shift, a, &count, span)
            }
            // They fill with the last element, not with '0' (IEEE 1076-2008 9.2.4).
            BinaryOp::Sla | BinaryOp::Sra => {
                self.refuse(span, "predefined arithmetic shift of an array")
            }
            BinaryOp::Concat => self.concat(left, right, e),
            BinaryOp::Add
            | BinaryOp::Sub
            | BinaryOp::Mul
            | BinaryOp::Div
            | BinaryOp::Mod
            | BinaryOp::Rem
            | BinaryOp::Pow => self.integer_op(op, left, right, span),
            _ => self.refuse(span, "operator"),
        }
    }

    /// The predefined order of arrays compares the elements from the left, so bits compare as
    /// an unsigned number whatever the type (IEEE 1076-2008 9.2.3).
    fn unsigned_order(&mut self, r: Relation, a: &Val, b: &Val, span: SpanId) -> R<Val> {
        let Shape::Vector { dim, .. } = a.shape else {
            return self.compare(r, a, b, span);
        };
        let flags = (false, a.shape.flags().1);
        let val = self.arithmetic(r.op(), (a, b), (dim.len, flags), Shape::BOOLEAN, span)?;
        Ok(self.as_boolean(val))
    }

    /// The bit of a relation in the type of `e`, `std_ulogic`, `bit` or `boolean`.
    pub(super) fn as_type_of(&mut self, val: &Val, e: &design::Expr) -> R<Val> {
        let shape = self.known_shape(self.unit, e.ty, e.span)?;
        let node = self.fit(val, 1, shape.flags(), e.span)?;
        // A relation gives '0' or '1' for bits that are driven.
        Ok(
            Val::new(Node::Expr(node), self.bits(1, shape.flags(), None), shape)
                .with_logic(Some(vec![DRIVEN])),
        )
    }

    /// The predefined `=` and `/=`, on the leaves of composite values.
    fn equality(&mut self, equal: bool, left: ExprId, right: ExprId, span: SpanId) -> R<Val> {
        let mark = self.mark();
        let (a, b) = (self.expr(left)?, self.expr(right)?);
        if a.shape.width().is_some() && b.shape.width().is_some() {
            return self.equal_bits(equal, (a, b), Some(&mark), span);
        }
        let mut leaves = Vec::new();
        if let Err(e) = paths(&a.shape, &b.shape, &mut Vec::new(), &mut leaves) {
            return self.refuse(span, e);
        }
        let mut sides = Vec::with_capacity(2);
        for (id, val) in [(left, a), (right, b)] {
            let constant = self.constant_of(id);
            let val = if constant.is_some() {
                val
            } else {
                self.once(val, span)?
            };
            sides.push((val, constant));
        }
        let mut all: Option<Val> = None;
        for path in leaves {
            let x = self.leaf(&sides[0], &path, span)?;
            let y = self.leaf(&sides[1], &path, span)?;
            let one = self.equal_bits(equal, (x, y), None, span)?;
            all = Some(match all {
                None => one,
                Some(all) => {
                    let op = if equal { BinOp::Land } else { BinOp::Lor };
                    let (a, b) = (self.node(&all, span)?, self.node(&one, span)?);
                    let ty = self.bits(1, (false, false), None);
                    let span = self.span(span);
                    self.packed_value(Expr::Binary { op, a, b, ty, span }, ty, Shape::BOOLEAN)
                }
            });
        }
        all.ok_or(Stop)
    }

    /// `=` or `/=` of two packed values. When their constants decide it, what was made after
    /// `mark` is dropped.
    fn equal_bits(
        &mut self,
        equal: bool,
        (a, b): (Val, Val),
        mark: Option<&Mark>,
        span: SpanId,
    ) -> R<Val> {
        let lengths = match (&a.shape, &b.shape) {
            (Shape::Vector { dim: l, .. }, Shape::Vector { dim: r, .. }) => (l.len, r.len),
            _ => (1, 1),
        };
        let relation = if equal { Relation::Eq } else { Relation::Ne };
        // Arrays of different length differ, and two null arrays are equal (IEEE 1076-2008
        // 9.2.3).
        let decided = if lengths.0 != lengths.1 {
            false
        } else if lengths.0 == 0 {
            true
        } else {
            if a.logic.is_none() && b.logic.is_none() {
                return self.compare(relation, &a, &b, span);
            }
            let pairs = pairs(&a, &b, equal_pair);
            if pairs.contains(&Pair::Different) {
                false
            } else if pairs.contains(&Pair::Unknown) {
                let weak = |v: &Val| v.elements().iter().any(|p| LOGIC_WEAK.contains(p));
                let why = if weak(&a) || weak(&b) {
                    "comparison with the weak values 'L' and 'H'"
                } else {
                    UNSURE
                };
                return self.refuse(span, why);
            } else if pairs.iter().all(|p| *p == Pair::Bits) {
                return self.compare(relation, &a, &b, span);
            } else if !pairs.contains(&Pair::Bits) {
                true
            } else {
                return self.masked(relation, (a, b), &pairs, span);
            }
        };
        if let Some(mark) = mark {
            self.back(mark);
        }
        Ok(self.bit(decided == equal, Shape::BOOLEAN, span))
    }

    /// `=` or `/=` of the elements that [`Pair::Bits`] says, which are not all and not none.
    fn masked(
        &mut self,
        relation: Relation,
        (a, b): (Val, Val),
        pairs: &[Pair],
        span: SpanId,
    ) -> R<Val> {
        let (a, b) = (self.once(a, span)?, self.once(b, span)?);
        let len = super::index(pairs.len());
        let mut parts = [Vec::new(), Vec::new()];
        let (mut place, mut width) = (0, 0);
        for run in pairs.chunk_by(|x, y| (*x == Pair::Bits) == (*y == Pair::Bits)) {
            let count = super::index(run.len());
            place += count;
            if run[0] != Pair::Bits {
                continue;
            }
            width += count;
            for (side, val) in parts.iter_mut().zip([&a, &b]) {
                let val = self.again(val);
                side.push(self.low_bits(&val, len - place, count, span)?);
            }
        }
        let shape = Shape::Vector {
            elem: Class::Logic,
            signed: false,
            dim: Dim::down(width),
        };
        let [x, y] = parts.map(|items| self.joined(items, width, shape.clone(), span));
        self.compare(relation, &x, &y, span)
    }

    /// The leaf at `path` of a composite value, which [`Adapter::once`] made; that of a constant
    /// is a constant.
    fn leaf(&mut self, side: &(Val, Option<Value>), path: &[u32], span: SpanId) -> R<Val> {
        if let (val, Some(constant)) = side {
            let mut value = constant.clone();
            let mut shape = val.shape.clone();
            for &step in path {
                value = part(&value, step as usize).ok_or(Stop)?;
                shape = match shape {
                    Shape::Array { elem, .. } => (*elem).clone(),
                    Shape::Record { fields, .. } => {
                        fields.get(step as usize).ok_or(Stop)?.1.clone()
                    }
                    _ => return Err(Stop),
                };
            }
            return self.constant(&value, &shape, span);
        }
        let mut val = self.again(&side.0);
        for &step in path {
            val = match &val.shape {
                Shape::Array { dim, .. } => {
                    let step = i64::from(step);
                    let left = i64::from(dim.left);
                    let i = if dim.left <= dim.right {
                        left + step
                    } else {
                        left - step
                    };
                    let i = self.integer(i, span);
                    self.index(&val, &i, span)?
                }
                _ => self.field(&val, step, span)?,
            };
        }
        Ok(val)
    }

    /// The value of an expression that is a constant or the name of one.
    fn constant_of(&self, id: ExprId) -> Option<Value> {
        let unit = &self.du().unit;
        let init = match &unit.exprs[id.index()].kind {
            design::ExprKind::Value(value) => return Some(value.clone()),
            design::ExprKind::Object(o) => {
                let object = &unit.objects[o.index()];
                matches!(object.kind, design::ObjectKind::Constant).then_some(&object.init)
            }
            design::ExprKind::Global(g) => {
                let global = &unit.globals[g.index()];
                matches!(global.kind, design::ObjectKind::Constant).then_some(&global.init)
            }
            design::ExprKind::Convert(a) | design::ExprKind::Qualify(a) => {
                return self.constant_of(*a);
            }
            _ => None,
        };
        match init {
            Some(Some(design::Init::Value(Known::Known(value)))) => Some(value.clone()),
            _ => None,
        }
    }

    /// `?=` and `?/=` of two values of one length: a `'-'` matches any value (IEEE 1076-2008
    /// 9.2.3). The result is one two-state bit.
    pub(super) fn matching(&mut self, equal: bool, [a, b]: [Val; 2], span: SpanId) -> R<Val> {
        let (Some(width), Some(other)) = (a.shape.width(), b.shape.width()) else {
            return self.refuse(span, "matching relation of composite values");
        };
        if width != other || width == 0 {
            return self.refuse(
                span,
                "matching relation of arrays of different or no length",
            );
        }
        let relation = if equal { Relation::Eq } else { Relation::Ne };
        let pairs = pairs(&a, &b, match_pair);
        if pairs.contains(&Pair::Unknown) {
            return self.refuse(span, "matching with a value other than '0', '1' and '-'");
        }
        if !pairs.contains(&Pair::Bits) {
            return Ok(self.bit(equal, Shape::BOOLEAN, span));
        }
        let flags = (false, a.shape.flags().1);
        if pairs.iter().all(|p| *p == Pair::Bits) {
            let val = self.arithmetic(
                relation.op(),
                (&a, &b),
                (width, flags),
                Shape::BOOLEAN,
                span,
            )?;
            return Ok(self.as_boolean(val));
        }
        // The exchange has its wildcards in a constant on the right.
        let (a, b) = if self.is_constant(&a) { (b, a) } else { (a, b) };
        if self.is_constant(&b) && a.logic.is_none() {
            let op = if equal { BinOp::Weq } else { BinOp::Wne };
            let val = self.arithmetic(op, (&a, &b), (width, flags), Shape::BOOLEAN, span)?;
            return Ok(self.as_boolean(val));
        }
        self.masked(relation, (a, b), &pairs, span)
    }

    fn is_constant(&self, val: &Val) -> bool {
        matches!(val.node, Node::Expr(e)
            if matches!(self.module.exprs[e as usize], Expr::Const { .. }))
    }

    /// A shift of `val` by `count` places. The result has the index range of `val`.
    pub(super) fn shift(&mut self, shift: Shift, val: Val, count: &Val, span: SpanId) -> R<Val> {
        let shift = match count.node {
            Node::Integer(n, _) if n < 0 => shift.reversed(),
            Node::Integer(..) => shift,
            _ if count.shape.flags().0 => {
                return self.refuse(span, "shift by a number that can be negative");
            }
            _ => shift,
        };
        let Shape::Vector { dim, .. } = val.shape else {
            return self.refuse(span, "shift of a value that is no vector");
        };
        if dim.len == 0 {
            return self.refuse(span, "shift of a null array");
        }
        if matches!(shift, Shift::RotateLeft | Shift::RotateRight) {
            let Node::Integer(n, _) = count.node else {
                return self.refuse(span, "rotation by a number that is not static");
            };
            return self.rotate(val, dim, shift == Shift::RotateLeft, n.unsigned_abs(), span);
        }
        let logic = moved(&val, shift, count);
        let signed = shift == Shift::RightSigned;
        let flags = (signed || val.shape.flags().0, val.shape.flags().1);
        let a = self.fit(&val, dim.len, flags, span)?;
        let count = match count.node {
            // A shift by the length is one by any larger number.
            Node::Integer(n, at) => {
                let n = n.unsigned_abs().min(u64::from(dim.len));
                self.integer(i64::try_from(n).unwrap_or(i64::MAX), at)
            }
            _ => count.clone(),
        };
        let b = self.node(&count, span)?;
        let ty = self.bits(dim.len, flags, None);
        let at = self.span(span);
        let op = match shift {
            Shift::Left | Shift::LeftSigned => BinOp::Shl,
            Shift::RightSigned => BinOp::Ashr,
            _ => BinOp::Shr,
        };
        let e = Expr::Binary {
            op,
            a,
            b,
            ty,
            span: at,
        };
        let loose = val.loose;
        Ok(Val {
            logic,
            loose,
            ..self.packed_value(e, ty, val.shape)
        })
    }

    fn rotate(&mut self, val: Val, dim: Dim, left: bool, n: u64, span: SpanId) -> R<Val> {
        // Fits: it is less than `dim.len`.
        let n = u32::try_from(n % u64::from(dim.len)).unwrap_or(0);
        let left = if left { n } else { (dim.len - n) % dim.len };
        if left == 0 {
            return Ok(val);
        }
        let logic = val.odd().then(|| {
            let mut logic = val.elements();
            logic.rotate_left(left as usize);
            logic
        });
        let first = self.once(val, span)?;
        let second = self.again(&first);
        let low = self.low_bits(&first, 0, dim.len - left, span)?;
        let high = self.low_bits(&second, dim.len - left, left, span)?;
        let loose = first.loose;
        Ok(Val {
            logic,
            loose,
            ..self.joined(vec![low, high], dim.len, first.shape, span)
        })
    }

    /// The `width` bits of the packed value `val` from bit `lo` up.
    pub(super) fn low_bits(&mut self, val: &Val, lo: u32, width: u32, span: SpanId) -> R<u32> {
        let own = Dim::down(val.shape.width().unwrap_or(1));
        let base = self.node(val, span)?;
        let ty = self.bits(width, (false, val.shape.flags().1), None);
        let span = self.span(span);
        Ok(self.push(Expr::Range {
            base,
            msb: i64::from(lo) + i64::from(width) - 1,
            lsb: i64::from(lo),
            left: own.left,
            right: own.right,
            elem: 1,
            ty,
            span,
        }))
    }

    /// The bits `items`, the first one the most significant.
    pub(super) fn joined(
        &mut self,
        items: Vec<u32>,
        width: u32,
        shape: Shape,
        span: SpanId,
    ) -> Val {
        let ty = self.bits(width, shape.flags(), None);
        let span = self.span(span);
        self.packed_value(Expr::Concat { items, ty, span }, ty, shape)
    }

    fn concat(&mut self, left: ExprId, right: ExprId, e: &design::Expr) -> R<Val> {
        let span = e.span;
        let (a, b) = (self.expr(left)?, self.expr(right)?);
        let mut width = 0;
        let mut items = Vec::new();
        let mut logic = Vec::new();
        for val in [&a, &b] {
            let own = match &val.shape {
                Shape::Vector { dim, .. } => dim.len,
                Shape::Scalar {
                    class: Class::Logic | Class::Bit | Class::Boolean,
                    ..
                } => 1,
                _ => return self.refuse(span, "concatenation of composite or multi-bit elements"),
            };
            width += own;
            if own > 0 {
                items.push(self.node(val, span)?);
                logic.extend(val.elements());
            }
        }
        let ty = *e.ty.known().ok_or(Stop)?;
        let own = Shape::Vector {
            elem: Class::Bit,
            signed: false,
            dim: Dim::down(width),
        };
        let shape = self
            .shape(self.unit, ty, Some(&own))
            .or_else(|e| self.refuse(span, e))?;
        if shape.width() != Some(width) {
            return self.refuse(
                span,
                "concatenation whose length differs from that of its type",
            );
        }
        match &*items {
            [] => Ok(Val::new(Node::Null, 0, shape)),
            // A null array adds nothing, so the other operand is the value.
            [_] => {
                let val = if a.shape.width() == Some(0) { b } else { a };
                let e = self.fit(&val, width, shape.flags(), span)?;
                let ty = self.packed(val.ty).filter(|p| *p == (width, shape.flags()));
                let ty = if ty.is_some() {
                    val.ty
                } else {
                    self.bits(width, shape.flags(), None)
                };
                Ok(Val::new(Node::Expr(e), ty, shape).with_logic(Some(logic)))
            }
            _ => Ok(self
                .joined(items, width, shape, span)
                .with_logic(Some(logic))),
        }
    }

    /// An operator of an integer type at 32 bits, or at the width of a wider operand. A result
    /// outside the type is an error of the VHDL design, so no bit of a right result is lost.
    fn integer_op(&mut self, op: BinaryOp, l: ExprId, r: ExprId, span: SpanId) -> R<Val> {
        let (a, b) = (self.expr(l)?, self.expr(r)?);
        let (Shape::Scalar { width: wa, .. }, Shape::Scalar { width: wb, .. }) =
            (&a.shape, &b.shape)
        else {
            return self.refuse(span, "arithmetic operator of this type");
        };
        let ((sa, _), (sb, _)) = (a.shape.flags(), b.shape.flags());
        let width = (wa + u32::from(!sa)).max(wb + u32::from(!sb)).max(32);
        let at = (width, (true, false));
        let shape = Shape::integer(width, true);
        let xop = match op {
            BinaryOp::Add => BinOp::Add,
            BinaryOp::Sub => BinOp::Sub,
            BinaryOp::Mul => BinOp::Mul,
            BinaryOp::Div => BinOp::Div,
            BinaryOp::Rem => BinOp::Mod,
            // `mod` takes the sign of the right operand and `rem` that of the left; without a
            // sign they agree (IEEE 1076-2008 9.2.7).
            BinaryOp::Mod if !sa && !sb => BinOp::Mod,
            BinaryOp::Mod => {
                return self.refuse(span, "integer `mod` with an operand that can be negative");
            }
            _ => return self.refuse(span, "exponentiation that is not static"),
        };
        self.arithmetic(xop, (&a, &b), at, shape, span)
    }
}

/// `shape` with another width and sign and a range that nothing reads.
pub(super) fn resized(shape: &Shape, width: u32, signed: bool) -> Shape {
    match shape {
        Shape::Vector { elem, .. } => Shape::Vector {
            elem: *elem,
            signed,
            dim: Dim::down(width),
        },
        Shape::Scalar { class, .. } => Shape::Scalar {
            class: *class,
            width,
            signed,
        },
        Shape::Array { .. } | Shape::Record { .. } => shape.clone(),
    }
}

/// [`Val::logic`] of `val` after a shift by `count` places, which copies the elements; none when
/// none of them is odd.
fn moved(val: &Val, shift: Shift, count: &Val) -> Option<Vec<u8>> {
    if !val.odd() {
        return None;
    }
    let old = val.elements();
    let Node::Integer(n, _) = count.node else {
        return Some(vec![MAYBE; old.len()]);
    };
    let n = usize::try_from(n.unsigned_abs()).map_or(old.len(), |n| n.min(old.len()));
    let fill = match shift {
        Shift::RightSigned => old.first().copied().unwrap_or(LOGIC_ZERO),
        _ => LOGIC_ZERO,
    };
    let fill = vec![fill; n];
    Some(match shift {
        Shift::Left | Shift::LeftSigned => [&old[n..], &fill].concat(),
        _ => [&fill, &old[..old.len() - n]].concat(),
    })
}

/// How each element of `a` compares with that of `b` at its place.
fn pairs(a: &Val, b: &Val, pair: fn(u8, u8) -> Pair) -> Vec<Pair> {
    let (a, b) = (a.elements(), b.elements());
    a.iter().zip(&b).map(|(&x, &y)| pair(x, y)).collect()
}

/// The paths to the packed leaves of two composite shapes, by position. The error says why the
/// shapes are not compared leaf by leaf.
fn paths(a: &Shape, b: &Shape, at: &mut Vec<u32>, all: &mut Vec<Vec<u32>>) -> Result<(), String> {
    let mut step = |i: u32, x: &Shape, y: &Shape| {
        at.push(i);
        let done = paths(x, y, at, all);
        at.pop();
        done
    };
    match (a, b) {
        (
            Shape::Array { dim, elem, .. },
            Shape::Array {
                dim: other,
                elem: right,
                ..
            },
        ) => {
            if dim.len != other.len {
                return Err("equality of composite arrays of different length".to_owned());
            }
            (0..dim.len).try_for_each(|i| step(i, elem, right))
        }
        (Shape::Record { fields, .. }, Shape::Record { fields: right, .. }) => (0u32..)
            .zip(fields.iter().zip(right.iter()))
            .try_for_each(|(i, (x, y))| step(i, &x.1, &y.1)),
        _ if all.len() >= MAX_LEAVES => Err(format!("equality of more than {MAX_LEAVES} parts")),
        _ => {
            all.push(at.clone());
            Ok(())
        }
    }
}
