//! The operations of the bundled packages `std_logic_1164`, `numeric_std` and `numeric_bit`
//! (IEEE 1076-2008 16.7, 16.8), by the identity that `downto` gives them.

use downto::design::{self, DeclarationId, ExprId, Segment, SpanId, TypeKind, UnaryOp};
use sc_frontend::exchange::model::{BinOp, UnaryOp as XUnary};

use super::expr::{MAX_WIDTH, MAYBE, Node, Val};
use super::ops::{Logic, Relation, Shift, resized};
use super::shape::{Class, Dim, LOGIC_ZERO, Shape};
use super::{Adapter, R, Stop};

/// The operators that divide.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quotient {
    Div,
    Rem,
    Mod,
}

/// The logical operator that an operator symbol names.
fn logic(name: &str) -> Option<Logic> {
    Some(match name {
        "\"and\"" => (BinOp::And, false),
        "\"or\"" => (BinOp::Or, false),
        "\"nand\"" => (BinOp::And, true),
        "\"nor\"" => (BinOp::Or, true),
        "\"xor\"" => (BinOp::Xor, false),
        "\"xnor\"" => (BinOp::Xnor, false),
        _ => return None,
    })
}

fn reduction(name: &str) -> Option<XUnary> {
    Some(match name {
        "\"and\"" => XUnary::AndR,
        "\"or\"" => XUnary::OrR,
        "\"nand\"" => XUnary::NandR,
        "\"nor\"" => XUnary::NorR,
        "\"xor\"" => XUnary::XorR,
        "\"xnor\"" => XUnary::XnorR,
        _ => return None,
    })
}

/// The relation of an operator symbol, and whether it is a matching one.
fn relation(name: &str) -> Option<(Relation, bool)> {
    let symbol = name.strip_prefix('"')?.strip_suffix('"')?;
    let (matching, symbol) = symbol
        .strip_prefix('?')
        .map_or((false, symbol), |s| (true, s));
    let relation = match symbol {
        "=" => Relation::Eq,
        "/=" => Relation::Ne,
        "<" => Relation::Lt,
        "<=" => Relation::Le,
        ">" => Relation::Gt,
        ">=" => Relation::Ge,
        _ => return None,
    };
    Some((relation, matching))
}

/// The length and sign of a vector.
fn vector(val: &Val) -> Option<(u32, bool)> {
    match val.shape {
        Shape::Vector { dim, signed, .. } => Some((dim.len, signed)),
        _ => None,
    }
}

/// Which package an operation of `numeric_std` or `numeric_bit` is of. `numeric_bit` has the
/// same operations on `bit`; only the differences ask for it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Numeric {
    Std,
    Bit,
}

/// `1 to n`, the index range of most results of `std_logic_1164`.
fn up(val: Val) -> Val {
    match val.shape {
        Shape::Vector { dim, .. } => val.ranged(Dim::up(dim.len)),
        _ => val,
    }
}

/// `n - 1 downto 0`, the index range of the results of `numeric_std`.
fn down(val: Val) -> Val {
    match val.shape {
        Shape::Vector { dim, .. } => val.ranged(Dim::down(dim.len)),
        _ => val,
    }
}

impl Adapter<'_> {
    pub(super) fn package(
        &mut self,
        declaration: DeclarationId,
        result: Option<DeclarationId>,
        args: &[ExprId],
        e: &design::Expr,
    ) -> R<Val> {
        let d = &self.du().unit.declarations[declaration.index()];
        let (Some(Segment::Name { name: package, .. }), Some(Segment::Name { name, .. })) =
            (d.path.first(), d.path.last())
        else {
            return self.refuse(e.span, "call of an unnamed subprogram");
        };
        let (package, name) = (package.as_str(), name.as_str());
        let known = d.library.as_str() == "ieee" && result.is_some() && d.path.len() == 2;
        let done = match package {
            "std_logic_1164" if known => self.logic_1164(name, args, e)?,
            "numeric_std" if known => self.numeric(Numeric::Std, name, args, e)?,
            "numeric_bit" if known => self.numeric(Numeric::Bit, name, args, e)?,
            _ => None,
        };
        done.map_or_else(
            || self.refuse(e.span, format!("subprogram {package}.{name}")),
            Ok,
        )
    }

    /// The operations that both kinds of package have; `None` for any other.
    fn logic_operation(&mut self, name: &str, args: &[ExprId], span: SpanId) -> R<Option<Val>> {
        let val = match *args {
            [a] if name == "\"not\"" => self.unary(UnaryOp::Not, a, span)?,
            [a] => {
                let Some(op) = reduction(name) else {
                    return Ok(None);
                };
                let a = self.expr(a)?;
                self.reduce(op, &a, span)?
            }
            [a, b] => {
                let Some(op) = logic(name) else {
                    return Ok(None);
                };
                let (a, b) = (self.expr(a)?, self.expr(b)?);
                self.logical(op, &a, &b, span)?
            }
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    fn logic_1164(&mut self, name: &str, args: &[ExprId], e: &design::Expr) -> R<Option<Val>> {
        let span = e.span;
        if let Some(val) = self.logic_operation(name, args, span)? {
            return Ok(Some(up(val)));
        }
        let shift = match name {
            "\"sll\"" => Some(Shift::Left),
            "\"srl\"" => Some(Shift::Right),
            "\"rol\"" => Some(Shift::RotateLeft),
            "\"ror\"" => Some(Shift::RotateRight),
            _ => None,
        };
        if let (Some(shift), [a, n]) = (shift, args) {
            let (a, n) = (self.expr(*a)?, self.expr(*n)?);
            return self.shift(shift, a, &n, span).map(|v| Some(up(v)));
        }
        let val = match (name, args) {
            ("\"??\"", [a]) => self.unary(UnaryOp::Condition, *a, span)?,
            // The conversions of a driven bit, and of an array of them, keep it. The second
            // argument is the value for a metavalue, which no driven bit has.
            (
                "to_bit" | "to_bitvector" | "to_stdulogic" | "to_stdlogicvector"
                | "to_stdulogicvector" | "to_01" | "to_x01" | "to_x01z" | "to_ux01",
                [a, ..],
            ) => self.same_bits(name, *a, e)?,
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    /// The bits of `a` in the element type of the result of the conversion `name`.
    fn same_bits(&mut self, name: &str, a: ExprId, e: &design::Expr) -> R<Val> {
        let span = e.span;
        let val = self.expr(a)?;
        let Some(width) = val.shape.width().filter(|&w| w > 0) else {
            return self.refuse(span, "conversion of a composite value or null array");
        };
        if val.odd() {
            return self.refuse(span, "strength conversion of a constant metavalue");
        }
        let ty = *e.ty.known().ok_or(Stop)?;
        let shape = self
            .shape(self.unit, ty, Some(&val.shape))
            .or_else(|e| self.refuse(span, e))?;
        if shape.width() != Some(width) {
            return self.refuse(span, "conversion that changes the length");
        }
        let node = self.fit(&val, width, shape.flags(), span)?;
        let val = self.exact(node, width, &val, shape);
        Ok(if matches!(name, "to_x01" | "to_x01z" | "to_ux01") {
            up(val)
        } else {
            down(val)
        })
    }

    /// The value at `node`, which [`Adapter::fit`] made from `val` for `shape`.
    fn exact(&mut self, node: u32, width: u32, val: &Val, shape: Shape) -> Val {
        let ty = match val.node {
            Node::Expr(n) if n == node => val.ty,
            _ => self.bits(width, shape.flags(), None),
        };
        Val::new(Node::Expr(node), ty, shape)
    }

    fn numeric(
        &mut self,
        package: Numeric,
        name: &str,
        args: &[ExprId],
        e: &design::Expr,
    ) -> R<Option<Val>> {
        let span = e.span;
        if let Some(val) = self.logic_operation(name, args, span)? {
            // With a single bit as an operand the result is that of the operator on the plain
            // vector: `1 to n` in `std_logic_1164`, and that of the operand for `bit`.
            let single = args.iter().any(|&a| self.is_single(a));
            return Ok(Some(match (single, package) {
                (false, _) => down(val),
                (true, Numeric::Std) => up(val),
                (true, Numeric::Bit) => val,
            }));
        }
        if let (Some((relation, matching)), [a, b]) = (relation(name), args) {
            return self
                .numeric_relation(package, relation, matching, (*a, *b), e)
                .map(Some);
        }
        if let Some(val) = self.numeric_shift(name, args, span)? {
            return Ok(Some(val));
        }
        let val = match (name, args) {
            ("\"-\"", [a]) => {
                let a = self.expr(*a)?;
                let width = vector(&a).ok_or(Stop)?.0;
                self.negated(&a, width, span)?
            }
            ("\"abs\"", [a]) => {
                let val = self.expr(*a)?;
                let width = vector(&val).ok_or(Stop)?.0;
                self.magnitude(val, width, span)?
            }
            ("\"+\"", [a, b]) => self.numeric_sum(BinOp::Add, *a, *b, span)?,
            ("\"-\"", [a, b]) => self.numeric_sum(BinOp::Sub, *a, *b, span)?,
            ("\"*\"", [a, b]) => self.numeric_product(*a, *b, span)?,
            ("\"/\"", [a, b]) => self.numeric_quotient(Quotient::Div, *a, *b, span)?,
            ("\"rem\"", [a, b]) => self.numeric_quotient(Quotient::Rem, *a, *b, span)?,
            ("\"mod\"", [a, b]) => self.numeric_quotient(Quotient::Mod, *a, *b, span)?,
            ("minimum" | "maximum", [a, b]) => {
                let (vals, lengths) = self.numeric_operands(*a, *b, span)?;
                let mut vals = self.at_length(vals, lengths, span)?;
                let width = lengths[0].max(lengths[1]);
                for val in &mut vals {
                    let shape = resized(&val.shape, width, val.shape.flags().0);
                    let node = self.fit(val, width, shape.flags(), span)?;
                    let logic = val.logic.take();
                    *val = self.exact(node, width, val, shape).with_logic(logic);
                }
                self.extreme(name == "maximum", true, vals, span)?
            }
            ("resize", [a, n]) => self.numeric_resize(*a, *n, span)?,
            ("to_integer", [a]) => {
                let a = self.expr(*a)?;
                let (width, signed) = vector(&a).ok_or(Stop)?;
                if a.logic.iter().flatten().any(|&p| p == MAYBE) {
                    return self.refuse(span, "number of a value that can be a metavalue");
                }
                if a.has_meta() {
                    return Ok(Some(self.integer(0, span)));
                }
                let node = self.fit(&a, width, (signed, false), span)?;
                self.exact(node, width, &a, Shape::integer(width, signed))
            }
            ("to_unsigned" | "to_signed", [a, n]) => {
                let a = self.expr(*a)?;
                let width = self.new_length(*n, span)?;
                let shape = Shape::Vector {
                    elem: element(e, self),
                    signed: name == "to_signed",
                    dim: Dim::down(width),
                };
                let node = self.fit(&a, width, shape.flags(), span)?;
                self.exact(node, width, &a, shape)
            }
            ("std_match", [a, b]) => {
                let vals = [self.expr(*a)?, self.expr(*b)?];
                self.matching(true, vals, span)?
            }
            ("to_01" | "to_x01" | "to_x01z" | "to_ux01", [a, ..]) => self.same_bits(name, *a, e)?,
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    /// Whether the operand `id` is of a scalar type.
    fn is_single(&self, id: ExprId) -> bool {
        let unit = &self.du().unit;
        let ty = unit.exprs[id.index()].ty.known();
        ty.is_some_and(|ty| !matches!(unit.types[ty.index()].kind, TypeKind::Array { .. }))
    }

    /// The shifts and rotations; `None` for another name.
    fn numeric_shift(&mut self, name: &str, args: &[ExprId], span: SpanId) -> R<Option<Val>> {
        let [a, n] = *args else {
            return Ok(None);
        };
        // `sla` by a negative number is `shift_right`, which copies the sign.
        let (unsigned, signed) = match name {
            "shift_left" | "\"sll\"" => (Shift::Left, Shift::Left),
            "\"sla\"" => (Shift::Left, Shift::LeftSigned),
            "\"srl\"" => (Shift::Right, Shift::Right),
            "shift_right" | "\"sra\"" => (Shift::Right, Shift::RightSigned),
            "rotate_left" | "\"rol\"" => (Shift::RotateLeft, Shift::RotateLeft),
            "rotate_right" | "\"ror\"" => (Shift::RotateRight, Shift::RotateRight),
            _ => return Ok(None),
        };
        let (a, n) = (self.expr(a)?, self.expr(n)?);
        let (len, is_signed) = vector(&a).ok_or(Stop)?;
        let shift = if is_signed { signed } else { unsigned };
        let val = self.shift(shift, a, &n, span)?;
        // A shift to the right with the sign gives the operand itself when there is nothing to
        // shift, and then the result has the index range of the operand.
        let negative = matches!(n.node, Node::Integer(n, _) if n < 0);
        let copies = match shift {
            Shift::RightSigned => !negative,
            Shift::LeftSigned => negative,
            _ => false,
        };
        let itself = match n.node {
            Node::Integer(n, _) => Some(n == 0 || len <= 1),
            _ if len <= 1 => Some(true),
            _ => None,
        };
        Ok(Some(match (copies, itself) {
            (true, Some(true)) => val,
            (true, None) => {
                let own = val.loose
                    || !matches!(val.shape, Shape::Vector { dim, .. } if dim == Dim::down(len));
                Val { loose: own, ..val }
            }
            _ => down(val),
        }))
    }

    /// The operands of an operation of `numeric_std`, and the length that an operand which is
    /// no vector takes: that of the vector.
    fn numeric_operands(
        &mut self,
        left: ExprId,
        right: ExprId,
        span: SpanId,
    ) -> R<([Val; 2], [u32; 2])> {
        let (a, b) = (self.expr(left)?, self.expr(right)?);
        let lengths = match (vector(&a), vector(&b)) {
            (Some(own), Some(other)) => [own.0, other.0],
            (Some(own), None) => [own.0, own.0],
            (None, Some(other)) => [other.0, other.0],
            (None, None) => return self.refuse(span, "numeric operation without a vector"),
        };
        if lengths.contains(&0) {
            return self.refuse(span, "null array as an operand");
        }
        Ok(([a, b], lengths))
    }

    /// The shape of a result of `width` bits: that of the operand which is a vector.
    fn numeric_shape([a, b]: &[Val; 2], width: u32) -> Shape {
        let vector = if vector(a).is_some() { a } else { b };
        resized(&vector.shape, width, vector.shape.flags().0)
    }

    /// `+` and `-`: the length of the longer vector. An integer is taken at the length of the
    /// vector, and a single bit is added as 0 or 1.
    fn numeric_sum(&mut self, op: BinOp, l: ExprId, r: ExprId, span: SpanId) -> R<Val> {
        let (vals, lengths) = self.numeric_operands(l, r, span)?;
        let width = lengths[0].max(lengths[1]);
        let shape = Self::numeric_shape(&vals, width);
        let [a, b] = &vals;
        self.arithmetic(op, (a, b), (width, shape.flags()), shape, span)
    }

    /// The operands with an integer at the length of the vector: its low bits, as `to_unsigned`
    /// and `to_signed` give them.
    fn at_length(&mut self, vals: [Val; 2], lengths: [u32; 2], span: SpanId) -> R<[Val; 2]> {
        let shape = Self::numeric_shape(&vals, 1);
        let mut vals = vals;
        for (val, len) in vals.iter_mut().zip(lengths) {
            if vector(val).is_none() {
                let own = resized(&shape, len, shape.flags().0);
                let node = self.fit(val, len, own.flags(), span)?;
                *val = self.exact(node, len, val, own);
            }
        }
        Ok(vals)
    }

    /// `*`: the length is the sum of the lengths. An integer is taken at the length of the
    /// vector first.
    fn numeric_product(&mut self, l: ExprId, r: ExprId, span: SpanId) -> R<Val> {
        let (vals, lengths) = self.numeric_operands(l, r, span)?;
        let width = lengths[0] + lengths[1];
        let shape = Self::numeric_shape(&vals, width);
        let [a, b] = self.at_length(vals, lengths, span)?;
        self.arithmetic(BinOp::Mul, (&a, &b), (width, shape.flags()), shape, span)
    }

    /// `/` has the length of the left operand and `rem` and `mod` that of the right; with an
    /// integer it is the length of the vector. The operation is exact at a width that holds
    /// both operands.
    fn numeric_quotient(&mut self, op: Quotient, l: ExprId, r: ExprId, span: SpanId) -> R<Val> {
        let (vals, lengths) = self.numeric_operands(l, r, span)?;
        let length = match op {
            Quotient::Div => lengths[0],
            Quotient::Rem | Quotient::Mod => lengths[1],
        };
        let shape = Self::numeric_shape(&vals, length);
        let flags = shape.flags();
        let [a, b] = vals;
        if flags.0 && op == Quotient::Mod {
            return self.refuse(span, "signed `mod`");
        }
        if flags.0 && vector(&a).is_none() {
            return self.refuse(span, "division of an integer by a signed vector");
        }
        // Without a sign `mod` and `rem` agree.
        let xop = if op == Quotient::Div {
            BinOp::Div
        } else {
            BinOp::Mod
        };
        let holds =
            |v: &Val| v.shape.width().unwrap_or(1) + u32::from(flags.0 && !v.shape.flags().0);
        let width = holds(&a).max(holds(&b));
        let wide = resized(&shape, width, flags.0);
        if !(flags.0 && op == Quotient::Div && vector(&b).is_none() && holds(&b) > length) {
            let val = self.arithmetic(xop, (&a, &b), (width, flags), wide, span)?;
            let node = self.fit(&val, length, flags, span)?;
            return Ok(self.exact(node, length, &val, shape));
        }
        // `signed / integer` is 0 for a divisor that does not fit the vector. The exact quotient
        // is 0 for each of them but one: the least number of the vector by its negation.
        let odd = self.integer(1 << (length - 1), span);
        let b = self.once(b, span)?;
        let zero = self.integer(0, span);
        let node = self.fit(&zero, length, flags, span)?;
        let zero = self.exact(node, length, &zero, shape.clone());
        if let Node::Integer(n, _) = b.node
            && !(-(1 << (length - 1))..1 << (length - 1)).contains(&n)
        {
            return Ok(zero);
        }
        let again = self.again(&b);
        let val = self.arithmetic(xop, (&a, &again), (width, flags), wide, span)?;
        let node = self.fit(&val, length, flags, span)?;
        let val = self.exact(node, length, &val, shape);
        if matches!(b.node, Node::Integer(..)) {
            return Ok(val);
        }
        let is_odd = self.compare(Relation::Eq, &b, &odd, span)?;
        self.choose(&is_odd, &zero, &val, span)
    }

    /// The relations compare numbers, whatever the lengths. A matching one of `numeric_std`
    /// takes an integer at the length of the vector first; the others do not. A metavalue makes
    /// every ordinary relation but `/=` false.
    fn numeric_relation(
        &mut self,
        package: Numeric,
        relation: Relation,
        matching: bool,
        (left, right): (ExprId, ExprId),
        e: &design::Expr,
    ) -> R<Val> {
        let span = e.span;
        let mark = self.mark();
        let (vals, lengths) = self.numeric_operands(left, right, span)?;
        let val = if matching && package == Numeric::Std {
            let vals = self.at_length(vals, lengths, span)?;
            let odd = vals.iter().any(Val::odd);
            match relation {
                Relation::Eq | Relation::Ne if odd => {
                    self.matching(relation == Relation::Eq, vals, span)?
                }
                _ if odd => return self.refuse(span, "matching order with a metavalue"),
                _ => self.compare(relation, &vals[0], &vals[1], span)?,
            }
        } else if self.meta([&vals[0], &vals[1]], span)? {
            self.back(&mark);
            self.bit(relation == Relation::Ne, Shape::BOOLEAN, span)
        } else {
            self.compare(relation, &vals[0], &vals[1], span)?
        };
        self.as_type_of(&val, e)
    }

    /// The static length that `resize`, `to_unsigned` and `to_signed` give their result: a
    /// number, or that of a vector.
    fn new_length(&mut self, id: ExprId, span: SpanId) -> R<u32> {
        let mark = self.mark();
        let size = self.expr(id)?;
        self.back(&mark);
        let width = match (size.node, vector(&size)) {
            (_, Some((len, _))) => Some(len),
            (Node::Integer(n, _), None) => u32::try_from(n).ok(),
            _ => None,
        };
        match width {
            Some(0) => self.refuse(span, "resize to a null array"),
            Some(width) if width > MAX_WIDTH => {
                self.refuse(span, format!("value wider than {MAX_WIDTH} bits"))
            }
            Some(width) => Ok(width),
            None => self.refuse(span, "resize to a length that is not static"),
        }
    }

    /// `resize`: a signed value that gets shorter keeps its sign bit (IEEE 1076-2008 16.8,
    /// function R.1), any other keeps its low bits.
    fn numeric_resize(&mut self, id: ExprId, size: ExprId, span: SpanId) -> R<Val> {
        let width = self.new_length(size, span)?;
        let val = self.expr(id)?;
        let Some((len, signed)) = vector(&val).filter(|v| v.0 > 0) else {
            return self.refuse(span, "resize of a null array");
        };
        let shape = resized(&val.shape, width, signed);
        // The elements are copied, so a weak value stays one.
        let logic = val.odd().then(|| {
            let old = val.elements();
            let sign = if signed { old[0] } else { LOGIC_ZERO };
            let (new, kept) = (width as usize, width.min(len) as usize);
            let mut logic = vec![sign; new - kept];
            logic.extend(&old[old.len() - kept..]);
            if signed {
                logic[0] = sign;
            }
            logic
        });
        if !signed || width >= len {
            let node = self.fit(&val, width, shape.flags(), span)?;
            return Ok(self.exact(node, width, &val, shape).with_logic(logic));
        }
        let val = self.once(val, span)?;
        let sign = self.low_bits(&val, len - 1, 1, span)?;
        let mut items = vec![sign];
        if width > 1 {
            let again = self.again(&val);
            items.push(self.low_bits(&again, 0, width - 1, span)?);
        }
        Ok(self.joined(items, width, shape, span).with_logic(logic))
    }
}

/// The element type of the vector that a conversion from an integer gives.
fn element(e: &design::Expr, a: &Adapter<'_>) -> Class {
    let unit = &a.du().unit;
    let of_std = e.ty.known().is_some_and(|ty| {
        let base = unit.types[ty.index()].base;
        matches!(base, design::BaseType::Declared(d)
            if unit.expanded_name(d).starts_with("ieee.numeric_std."))
    });
    if of_std { Class::Logic } else { Class::Bit }
}
