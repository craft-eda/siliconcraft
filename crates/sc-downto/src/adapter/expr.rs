//! Names, constants, aggregates and conversions as expressions of a module.

use downto::design::{
    Association, Bounds, Choice, ExprId, ExprKind, Init, Known, ObjectId, ObjectKind, SpanId,
    TypeId, TypeKind, Value,
};
use sc_frontend::exchange::model::{ConvKind, Expr, Type};

use super::shape::{Bit, Shape, hex, integer_bits, packed_bits, part};
use super::{Adapter, R, Stop};
use crate::vhdl::{Class, Dim, LOGIC_ONE, LOGIC_WEAK, LOGIC_ZERO, integer_width, positions};

/// The deepest nesting of an expression that is mapped. The mapping recurses, so a deeper one
/// could overflow the stack.
pub(super) const MAX_DEPTH: u32 = 256;

/// The most bits of a packed value, as `sc_word::MAX_WIDTH`.
pub(super) const MAX_WIDTH: u32 = 1 << 24;

/// The most expressions that are made for one module.
pub(super) const MAX_EXPRS: usize = 1 << 22;

/// The element of [`Val::logic`] that a circuit drives, so it is `'0'`, `'1'` or no value that a
/// comparison names.
pub(super) const DRIVEN: u8 = 9;
/// The element of [`Val::logic`] that can be a metavalue or a weak value, unknown which.
pub(super) const MAYBE: u8 = 10;

/// How many selects and conversions of a name are written again and not put on a net.
const CHEAP: u32 = 3;

/// The value of an expression.
#[derive(Clone, Debug)]
pub(super) struct Val {
    pub(super) node: Node,
    /// The exchange type of the node.
    pub(super) ty: u32,
    pub(super) shape: Shape,
    /// The position numbers of the `std_ulogic` elements, or [`DRIVEN`] or [`MAYBE`], when a
    /// constant is in the value: it has more values than its bits. A composite value has one
    /// [`MAYBE`] when any part of it has such an element.
    pub(super) logic: Option<Vec<u8>>,
    /// Whether the index range depends on values, so that `shape` may have another one.
    pub(super) loose: bool,
}

impl Val {
    pub(super) fn new(node: Node, ty: u32, shape: Shape) -> Self {
        Self {
            node,
            ty,
            shape,
            logic: None,
            loose: false,
        }
    }

    pub(super) fn with_logic(self, logic: Option<Vec<u8>>) -> Self {
        Self { logic, ..self }
    }

    /// With the index range `dim` of the same length.
    pub(super) fn ranged(mut self, dim: Dim) -> Self {
        if let Shape::Vector { dim: own, .. } = &mut self.shape {
            *own = dim;
            self.loose = false;
        }
        self
    }

    /// The elements of a packed value, as [`Val::logic`] has them.
    pub(super) fn elements(&self) -> Vec<u8> {
        self.logic.clone().unwrap_or_else(|| {
            let len = match &self.shape {
                Shape::Vector { dim, .. } => dim.len,
                _ => 1,
            };
            vec![DRIVEN; len as usize]
        })
    }

    /// Whether an element is not `'0'`, `'1'` or driven.
    pub(super) fn odd(&self) -> bool {
        self.logic.iter().flatten().any(|&p| odd(p))
    }

    /// Whether an element is or can be a metavalue. A weak value is none: an operation that
    /// computes reads it as 0 or 1. Ask [`Val::odd`] about a result that copies elements.
    pub(super) fn has_meta(&self) -> bool {
        let meta = |p: u8| odd(p) && !LOGIC_WEAK.contains(&p);
        self.logic.iter().flatten().any(|&p| meta(p))
    }
}

fn odd(p: u8) -> bool {
    ![LOGIC_ZERO, LOGIC_ONE, DRIVEN].contains(&p)
}

/// The elements of parts as one list; none when all are driven.
pub(super) fn all_logic(parts: Vec<u8>) -> Option<Vec<u8>> {
    parts.iter().any(|&p| p != DRIVEN).then_some(parts)
}

/// [`Val::logic`] of a composite value of these parts.
fn any_odd(odd: bool) -> Option<Vec<u8>> {
    odd.then(|| vec![MAYBE])
}

/// Where a value is.
#[derive(Clone, Copy, Debug)]
pub(super) enum Node {
    /// An expression of the module.
    Expr(u32),
    /// An integer constant that has no expression yet: its width is that of its use.
    Integer(i64, SpanId),
    /// A null array, which has no bits.
    Null,
}

impl Adapter<'_> {
    pub(super) fn known_shape(&mut self, unit: usize, ty: Known<TypeId>, span: SpanId) -> R<Shape> {
        let ty = *ty.known().ok_or(Stop)?;
        self.shape(unit, ty, None).or_else(|e| self.refuse(span, e))
    }

    /// The width, sign and state of the type `ty`, when it is packed.
    pub(super) fn packed(&self, ty: u32) -> Option<(u32, (bool, bool))> {
        match self.ex.types.get(ty as usize)? {
            Type::Bits {
                width,
                signed,
                four_state,
                ..
            } => Some((*width, (*signed, *four_state))),
            Type::Array { .. } | Type::Struct { .. } => None,
        }
    }

    /// The expression of a value that has one.
    pub(super) fn node(&mut self, val: &Val, span: SpanId) -> R<u32> {
        match val.node {
            Node::Expr(e) => Ok(e),
            Node::Integer(v, at) => {
                let (width, signed) = integer_width(v.min(0), v);
                let bits = integer_bits(v, width);
                Ok(self.bits_const(&bits, (signed, false), None, at))
            }
            Node::Null => self.refuse(span, "null array as an operand"),
        }
    }

    pub(super) fn packed_value(&mut self, e: Expr, ty: u32, shape: Shape) -> Val {
        Val::new(Node::Expr(self.push(e)), ty, shape)
    }

    /// `val`, which is then written more than once: an expression of the exchange has one
    /// parent, so one that is not cheap to write again is put on a net.
    pub(super) fn once(&mut self, val: Val, span: SpanId) -> R<Val> {
        match val.node {
            Node::Expr(e) if !self.is_cheap(e, CHEAP) => {}
            _ => return Ok(val),
        }
        let net = self.net("op", &val.shape, span);
        self.assign(&net, &val, span)?;
        let net = self.again(&net);
        Ok(Val {
            node: net.node,
            ty: net.ty,
            ..val
        })
    }

    fn is_cheap(&self, e: u32, depth: u32) -> bool {
        match &self.module.exprs[e as usize] {
            Expr::Ref { .. } | Expr::Const { .. } => true,
            Expr::Conv { a, .. } => depth > 0 && self.is_cheap(*a, depth - 1),
            Expr::Range { base, .. } | Expr::Field { base, .. } => {
                depth > 0 && self.is_cheap(*base, depth - 1)
            }
            Expr::Index { base, index, .. } => {
                let constant = matches!(self.module.exprs[*index as usize], Expr::Const { .. });
                depth > 0 && constant && self.is_cheap(*base, depth - 1)
            }
            _ => false,
        }
    }

    /// The value of [`Adapter::once`] for one more use.
    pub(super) fn again(&mut self, val: &Val) -> Val {
        match val.node {
            Node::Expr(e) => Val {
                node: Node::Expr(self.copy(e)),
                ..val.clone()
            },
            _ => val.clone(),
        }
    }

    fn copy(&mut self, e: u32) -> u32 {
        let mut expr = self.module.exprs[e as usize].clone();
        if let Expr::Conv { a, .. } | Expr::Range { base: a, .. } | Expr::Field { base: a, .. } =
            &mut expr
        {
            *a = self.copy(*a);
        }
        if let Expr::Index { base, index, .. } = &mut expr {
            *base = self.copy(*base);
            *index = self.copy(*index);
        }
        self.push(expr)
    }

    fn bits_const(
        &mut self,
        bits: &[Bit],
        flags: (bool, bool),
        packed: Option<[i32; 2]>,
        span: SpanId,
    ) -> u32 {
        let ty = self.bits(super::index(bits.len()), flags, packed);
        let span = self.span(span);
        self.push(Expr::Const {
            value: hex(bits, Bit::One),
            x: hex(bits, Bit::X),
            z: hex(bits, Bit::Z),
            ty,
            span,
        })
    }

    pub(super) fn integer(&mut self, v: i64, span: SpanId) -> Val {
        let (width, signed) = integer_width(v.min(0), v);
        Val::new(
            Node::Integer(v, span),
            self.bits(width, (signed, false), None),
            Shape::integer(width, signed),
        )
    }

    /// A constant of one bit: `true` or `'1'` for `v`.
    pub(super) fn bit(&mut self, v: bool, shape: Shape, span: SpanId) -> Val {
        let bit = if v { Bit::One } else { Bit::Zero };
        let e = self.bits_const(&[bit], shape.flags(), None, span);
        Val::new(Node::Expr(e), self.bits(1, shape.flags(), None), shape)
    }

    pub(super) fn reference(&mut self, var: u32, shape: &Shape, span: SpanId) -> Val {
        let ty = self.declared(shape);
        let span = self.span(span);
        self.packed_value(Expr::Ref { var, ty, span }, ty, shape.clone())
    }

    /// The value `value` of `shape`.
    pub(super) fn constant(&mut self, value: &Value, shape: &Shape, span: SpanId) -> R<Val> {
        let (class, width) = match shape {
            Shape::Scalar { class, width, .. } => (*class, *width),
            Shape::Vector { elem, dim, .. } => (*elem, dim.len),
            Shape::Array { .. } | Shape::Record { .. } => {
                return self.composite_constant(value, shape, span);
            }
        };
        let Some(elements) = positions(value) else {
            return self.refuse(span, "constant of a type without bits");
        };
        if let (Class::Integer, [v]) = (class, &*elements) {
            return Ok(self.integer(*v, span));
        }
        let bits = packed_bits(&elements, class, width);
        let Some(bits) = bits.filter(|b| b.len() == width as usize) else {
            return self.refuse(span, "constant whose length differs from that of its type");
        };
        let logic = (class == Class::Logic)
            .then(|| elements.iter().map(|&p| u8::try_from(p).ok()).collect())
            .flatten();
        let packed = match shape {
            Shape::Vector { dim, .. } => Some([dim.left, dim.right]),
            _ => None,
        };
        let (node, ty) = if bits.is_empty() {
            (Node::Null, 0)
        } else {
            let e = self.bits_const(&bits, shape.flags(), packed, span);
            (Node::Expr(e), self.bits(width, shape.flags(), packed))
        };
        Ok(Val::new(node, ty, shape.clone()).with_logic(logic))
    }

    fn composite_constant(&mut self, value: &Value, shape: &Shape, span: SpanId) -> R<Val> {
        let (shapes, ty): (Vec<&Shape>, u32) = match shape {
            Shape::Array { dim, elem, ty } => {
                if let (Value::Array(a), Shape::Array { .. }) = (value, &**elem)
                    && a.ranges.len() > 1
                {
                    return self.refuse(span, "constant of an array of several dimensions");
                }
                (vec![&**elem; dim.len as usize], *ty)
            }
            Shape::Record { fields, ty } => (fields.iter().map(|f| &f.1).collect(), *ty),
            Shape::Scalar { .. } | Shape::Vector { .. } => return Err(Stop),
        };
        let mut items = Vec::with_capacity(shapes.len());
        let mut odd = false;
        for (i, shape) in shapes.iter().enumerate() {
            self.room(span)?;
            let Some(value) = part(value, i) else {
                return self.refuse(span, "constant whose length differs from that of its type");
            };
            let item = self.constant(&value, shape, span)?;
            odd |= item.odd();
            items.push(self.fit_to(&item, shape, span)?);
        }
        if part(value, items.len()).is_some() {
            return self.refuse(span, "constant whose length differs from that of its type");
        }
        let e = Expr::Pattern {
            items,
            ty,
            span: self.span(span),
        };
        Ok(self
            .packed_value(e, ty, shape.clone())
            .with_logic(any_odd(odd)))
    }

    /// The bits of `val` at `width` with the sign and state `flags`. A wider result is extended
    /// by the sign of `val`; a narrower one keeps the low bits.
    pub(super) fn fit(
        &mut self,
        val: &Val,
        width: u32,
        flags: (bool, bool),
        span: SpanId,
    ) -> R<u32> {
        if let Node::Integer(v, at) = val.node {
            let bits = integer_bits(v, width);
            return Ok(self.bits_const(&bits, flags, None, at));
        }
        let a = self.node(val, span)?;
        let Some((from, own)) = self.packed(val.ty) else {
            return self.refuse(span, "composite value where bits are needed");
        };
        if (from, own) == (width, flags) {
            return Ok(a);
        }
        let kind = if from == width {
            ConvKind::Keep
        } else {
            ConvKind::Resize
        };
        let ty = self.bits(width, flags, None);
        let span = self.span(span);
        Ok(self.push(Expr::Conv { kind, a, ty, span }))
    }

    /// `val` as a value of the declared `shape`.
    pub(super) fn fit_to(&mut self, val: &Val, shape: &Shape, span: SpanId) -> R<u32> {
        match (shape, &val.shape) {
            (Shape::Scalar { width, .. }, Shape::Scalar { .. }) => {
                self.fit(val, *width, shape.flags(), span)
            }
            (Shape::Vector { dim, .. }, Shape::Vector { dim: own, .. }) => {
                if dim.len != own.len {
                    return self.refuse(
                        span,
                        format!("array of length {} where {} is needed", own.len, dim.len),
                    );
                }
                self.fit(val, dim.len, shape.flags(), span)
            }
            (Shape::Array { ty, .. }, Shape::Array { ty: own, .. })
            | (Shape::Record { ty, .. }, Shape::Record { ty: own, .. })
                if ty == own =>
            {
                self.node(val, span)
            }
            _ => self.refuse(span, "composite value of another index range"),
        }
    }

    /// The two sides of an assignment of `rhs` to the target `lhs`.
    pub(super) fn assignment(&mut self, lhs: &Val, rhs: &Val, span: SpanId) -> R<(u32, u32)> {
        let l = self.node(lhs, span)?;
        // The sign of the target's bits is that of its node; the lengths are those of the name.
        if let (Some((width, flags)), Some(from)) = (self.packed(lhs.ty), rhs.shape.width()) {
            if lhs.shape.width() == Some(from) || matches!(lhs.shape, Shape::Scalar { .. }) {
                return Ok((l, self.fit(rhs, width, flags, span)?));
            }
            return self.refuse(
                span,
                format!("array of length {from} assigned to one of length {width}"),
            );
        }
        let shape = lhs.shape.clone();
        Ok((l, self.fit_to(rhs, &shape, span)?))
    }

    /// The value of expression `id`.
    pub(super) fn expr(&mut self, id: ExprId) -> R<Val> {
        let val = self.nested(id, |a| a.expr_kind(id))?;
        if val.shape.width().is_some_and(|w| w > MAX_WIDTH) {
            let span = self.du().unit.exprs[id.index()].span;
            return self.refuse(span, format!("value wider than {MAX_WIDTH} bits"));
        }
        self.meta_operand |= val.has_meta();
        Ok(val)
    }

    /// Refuses a module with too many expressions.
    fn room(&mut self, span: SpanId) -> R<()> {
        if self.made > self.max_exprs {
            let text = format!("module with more than {} expressions", self.max_exprs);
            return self.refuse(span, text);
        }
        Ok(())
    }

    fn nested(&mut self, id: ExprId, f: impl FnOnce(&mut Self) -> R<Val>) -> R<Val> {
        let span = self.du().unit.exprs[id.index()].span;
        if self.depth >= MAX_DEPTH {
            return self.refuse(
                span,
                format!("expression nested deeper than {MAX_DEPTH} levels"),
            );
        }
        self.room(span)?;
        self.depth += 1;
        let val = f(self);
        self.depth -= 1;
        val
    }

    fn expr_kind(&mut self, id: ExprId) -> R<Val> {
        let unit = &self.du().unit;
        let e = &unit.exprs[id.index()];
        let span = e.span;
        match &e.kind {
            ExprKind::Value(value) => self.value(value, e.ty, span),
            ExprKind::Object(object) => self.object(*object, span),
            ExprKind::Global(global) => {
                let global = &unit.globals[global.index()];
                match (&global.kind, &global.init) {
                    (ObjectKind::Constant, Some(Init::Value(Known::Known(value)))) => {
                        self.value(value, global.ty, span)
                    }
                    (ObjectKind::Constant, Some(Init::Value(Known::Unknown(_)))) => Err(Stop),
                    _ => self.refuse(span, "signal or variable declared outside the unit"),
                }
            }
            ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::Field { .. } => {
                self.part_of(id, false)
            }
            ExprKind::Convert(a) | ExprKind::Qualify(a) => {
                let val = self.expr(*a)?;
                let ty = *e.ty.known().ok_or(Stop)?;
                self.convert(val, ty, span)
            }
            ExprKind::Aggregate(associations) => {
                let ty = *e.ty.known().ok_or(Stop)?;
                self.aggregate(associations, ty, span)
            }
            ExprKind::Call(call) => self.call(call, e),
            ExprKind::Attribute { attribute, .. } => {
                self.refuse(span, format!("attribute `{attribute}` of a signal"))
            }
            ExprKind::Dereference(_) => self.refuse(span, "dereference"),
            ExprKind::Allocate(_) => self.refuse(span, "allocator"),
            ExprKind::Unknown(_) => Err(Stop),
        }
    }

    fn value(&mut self, value: &Value, ty: Known<TypeId>, span: SpanId) -> R<Val> {
        let ty = *ty.known().ok_or(Stop)?;
        // The subtype of a constant can leave its range open, and the value has it.
        let own = match value {
            Value::Array(a) if a.ranges.len() == 1 => {
                let dim = Dim::of(&a.ranges[0]).or_else(|e| self.refuse(span, e))?;
                Some(Shape::Vector {
                    elem: Class::Bit,
                    signed: false,
                    dim,
                })
            }
            _ => None,
        };
        let shape = self
            .shape(self.unit, ty, own.as_ref())
            .or_else(|e| self.refuse(span, e))?;
        self.constant(value, &shape, span)
    }

    fn object(&mut self, id: ObjectId, span: SpanId) -> R<Val> {
        let object = &self.du().unit.objects[id.index()];
        match (&object.kind, &object.init) {
            (ObjectKind::Port { .. } | ObjectKind::Signal { .. }, _) => {
                // A signal without a variable was reported at its declaration.
                let var = *self.vars.get(&id).ok_or(Stop)?;
                let shape = self.known_shape(self.unit, object.ty, span)?;
                Ok(self.reference(var, &shape, span))
            }
            (ObjectKind::Constant, Some(Init::Value(Known::Known(value)))) => {
                self.value(value, object.ty, span)
            }
            (ObjectKind::Constant, Some(Init::Value(Known::Unknown(_)))) => Err(Stop),
            _ => self.refuse(span, format!("object `{}` in an expression", object.name)),
        }
    }

    /// An indexed name, slice or record element, as a value or as a target.
    fn part_of(&mut self, id: ExprId, target: bool) -> R<Val> {
        let e = &self.du().unit.exprs[id.index()];
        let span = e.span;
        let mut prefix = |id| {
            if target {
                self.target(id)
            } else {
                self.expr(id)
            }
        };
        match &e.kind {
            ExprKind::Index {
                prefix: base,
                indexes,
            } => {
                let mut val = prefix(*base)?;
                for &i in indexes {
                    let i = self.expr(i)?;
                    val = self.index(&val, &i, span)?;
                }
                Ok(val)
            }
            ExprKind::Slice {
                prefix: base,
                range,
            } => {
                let val = prefix(*base)?;
                let Bounds::Static(range) = range else {
                    return self.refuse(span, "slice with bounds that are not static");
                };
                let dim = Dim::of(range).or_else(|e| self.refuse(span, e))?;
                self.slice(&val, dim, span)
            }
            ExprKind::Field {
                prefix: base,
                field,
            } => {
                let val = prefix(*base)?;
                self.field(&val, *field, span)
            }
            _ => Err(Stop),
        }
    }

    /// The element of `val` at `index`.
    pub(super) fn index(&mut self, val: &Val, index: &Val, span: SpanId) -> R<Val> {
        let (dim, shape) = match &val.shape {
            Shape::Vector { elem, dim, .. } => (
                *dim,
                Shape::Scalar {
                    class: *elem,
                    width: 1,
                    signed: false,
                },
            ),
            Shape::Array { dim, elem, .. } => (*dim, (**elem).clone()),
            Shape::Scalar { .. } | Shape::Record { .. } => {
                return self.refuse(span, "index of a value that is no array");
            }
        };
        self.firm(val, span)?;
        let logic = match (index.node, &val.logic) {
            (Node::Integer(i, _), logic) => {
                let Some(place) = dim.position(i) else {
                    return self.refuse(span, format!("index {i} outside the array"));
                };
                match (logic, &val.shape) {
                    (Some(logic), Shape::Vector { .. }) => logic.get(place as usize).copied(),
                    (logic, _) => logic.as_ref().map(|_| MAYBE),
                }
            }
            _ => val.odd().then_some(MAYBE),
        };
        let logic = logic.and_then(|p| all_logic(spread(p, &shape)));
        let base = self.node(val, span)?;
        let index = self.node(index, span)?;
        let ty = self.declared(&shape);
        let e = Expr::Index {
            base,
            index,
            left: dim.left,
            right: dim.right,
            elem: 1,
            ty,
            span: self.span(span),
        };
        Ok(self.packed_value(e, ty, shape).with_logic(logic))
    }

    /// Refuses an index into a value whose index range is not known.
    fn firm(&mut self, val: &Val, span: SpanId) -> R<()> {
        if val.loose {
            return self.refuse(
                span,
                "part of a function result whose index range depends on values",
            );
        }
        Ok(())
    }

    /// The elements of `val` from `dim.left` to `dim.right`.
    pub(super) fn slice(&mut self, val: &Val, dim: Dim, span: SpanId) -> R<Val> {
        let (own, shape) = match &val.shape {
            Shape::Vector {
                elem,
                signed,
                dim: own,
            } => (
                *own,
                Shape::Vector {
                    elem: *elem,
                    signed: *signed,
                    dim,
                },
            ),
            Shape::Array { dim: own, elem, .. } if dim.len > 0 => {
                (*own, self.array_of((**elem).clone(), dim))
            }
            Shape::Array { .. } => return self.refuse(span, "null slice of an array"),
            Shape::Scalar { .. } | Shape::Record { .. } => {
                return self.refuse(span, "slice of a value that is no array");
            }
        };
        if dim.len == 0 {
            return Ok(Val::new(Node::Null, 0, shape));
        }
        self.firm(val, span)?;
        let inside = |i: i32| own.position(i64::from(i));
        if !matches!((inside(dim.left), inside(dim.right)), (Some(l), Some(r)) if l <= r) {
            return self.refuse(span, "slice outside the array");
        }
        let logic = match (&val.logic, &shape) {
            (Some(logic), Shape::Vector { .. }) => inside(dim.left)
                .and_then(|l| logic.get(l as usize..l as usize + dim.len as usize))
                .and_then(|part| all_logic(part.to_vec())),
            (logic, _) => logic.clone(),
        };
        let base = self.node(val, span)?;
        let ty = self.declared(&shape);
        let e = Expr::Range {
            base,
            msb: i64::from(dim.left),
            lsb: i64::from(dim.right),
            left: own.left,
            right: own.right,
            elem: 1,
            ty,
            span: self.span(span),
        };
        Ok(self.packed_value(e, ty, shape).with_logic(logic))
    }

    pub(super) fn field(&mut self, val: &Val, field: u32, span: SpanId) -> R<Val> {
        let Shape::Record { fields, .. } = &val.shape else {
            return self.refuse(span, "element of a value that is no record");
        };
        let shape = fields.get(field as usize).ok_or(Stop)?.1.clone();
        let base = self.node(val, span)?;
        let ty = self.declared(&shape);
        let e = Expr::Field {
            base,
            index: field,
            ty,
            span: self.span(span),
        };
        let logic = val.logic.as_ref().map(|_| spread(MAYBE, &shape));
        Ok(self.packed_value(e, ty, shape).with_logic(logic))
    }

    /// The subtype `ty` for a value of `from`, whose range an open range takes.
    fn shape_from(&mut self, ty: TypeId, from: &Shape, span: SpanId) -> R<Shape> {
        self.shape(self.unit, ty, Some(from))
            .or_else(|e| self.refuse(span, e))
    }

    /// `val` as a value of the subtype `ty`: a type conversion, a subtype conversion or a
    /// qualified expression (IEEE 1076-2008 9.3.5, 9.3.6).
    pub(super) fn convert(&mut self, val: Val, ty: TypeId, span: SpanId) -> R<Val> {
        let shape = self.shape_from(ty, &val.shape, span)?;
        match (&shape, &val.shape) {
            (Shape::Scalar { width, .. }, Shape::Scalar { .. }) => {
                if matches!(val.node, Node::Integer(..)) {
                    return Ok(val);
                }
                let e = self.fit(&val, *width, shape.flags(), span)?;
                Ok(Val {
                    node: Node::Expr(e),
                    ty: self.bits(*width, shape.flags(), None),
                    shape,
                    ..val
                })
            }
            (Shape::Vector { dim, .. }, Shape::Vector { dim: own, .. }) if dim.len == own.len => {
                if dim.len == 0 {
                    return Ok(Val { shape, ..val });
                }
                let e = self.fit(&val, dim.len, shape.flags(), span)?;
                let ty = if matches!(val.node, Node::Expr(n) if n == e) {
                    val.ty
                } else {
                    self.bits(dim.len, shape.flags(), None)
                };
                Ok(Val {
                    node: Node::Expr(e),
                    ty,
                    shape,
                    ..val
                })
            }
            (Shape::Array { .. } | Shape::Record { .. } | Shape::Vector { .. }, _) => {
                self.fit_to(&val, &shape, span)?;
                Ok(Val { shape, ..val })
            }
            (Shape::Scalar { .. }, _) => self.refuse(span, "conversion of an array to a scalar"),
        }
    }

    /// The name `id` as the target of an assignment.
    pub(super) fn target(&mut self, id: ExprId) -> R<Val> {
        self.nested(id, |a| a.target_kind(id))
    }

    fn target_kind(&mut self, id: ExprId) -> R<Val> {
        let e = &self.du().unit.exprs[id.index()];
        let span = e.span;
        match &e.kind {
            ExprKind::Object(object) => {
                let kind = &self.du().unit.objects[object.index()].kind;
                if !matches!(kind, ObjectKind::Port { .. } | ObjectKind::Signal { .. }) {
                    return self.refuse(span, "target that is no signal");
                }
                self.object(*object, span)
            }
            ExprKind::Index { .. } | ExprKind::Slice { .. } | ExprKind::Field { .. } => {
                self.part_of(id, true)
            }
            // An alias with its own index range: the same bits by position.
            ExprKind::Convert(a) => {
                let val = self.target(*a)?;
                let ty = *e.ty.known().ok_or(Stop)?;
                let shape = self.shape_from(ty, &val.shape, span)?;
                let same = match (&shape, &val.shape) {
                    (Shape::Vector { dim, .. }, Shape::Vector { dim: own, .. }) => {
                        dim.len == own.len
                    }
                    (new, own) => new == own,
                };
                if !same {
                    return self.refuse(span, "converted target of another index range");
                }
                Ok(Val { shape, ..val })
            }
            ExprKind::Aggregate(associations) => {
                let ty = *e.ty.known().ok_or(Stop)?;
                self.target_aggregate(associations, ty, span)
            }
            ExprKind::Unknown(_) => Err(Stop),
            _ => self.refuse(span, "target that is no name or aggregate"),
        }
    }

    fn array_dim(&mut self, ty: TypeId, span: SpanId) -> R<(Shape, Dim)> {
        if let TypeKind::Array { indexes, .. } = &self.du().unit.types[ty.index()].kind
            && indexes.len() > 1
        {
            return self.refuse(span, "aggregate of an array of several dimensions");
        }
        let shape = self
            .shape(self.unit, ty, None)
            .or_else(|e| self.refuse(span, e))?;
        match &shape {
            Shape::Vector { dim, .. } | Shape::Array { dim, .. } => Ok((shape.clone(), *dim)),
            _ => self.refuse(span, "aggregate of a type that is no array"),
        }
    }

    /// The value of each element of an array aggregate, from the left. An association without a
    /// choice gives the element after that of the association before it.
    fn elements(
        &mut self,
        associations: &[Association],
        ty: TypeId,
        dim: Dim,
        span: SpanId,
    ) -> R<Vec<ExprId>> {
        let mut elements = vec![None; dim.len as usize];
        let mut others = None;
        let mut next = 0;
        let unit = &self.du().unit;
        let base = unit.types[ty.index()].base;
        for association in associations {
            let own = unit.exprs[association.value.index()].ty;
            if let Known::Known(own) = own
                && unit.types[own.index()].base == base
            {
                return self.refuse(span, "aggregate with a slice as an element");
            }
            if association.choices.is_empty() {
                let Some(element) = elements.get_mut(next) else {
                    return self.refuse(span, "aggregate with more elements than the array");
                };
                *element = Some(association.value);
                next += 1;
            }
            for choice in &association.choices {
                let (from, to) = match choice {
                    Choice::Value(Value::Integer(i)) => (dim.position(*i), dim.position(*i)),
                    Choice::Range(range) => {
                        let part = Dim::of(range).or_else(|e| self.refuse(span, e))?;
                        if part.len == 0 {
                            continue;
                        }
                        let (l, r) = (
                            dim.position(i64::from(part.left)),
                            dim.position(i64::from(part.right)),
                        );
                        (l.min(r), l.max(r))
                    }
                    Choice::Others => {
                        others = Some(association.value);
                        continue;
                    }
                    Choice::Value(_) | Choice::Field(_) | Choice::Expr(_) | Choice::Dynamic(_) => {
                        return self.refuse(span, "aggregate with a choice that is not static");
                    }
                };
                let (Some(from), Some(to)) = (from, to) else {
                    return self.refuse(span, "aggregate with a choice outside the array");
                };
                for element in &mut elements[from as usize..=to as usize] {
                    *element = Some(association.value);
                }
            }
        }
        let elements: Option<Vec<ExprId>> = elements.into_iter().map(|e| e.or(others)).collect();
        elements.map_or_else(
            || self.refuse(span, "aggregate that leaves out an element"),
            Ok,
        )
    }

    fn aggregate(&mut self, associations: &[Association], ty: TypeId, span: SpanId) -> R<Val> {
        if let TypeKind::Record { .. } = &self.du().unit.types[ty.index()].kind {
            return self.record_aggregate(associations, ty, span);
        }
        let (shape, dim) = self.array_dim(ty, span)?;
        let elements = self.elements(associations, ty, dim, span)?;
        if let Shape::Array { elem, ty, .. } = &shape {
            let mut items = Vec::with_capacity(elements.len());
            let mut odd = false;
            for e in elements {
                let val = self.expr(e)?;
                odd |= val.odd();
                items.push(self.fit_to(&val, elem, span)?);
            }
            let ty = *ty;
            let span = self.span(span);
            let val = self.packed_value(Expr::Pattern { items, ty, span }, ty, shape);
            return Ok(val.with_logic(any_odd(odd)));
        }
        let flags = shape.flags();
        let bit = self.bits(1, flags, None);
        let mut items = Vec::new();
        let mut logic = Vec::with_capacity(elements.len());
        for run in elements.chunk_by(|a, b| a == b) {
            let val = self.expr(run[0])?;
            logic.extend(val.elements().iter().take(1).cycle().take(run.len()));
            let a = self.fit(&val, 1, (false, flags.1), span)?;
            let count = super::index(run.len());
            items.push(if count == 1 {
                a
            } else {
                let ty = self.bits(count, (false, flags.1), None);
                let span = self.span(span);
                self.push(Expr::Repl { count, a, ty, span })
            });
        }
        if items.is_empty() {
            return Ok(Val::new(Node::Null, bit, shape));
        }
        let ty = self.bits(dim.len, flags, None);
        let span = self.span(span);
        let val = self.packed_value(Expr::Concat { items, ty, span }, ty, shape);
        Ok(val.with_logic(all_logic(logic)))
    }

    fn record_aggregate(
        &mut self,
        associations: &[Association],
        ty: TypeId,
        span: SpanId,
    ) -> R<Val> {
        let shape = self
            .shape(self.unit, ty, None)
            .or_else(|e| self.refuse(span, e))?;
        let Shape::Record { fields, ty } = &shape else {
            return Err(Stop);
        };
        let mut items = Vec::with_capacity(fields.len());
        let mut odd = false;
        for (i, (_, field)) in fields.iter().enumerate() {
            let chosen = |c: &Choice| matches!(c, Choice::Field(f) if *f as usize == i);
            // The associations by position come first.
            let association = associations
                .get(i)
                .filter(|a| a.choices.is_empty())
                .or_else(|| associations.iter().find(|a| a.choices.iter().any(chosen)))
                .or_else(|| {
                    associations
                        .iter()
                        .find(|a| a.choices.contains(&Choice::Others))
                });
            let Some(association) = association else {
                return self.refuse(span, "aggregate that leaves out an element");
            };
            let val = self.expr(association.value)?;
            odd |= val.odd();
            items.push(self.fit_to(&val, field, span)?);
        }
        let ty = *ty;
        let span = self.span(span);
        let val = self.packed_value(Expr::Pattern { items, ty, span }, ty, shape.clone());
        Ok(val.with_logic(any_odd(odd)))
    }

    fn target_aggregate(
        &mut self,
        associations: &[Association],
        ty: TypeId,
        span: SpanId,
    ) -> R<Val> {
        let (shape, dim) = self.array_dim(ty, span)?;
        if !matches!(shape, Shape::Vector { .. }) {
            return self.refuse(span, "aggregate target of composite elements");
        }
        let elements = self.elements(associations, ty, dim, span)?;
        let mut items = Vec::with_capacity(elements.len());
        for e in elements {
            let val = self.target(e)?;
            items.push(self.node(&val, span)?);
        }
        let ty = self.bits(dim.len, shape.flags(), None);
        let span = self.span(span);
        Ok(self.packed_value(Expr::Concat { items, ty, span }, ty, shape))
    }
}

/// [`Val::logic`] of a value of `shape` whose every element is `p`.
fn spread(p: u8, shape: &Shape) -> Vec<u8> {
    match shape {
        Shape::Vector { dim, .. } => vec![p; dim.len as usize],
        _ => vec![p],
    }
}
