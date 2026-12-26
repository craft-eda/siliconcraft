//! The operations of the bundled packages `std_logic_1164`, `numeric_std` and `numeric_bit`
//! (IEEE 1076-2008 16.7, 16.8), by the identity that `downto` gives them.

use downto::design::{self, DeclarationId, ExprId, Segment, SpanId, UnaryOp};
use sc_frontend::exchange::model::{BinOp, UnaryOp as XUnary};

use super::expr::{Node, Val};
use super::ops::{Logic, Relation, Shift, resized};
use super::shape::{Class, Shape};
use super::{Adapter, R, Stop};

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
            "numeric_std" | "numeric_bit" if known => self.numeric(name, args, e)?,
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
            return Ok(Some(val));
        }
        let val = match (name, args) {
            ("\"??\"", [a]) => self.unary(UnaryOp::Condition, *a, span)?,
            ("\"sll\"", [a, n]) => self.shift(Shift::Left, *a, *n, span)?,
            ("\"srl\"", [a, n]) => self.shift(Shift::Right, *a, *n, span)?,
            ("\"rol\"", [a, n]) => self.shift(Shift::RotateLeft, *a, *n, span)?,
            ("\"ror\"", [a, n]) => self.shift(Shift::RotateRight, *a, *n, span)?,
            // The conversions of a driven bit, and of an array of them, keep it. The second
            // argument is the value for a metavalue, which no driven bit has.
            (
                "to_bit" | "to_bitvector" | "to_stdulogic" | "to_stdlogicvector"
                | "to_stdulogicvector" | "to_01" | "to_x01" | "to_x01z" | "to_ux01",
                [a, ..],
            ) => self.same_bits(*a, e)?,
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    /// The bits of `a` in the element type of the result.
    fn same_bits(&mut self, a: ExprId, e: &design::Expr) -> R<Val> {
        let span = e.span;
        let val = self.expr(a)?;
        let Some(width) = val.shape.width().filter(|&w| w > 0) else {
            return self.refuse(span, "conversion of a composite value or null array");
        };
        if val
            .logic
            .iter()
            .flatten()
            .any(|&p| !matches!(p, super::shape::LOGIC_ZERO | super::shape::LOGIC_ONE))
        {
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
        Ok(self.exact(node, width, &val, shape))
    }

    /// The value at `node`, which [`Adapter::fit`] made from `val` for `shape`.
    fn exact(&mut self, node: u32, width: u32, val: &Val, shape: Shape) -> Val {
        let ty = match val.node {
            Node::Expr(n) if n == node => val.ty,
            _ => self.bits(width, shape.flags(), None),
        };
        Val {
            node: Node::Expr(node),
            ty,
            shape,
            logic: None,
        }
    }

    fn numeric(&mut self, name: &str, args: &[ExprId], e: &design::Expr) -> R<Option<Val>> {
        let span = e.span;
        if let Some(val) = self.logic_operation(name, args, span)? {
            return Ok(Some(val));
        }
        if let (Some((relation, matching)), [a, b]) = (relation(name), args) {
            return self
                .numeric_relation(relation, matching, (*a, *b), e)
                .map(Some);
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
                self.magnitude(*a, &val, width, span)?
            }
            ("\"+\"", [a, b]) => self.numeric_sum(BinOp::Add, *a, *b, span)?,
            ("\"-\"", [a, b]) => self.numeric_sum(BinOp::Sub, *a, *b, span)?,
            ("\"*\"", [a, b]) => self.numeric_product(*a, *b, span)?,
            ("\"/\"", [a, b]) => self.numeric_quotient(BinOp::Div, *a, *b, span)?,
            ("\"rem\"", [a, b]) => self.numeric_quotient(BinOp::Mod, *a, *b, span)?,
            ("\"mod\"", [a, b]) => {
                let mark = self.module.exprs.len();
                let signed = self.expr(*a)?.shape.flags().0 || self.expr(*b)?.shape.flags().0;
                self.module.exprs.truncate(mark);
                // Without a sign `mod` and `rem` agree.
                if signed {
                    return self.refuse(span, "signed `mod`");
                }
                self.numeric_quotient(BinOp::Mod, *a, *b, span)?
            }
            ("minimum" | "maximum", [a, b]) => {
                let mark = self.module.exprs.len();
                let vectors =
                    vector(&self.expr(*a)?).is_some() && vector(&self.expr(*b)?).is_some();
                self.module.exprs.truncate(mark);
                if !vectors {
                    return self.refuse(span, format!("`{name}` of a vector and an integer"));
                }
                self.extreme(name == "maximum", *a, *b, span)?
            }
            ("shift_left" | "\"sll\"" | "\"sla\"", [a, n]) => {
                self.shift(Shift::Left, *a, *n, span)?
            }
            ("\"srl\"", [a, n]) => self.shift(Shift::Right, *a, *n, span)?,
            ("shift_right" | "\"sra\"", [a, n]) => {
                let mark = self.module.exprs.len();
                let signed = self.expr(*a)?.shape.flags().0;
                self.module.exprs.truncate(mark);
                let shift = if signed {
                    Shift::RightSigned
                } else {
                    Shift::Right
                };
                self.shift(shift, *a, *n, span)?
            }
            ("rotate_left" | "\"rol\"", [a, n]) => self.shift(Shift::RotateLeft, *a, *n, span)?,
            ("rotate_right" | "\"ror\"", [a, n]) => self.shift(Shift::RotateRight, *a, *n, span)?,
            ("resize", [a, n]) => self.numeric_resize(*a, *n, span)?,
            ("to_integer", [a]) => {
                let a = self.expr(*a)?;
                let (width, signed) = vector(&a).ok_or(Stop)?;
                let node = self.fit(&a, width, (signed, false), span)?;
                self.exact(node, width, &a, Shape::integer(width, signed))
            }
            ("to_unsigned" | "to_signed", [a, n]) => {
                let a = self.expr(*a)?;
                let width = self.new_length(*n, span)?;
                let shape = Shape::Vector {
                    elem: element(e, self),
                    signed: name == "to_signed",
                    dim: super::shape::Dim::down(width),
                };
                let node = self.fit(&a, width, shape.flags(), span)?;
                self.exact(node, width, &a, shape)
            }
            ("std_match", [a, b]) => self.matching(true, *a, *b, span)?,
            ("to_01" | "to_x01" | "to_x01z" | "to_ux01", [a, ..]) => self.same_bits(*a, e)?,
            _ => return Ok(None),
        };
        Ok(Some(val))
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

    /// `/` has the length of the left operand and `rem` that of the right; with an integer it
    /// is the length of the vector. The operation is exact at a width that holds both.
    fn numeric_quotient(&mut self, op: BinOp, l: ExprId, r: ExprId, span: SpanId) -> R<Val> {
        let (vals, lengths) = self.numeric_operands(l, r, span)?;
        let length = if op == BinOp::Div {
            lengths[0]
        } else {
            lengths[1]
        };
        let shape = Self::numeric_shape(&vals, length);
        let flags = shape.flags();
        let [a, b] = &vals;
        if flags.0 && vector(a).is_none() {
            return self.refuse(span, "division of an integer by a signed vector");
        }
        let width = a.shape.width().max(b.shape.width()).unwrap_or(length);
        let wide = resized(&shape, width, flags.0);
        let val = self.arithmetic(op, (a, b), (width, flags), wide, span)?;
        let node = self.fit(&val, length, flags, span)?;
        Ok(self.exact(node, length, &val, shape))
    }

    /// The relations compare numbers, whatever the lengths; a matching one takes an integer at
    /// the length of the vector first, and an ordinary one does not. A metavalue makes every relation
    /// but `/=` false.
    fn numeric_relation(
        &mut self,
        relation: Relation,
        matching: bool,
        (left, right): (ExprId, ExprId),
        e: &design::Expr,
    ) -> R<Val> {
        let span = e.span;
        let mark = self.module.exprs.len();
        let (vals, lengths) = self.numeric_operands(left, right, span)?;
        let [a, b] = if matching {
            self.at_length(vals, lengths, span)?
        } else {
            vals
        };
        let val = if matching {
            let any = self.wildcards(&a, span)? || self.wildcards(&b, span)?;
            if any && matches!(relation, Relation::Eq | Relation::Ne) {
                self.module.exprs.truncate(mark);
                self.matching(relation == Relation::Eq, left, right, span)?
            } else if any {
                return self.refuse(span, "matching order with a metavalue");
            } else {
                self.compare(relation, &a, &b, span)?
            }
        } else if self.meta([&a, &b], span)? {
            self.module.exprs.truncate(mark);
            self.bit(relation == Relation::Ne, Shape::BOOLEAN, span)
        } else {
            self.compare(relation, &a, &b, span)?
        };
        self.as_type_of(&val, e)
    }

    /// The static length that `resize`, `to_unsigned` and `to_signed` give their result: a
    /// number, or that of a vector.
    fn new_length(&mut self, id: ExprId, span: SpanId) -> R<u32> {
        let mark = self.module.exprs.len();
        let size = self.expr(id)?;
        self.module.exprs.truncate(mark);
        let width = match (size.node, vector(&size)) {
            (_, Some((len, _))) => Some(len),
            (Node::Integer(n, _), None) => u32::try_from(n).ok(),
            _ => None,
        };
        match width {
            Some(0) => self.refuse(span, "resize to a null array"),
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
        if !signed || width >= len {
            let node = self.fit(&val, width, shape.flags(), span)?;
            return Ok(self.exact(node, width, &val, shape));
        }
        let sign = self.low_bits(&val, len - 1, 1, span)?;
        let mut items = vec![sign];
        if width > 1 {
            let again = self.expr(id)?;
            items.push(self.low_bits(&again, 0, width - 1, span)?);
        }
        Ok(self.joined(items, width, shape, span))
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
