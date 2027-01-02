//! The values of expressions: constants, names, aggregates, conversions and choices by conditions.

use craft_word::ValueId;
use downto::design::{
    Association, BinaryOp, Bounds, Call, Callee, Choice, ExprId, ExprKind as DesignKind, Init,
    Known, ObjectId, ObjectKind, Operation, Range, Segment, TypeId, TypeKind, UnaryOp, Unit, Value,
};
use downto::word::{Arm, Expr, ExprKind};
use std::rc::Rc;

use super::emit::{Place, is_meta, strong};
use super::shape::{Entry, Shape, array};
use super::unit::{Body, design_kind};
use super::{R, Stop};
use crate::vhdl::{Class, Dim, LOGIC_OFF, integer_width};

/// The value of an expression.
#[derive(Clone, Debug)]
pub(super) struct Val {
    pub(super) node: Node,
    pub(super) shape: Rc<Shape>,
    /// Whether `shape` may have another index range. That of an operation is not worked out here:
    /// `downto` gives the prefix of an index or a slice a subtype that has it.
    pub(super) loose: bool,
}

/// Where a value is.
#[derive(Clone, Copy, Debug)]
pub(super) enum Node {
    Word(ValueId),
    /// The bits of a signal from `low` up. A part of them reads no more than that part.
    Net {
        object: u32,
        low: u32,
    },
    /// A scalar constant of any type but the logic type. It gets its bits with its use.
    Number(i64),
    /// A value without bits, such as a null array.
    Null,
}

impl Val {
    pub(super) fn new(node: Node, shape: Rc<Shape>) -> Self {
        let node = if shape.width() == 0 { Node::Null } else { node };
        Self {
            node,
            shape,
            loose: false,
        }
    }

    pub(super) fn integer(v: i64) -> Self {
        let (width, signed) = integer_width(v.min(0), v);
        Self::new(Node::Number(v), Rc::new(Shape::integer(width, signed)))
    }

    /// The length of an array.
    pub(super) fn len(&self) -> Option<u32> {
        self.shape.dim().map(|d| d.len)
    }
}

/// What of a value becomes that of a signal as it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Copied {
    Nothing,
    /// A part of it, which the user of the value looks at.
    Part,
    Whole,
}

/// What of the operands of an expression becomes that of a signal when `copied` of its value does.
pub(super) fn of_operands(unit: &Unit, kind: &ExprKind, copied: Copied) -> Copied {
    match kind {
        _ if copied == Copied::Nothing => Copied::Nothing,
        ExprKind::State(_) | ExprKind::Hold => Copied::Nothing,
        ExprKind::Design(DesignKind::Call(call)) if !copies(unit, call) => Copied::Nothing,
        ExprKind::Design(
            DesignKind::Index { .. } | DesignKind::Slice { .. } | DesignKind::Field { .. },
        ) => Copied::Part,
        ExprKind::Design(_) => copied,
        // The hardware chooses, so no element of the result is static and a user of a part cannot
        // look at it.
        ExprKind::Case { .. } | ExprKind::Select { .. } | ExprKind::Update { .. } => Copied::Whole,
    }
}

/// Whether an expression only moves its operands to places that are static, so that a static
/// element of its value is known to be one of theirs.
pub(super) fn is_move(kind: &ExprKind) -> bool {
    matches!(
        kind,
        ExprKind::Design(
            DesignKind::Convert(_)
                | DesignKind::Qualify(_)
                | DesignKind::Aggregate(_)
                | DesignKind::Call(Call {
                    callee: Callee::Operation(Operation::Binary(BinaryOp::Concat)),
                    ..
                })
        )
    )
}

/// Whether the result of a call can have a static element of an operand as it is.
fn copies(unit: &Unit, call: &Call) -> bool {
    match &call.callee {
        Callee::Operation(Operation::Binary(op)) => !matches!(
            op,
            BinaryOp::Eq | BinaryOp::Ne | BinaryOp::MatchEq | BinaryOp::MatchNe
        ),
        Callee::Operation(Operation::Unary(op)) => *op != UnaryOp::Condition,
        Callee::Operation(Operation::Package { declaration, .. }) => {
            let path = &unit.declarations[declaration.index()].path;
            let Some(Segment::Name { name, .. }) = path.last() else {
                return true;
            };
            // They give a condition, a number, or `'X'` for a `'Z'`.
            !matches!(
                name.as_str(),
                "\"=\""
                    | "\"/=\""
                    | "\"?=\""
                    | "\"?/=\""
                    | "\"??\""
                    | "is_x"
                    | "std_match"
                    | "to_x01"
                    | "to_ux01"
                    | "to_integer"
            )
        }
        _ => true,
    }
}

impl<'a> Body<'_, 'a> {
    /// Makes the value of every expression that is a part of a signal, and cuts the signals
    /// there. It makes no op, as the signals have no values yet.
    pub(super) fn names(&mut self) {
        for (i, expr) in self.word.exprs.iter().enumerate() {
            if self.places[i].is_some() && matches!(expr.kind, ExprKind::State(_)) {
                self.name(i);
                continue;
            }
            let (Some(_), Some(kind)) = (self.places[i], design_kind(&expr.kind)) else {
                continue;
            };
            let prefix = match kind {
                DesignKind::Object(o) if self.nets.get(o.index()).is_some_and(is_net) => None,
                DesignKind::Index { prefix, .. }
                | DesignKind::Slice {
                    prefix,
                    range: Bounds::Static(_),
                }
                | DesignKind::Field { prefix, .. }
                | DesignKind::Convert(prefix)
                | DesignKind::Qualify(prefix) => Some(prefix),
                _ => continue,
            };
            let is_part = prefix.is_none_or(|p| {
                let Some(Ok(val)) = &self.made[p.index()] else {
                    return false;
                };
                // A subtype with more or less bits takes an op.
                let is_other = matches!(kind, DesignKind::Convert(_) | DesignKind::Qualify(_))
                    && matches!(
                        self.types.get(expr.ty.index()),
                        Some(Entry::Known(shape)) if shape.width() != val.shape.width()
                    );
                matches!(val.node, Node::Net { .. } | Node::Null) && !is_other
            });
            let is_static = match kind {
                DesignKind::Index { indexes, .. } => indexes.iter().all(|i| {
                    let index = &self.word.exprs[i.index()].kind;
                    matches!(
                        design_kind(index),
                        Some(DesignKind::Value(Value::Integer(_)))
                    )
                }),
                _ => true,
            };
            if !(is_part && is_static) {
                continue;
            }
            if let DesignKind::Index { indexes, .. } = kind {
                // Constants without an op.
                for index in indexes {
                    self.made_or_make(*index);
                }
            }
            self.name(i);
        }
    }

    /// Makes the value of expression `i`, a part of a signal, and cuts the signal there.
    fn name(&mut self, i: usize) {
        self.made_or_make(ExprId(super::unit::id(i)));
        if let Some(Ok(Val {
            node: Node::Net { object, low },
            shape,
            ..
        })) = &self.made[i]
            && let Some(Ok(Some(net))) = self.nets.get_mut(*object as usize)
        {
            net.cut(*low, shape.width());
        }
    }

    /// Makes the values that are left, each after its operands, but for those with the value that
    /// a store keeps. Each store makes them for itself.
    pub(super) fn exprs(&mut self) {
        for i in 0..self.word.exprs.len() {
            if !self.stores.is_held(i) {
                self.made_or_make(ExprId(super::unit::id(i)));
            }
        }
    }

    pub(super) fn made_or_make(&mut self, id: ExprId) {
        let i = id.index();
        let (Some(at), None) = (self.places[i], &self.made[i]) else {
            return;
        };
        let expr = &self.word.exprs[i];
        let val = match &expr.kind {
            ExprKind::Design(kind) => self.design(id, expr, kind, at),
            ExprKind::Select { arms, otherwise } => self.select(arms, *otherwise, expr.ty, at),
            ExprKind::Case {
                matching,
                selector,
                alternatives,
            } => self.case((*matching, *selector), alternatives, expr.ty, at),
            ExprKind::State(state) => self.state(*state, at),
            ExprKind::Hold => self.held(expr.ty, at),
            ExprKind::Update { base, part, value } => {
                self.update((*base, part, *value), expr.ty, at)
            }
        };
        self.made[i] = Some(val);
    }

    /// The value of an operand.
    pub(super) fn get(&self, id: ExprId) -> R<Val> {
        // An operand stands before its user, and one that failed has a report.
        self.made[id.index()].clone().unwrap_or(Err(Stop))
    }

    fn design(&mut self, id: ExprId, expr: &Expr, kind: &DesignKind, at: Place<'a>) -> R<Val> {
        let copied = self.copied(id.index());
        let val = match kind {
            DesignKind::Value(value) => self.constant(value, expr.ty, at)?,
            DesignKind::Object(object) => self.object(*object, at)?,
            DesignKind::Global(global) => {
                let of = &self.du.unit.globals[global.index()];
                self.stored((true, global.0), (&of.kind, of.ty, of.init.as_ref()), at)?
            }
            DesignKind::Index { prefix, indexes } => {
                let mut val = self.get(*prefix)?;
                for index in indexes {
                    let index = self.get(*index)?;
                    if copied > Copied::Nothing && !matches!(index.node, Node::Number(_)) {
                        self.no_off(&val, at)?;
                    }
                    val = self.index(&val, &index, at)?;
                }
                val
            }
            DesignKind::Slice { prefix, range } => {
                let val = self.get(*prefix)?;
                match range {
                    Bounds::Static(range) => self.slice(&val, range, at)?,
                    Bounds::Dynamic(range) => self.slice_at(&val, range, copied, at)?,
                }
            }
            DesignKind::Field { prefix, field } => {
                let val = self.get(*prefix)?;
                let Some((low, shape)) = val.shape.field(*field) else {
                    return self.refuse(at, "element of a value that is no record");
                };
                self.sub(&val, low, shape, at)?
            }
            DesignKind::Convert(a) | DesignKind::Qualify(a) => {
                let val = self.get(*a)?;
                return self.convert(&val, expr.ty, at);
            }
            DesignKind::Aggregate(list) => return self.aggregate(list, expr.ty, at),
            DesignKind::Call(call) => {
                let val = self.call(call, expr.ty, at)?;
                let loose = self.is_open(expr.ty);
                return Ok(Val { loose, ..val });
            }
            DesignKind::Attribute { attribute, .. } => {
                return self.refuse(at, format!("attribute `{attribute}` of a signal"));
            }
            DesignKind::Dereference(_) => return self.refuse(at, "dereference"),
            DesignKind::Allocate(_) => return self.refuse(at, "allocator"),
            DesignKind::Unknown(unknown) => {
                let why = self.explanation(*unknown);
                return self.refuse(at, why);
            }
        };
        // What an assignment has as its value is looked at there.
        if self.copied[id.index()] == Copied::Whole {
            self.no_off(&val, at)?;
        }
        Ok(val)
    }

    /// Refuses a value with a `'Z'` that an assignment copies. `downto` gives a driver that `'Z'`
    /// turns off as an item of its own (IEEE 1076-2008 16.8.2.4.10), so this one is no such.
    pub(super) fn no_off(&mut self, val: &Val, at: Place<'_>) -> R<()> {
        let is_off = self.odd_cells(val).is_some_and(|c| c.contains(&LOGIC_OFF));
        if is_off {
            return self.refuse(at, "'Z' where no three-state driver is");
        }
        Ok(())
    }

    /// The cells of a value that has others than `'0'`, `'1'` and driven ones, the lowest first.
    pub(super) fn odd_cells(&self, val: &Val) -> Option<Vec<u8>> {
        let Node::Word(v) = val.node else {
            return None;
        };
        if !self.ops.has_odd() {
            return None;
        }
        let cells = self.ops.cells(v);
        (!cells.iter().all(|c| super::emit::is_plain(*c))).then_some(cells)
    }

    /// Whether the type `ty` leaves its index range open.
    pub(super) fn is_open(&self, ty: TypeId) -> bool {
        matches!(self.types.get(ty.index()), Some(Entry::Open { .. }))
    }

    /// The shape of the type `ty`. An open index range is that of `from`.
    pub(super) fn typed(&mut self, ty: TypeId, from: Option<Dim>, at: Place<'_>) -> R<Rc<Shape>> {
        let why = match (self.types.get(ty.index()), from) {
            (Some(Entry::Known(shape)), _) => return Ok(Rc::clone(shape)),
            (Some(Entry::Open { elem, signed, .. }), Some(dim)) => {
                match array(elem, *signed, dim) {
                    Ok(shape) => return Ok(shape),
                    Err(why) => why,
                }
            }
            (Some(Entry::Bad(why)), _) => why.clone(),
            _ => "value with an open index range".to_owned(),
        };
        self.refuse(at, why)
    }

    /// The value at `v`. A constant of any type but the logic type is a number.
    pub(super) fn val(&self, v: ValueId, shape: Rc<Shape>) -> Val {
        if let Shape::Scalar(s) = &*shape
            && s.class != Class::Logic
            && let Some(bits) = self.ops.known(v)
            && bits.width() < 64
        {
            let top = bits.width() - 1;
            let sign = s.signed && bits.bit(top);
            let number = (0..64)
                .filter(|i| if *i <= top { bits.bit(*i) } else { sign })
                .fold(0u64, |n, i| n | 1 << i);
            return Val::new(Node::Number(number.cast_signed()), shape);
        }
        Val::new(Node::Word(v), shape)
    }

    fn constant(&mut self, value: &Value, ty: TypeId, at: Place<'_>) -> R<Val> {
        let own = match value {
            Value::Array(a) if a.ranges.len() == 1 => {
                Some(Dim::of(&a.ranges[0]).or_else(|e| self.refuse(at, e))?)
            }
            _ => None,
        };
        let shape = self.typed(ty, own, at)?;
        if let (Shape::Scalar(s), Value::Integer(v)) = (&*shape, value)
            && s.class != Class::Logic
        {
            return Ok(match s.class {
                Class::Integer => Val::integer(*v),
                _ => Val::new(Node::Number(*v), shape),
            });
        }
        let cells = shape.cells(value).or_else(|e| self.refuse(at, e))?;
        if cells.is_empty() {
            return Ok(Val::new(Node::Null, shape));
        }
        let v = self.ops.constant(&cells, at)?;
        Ok(Val::new(Node::Word(v), shape))
    }

    fn object(&mut self, id: ObjectId, at: Place<'_>) -> R<Val> {
        if self.nets.get(id.index()).is_some_and(is_net) {
            let shape = Rc::clone(&self.net(id, at)?.shape);
            let node = Node::Net {
                object: id.0,
                low: 0,
            };
            return Ok(Val::new(node, shape));
        }
        let of = self.word.object(self.du, id);
        if !matches!(of.kind, ObjectKind::Constant) {
            return self.refuse(at, format!("object `{}` in an expression", of.name));
        }
        self.stored((false, id.0), (&of.kind, of.ty, of.init.as_ref()), at)
    }

    /// The value of a constant that has a declaration, which is made once.
    fn stored(
        &mut self,
        key: (bool, u32),
        (kind, ty, init): (&ObjectKind, Known<TypeId>, Option<&Init>),
        at: Place<'_>,
    ) -> R<Val> {
        if let Some(val) = self.constants.get(&key) {
            return Ok(val.clone());
        }
        let why = match (kind, init, ty) {
            (ObjectKind::Constant, Some(Init::Value(Known::Known(value))), Known::Known(ty)) => {
                let val = self.constant(value, ty, at)?;
                self.constants.insert(key, val.clone());
                return Ok(val);
            }
            (ObjectKind::Constant, Some(Init::Value(Known::Unknown(u))), _) => self.explanation(*u),
            (ObjectKind::Constant, _, Known::Unknown(u)) => self.explanation(u),
            _ => "signal or variable declared outside the unit".to_owned(),
        };
        self.refuse(at, why)
    }

    /// The bits of `val` from bit `low` up as a value of `shape`.
    pub(super) fn sub(&mut self, val: &Val, low: u32, shape: Rc<Shape>, at: Place<'_>) -> R<Val> {
        if shape.width() == 0 {
            return Ok(Val::new(Node::Null, shape));
        }
        if let Node::Net { object, low: from } = val.node {
            let low = from + low;
            return Ok(Val::new(Node::Net { object, low }, shape));
        }
        let word = self.word_of(val, at)?;
        let part = self.ops.extract(word, low, shape.width(), at)?;
        Ok(self.val(part, shape))
    }

    /// Refuses an index into a value whose index range is not known.
    pub(super) fn firm(&mut self, val: &Val, at: Place<'_>) -> R<()> {
        if val.loose {
            let text = "part of a value whose index range depends on values";
            return self.refuse(at, text);
        }
        Ok(())
    }

    /// The element of `val` at `index`.
    fn index(&mut self, val: &Val, index: &Val, at: Place<'_>) -> R<Val> {
        let (Some(dim), Some(element)) = (val.shape.dim(), val.shape.element()) else {
            return self.refuse(at, "index of a value that is no array");
        };
        self.firm(val, at)?;
        if let Node::Number(i) = index.node {
            let Some((low, shape)) = val.shape.at(i) else {
                return self.refuse(at, format!("index {i} outside the array"));
            };
            return self.sub(val, low, shape, at);
        }
        let width = element.width();
        if dim.len == 0 {
            return self.refuse(at, "index into a null array");
        }
        if width == 0 || dim.len == 1 {
            return self.sub(val, 0, element, at);
        }
        // The distance from the element in the lowest bits. An index outside the array is an
        // error (IEEE 1076-2008 8.4), so the bits above those of the last place say nothing.
        let bits = integer_width(0, i64::from(dim.len) - 1).0;
        let place = self.distance(index, val.shape.origin(dim), bits, at)?;
        let all = self.word_of(val, at)?;
        let v = self.ops.element(all, width, place, at)?;
        Ok(self.val(v, element))
    }

    /// The distance of `index` from the element in the lowest bits of an array of `shape` with the
    /// range `dim`. It has bits enough for every value of the index and every bound to be another
    /// number, so that of an index outside the array is that of no element.
    pub(super) fn place_in(
        &mut self,
        shape: &Shape,
        dim: Dim,
        index: &Val,
        at: Place<'_>,
    ) -> R<ValueId> {
        let (left, right) = (i64::from(dim.left), i64::from(dim.right));
        let (low, high) = (left.min(right), left.max(right));
        let is_signed = index.shape.is_signed() || low < 0;
        let low = if is_signed { low.min(-1) } else { low };
        let own = index.shape.width() + u32::from(is_signed && !index.shape.is_signed());
        let bits = own.max(integer_width(low, high).0);
        self.distance(index, shape.origin(dim), bits, at)
    }

    /// The low `bits` bits of the distance of `index` from the element in the lowest bits, which
    /// [`Shape::origin`] gives.
    pub(super) fn distance(
        &mut self,
        index: &Val,
        (base, is_up): (i64, bool),
        bits: u32,
        at: Place<'_>,
    ) -> R<ValueId> {
        let index = self.fit(index, bits, at)?;
        let is_zero = (0..bits).all(|i| (base >> i.min(63)) & 1 == 0);
        if is_zero && is_up {
            return Ok(index);
        }
        let base = self.ops.number(base, bits, at)?;
        let sides = if is_up { [index, base] } else { [base, index] };
        self.ops.nary(craft_word::OpKind::Sub, &sides, at)
    }

    pub(super) fn slice(&mut self, val: &Val, range: &Range, at: Place<'_>) -> R<Val> {
        let dim = Dim::of(range).or_else(|e| self.refuse(at, e))?;
        if val.shape.dim().is_none() {
            return self.refuse(at, "slice of a value that is no array");
        }
        if dim.len > 0 {
            self.firm(val, at)?;
        }
        match val.shape.slice(dim) {
            Some((low, shape)) => self.sub(val, low, shape, at),
            None => self.refuse(at, "slice outside the array"),
        }
    }

    /// `val` as a value of the subtype `ty` (IEEE 1076-2008 9.3.5, 9.3.6).
    fn convert(&mut self, val: &Val, ty: TypeId, at: Place<'_>) -> R<Val> {
        let shape = self.typed(ty, val.shape.dim(), at)?;
        let mut new = self.fit_to(val, &shape, at)?;
        new.loose = val.loose && self.is_open(ty);
        Ok(new)
    }

    /// `val` as a value of `shape`, with another width of a scalar and another index range of an
    /// array of the same length.
    pub(super) fn fit_to(&mut self, val: &Val, shape: &Rc<Shape>, at: Place<'_>) -> R<Val> {
        match (&**shape, &*val.shape) {
            (Shape::Scalar(_), Shape::Scalar(_)) => {
                if let Node::Number(v) = val.node {
                    return Ok(match &**shape {
                        Shape::Scalar(s) if s.class == Class::Integer => Val::integer(v),
                        Shape::Scalar(s) if s.class == Class::Logic => {
                            let v = self.ops.number(v, 1, at)?;
                            Val::new(Node::Word(v), Rc::clone(shape))
                        }
                        _ => Val::new(val.node, Rc::clone(shape)),
                    });
                }
                if val.shape.width() == shape.width() {
                    return Ok(Val::new(val.node, Rc::clone(shape)));
                }
                let word = self.word_of(val, at)?;
                let signed = val.shape.is_signed();
                let word = self.ops.resize(word, shape.width(), signed, at)?;
                Ok(self.val(word, Rc::clone(shape)))
            }
            _ if val.shape.is_same(shape) => Ok(Val::new(val.node, Rc::clone(shape))),
            (a, b) => {
                let text = match (a.dim(), b.dim()) {
                    (Some(a), Some(b)) if a.len != b.len => {
                        format!("array of length {} where {} is needed", b.len, a.len)
                    }
                    _ => "value of another composite type".to_owned(),
                };
                self.refuse(at, text)
            }
        }
    }

    /// The bits of a value.
    pub(super) fn word_of(&mut self, val: &Val, at: Place<'_>) -> R<ValueId> {
        match val.node {
            Node::Word(v) => Ok(v),
            Node::Net { object, low } => self.read(object, low, val.shape.width(), at),
            Node::Number(v) => self.ops.number(v, val.shape.width(), at),
            Node::Null => self.refuse(at, "null array as an operand"),
        }
    }

    /// The bits of an operand of an operation that computes. A static metavalue in it is an error
    /// (IEEE 1076-2008 16.8.2.4.6), and a weak value is 0 or 1.
    pub(super) fn operand(&mut self, val: &Val, at: Place<'_>) -> R<ValueId> {
        let word = self.given_on(val, at)?;
        match self.odd_cells(val) {
            None => Ok(word),
            Some(cells) => self.ops.mapped(word, &cells, strong, at),
        }
    }

    /// The bits of an operand whose elements an operation gives on, with their strength. A static
    /// metavalue in it is an error as for [`Body::operand`].
    pub(super) fn given_on(&mut self, val: &Val, at: Place<'_>) -> R<ValueId> {
        let word = self.word_of(val, at)?;
        let odd = self.odd_cells(val).unwrap_or_default();
        if odd.iter().any(|c| is_meta(*c)) {
            return self.refuse(at, "operation on a metavalue");
        }
        Ok(word)
    }

    /// The low `width` bits of a number, or the number with more bits.
    pub(super) fn fit(&mut self, val: &Val, width: u32, at: Place<'_>) -> R<ValueId> {
        if let Node::Number(v) = val.node {
            return self.ops.number(v, width, at);
        }
        let word = self.operand(val, at)?;
        self.ops.resize(word, width, val.shape.is_signed(), at)
    }

    /// The same for an operation that gives the elements of `val` on.
    pub(super) fn fit_elements(&mut self, val: &Val, width: u32, at: Place<'_>) -> R<ValueId> {
        if let Node::Number(v) = val.node {
            return self.ops.number(v, width, at);
        }
        let word = self.given_on(val, at)?;
        self.ops.resize(word, width, val.shape.is_signed(), at)
    }

    /// The shape of a value of type `ty` that is one of `vals`, which then have that shape.
    pub(super) fn merged(
        &mut self,
        ty: TypeId,
        vals: &mut [Val],
        at: Place<'_>,
    ) -> R<(Rc<Shape>, bool)> {
        let Some(first) = vals.last() else {
            return Err(Stop);
        };
        let dim = first.shape.dim();
        let shape = self.typed(ty, dim, at)?;
        let is_loose = self.is_open(ty) && vals.iter().any(|v| v.loose || v.shape.dim() != dim);
        for val in vals {
            if val.len() != shape.dim().map(|d| d.len) {
                return self.refuse(at, "value whose length depends on values");
            }
            *val = self.fit_to(val, &shape, at)?;
        }
        Ok((shape, is_loose))
    }

    /// The value of the first arm whose condition is true, or else `otherwise`.
    fn select(&mut self, arms: &[Arm], otherwise: ExprId, ty: TypeId, at: Place<'_>) -> R<Val> {
        let mut conditions = Vec::with_capacity(arms.len());
        let mut vals = Vec::with_capacity(arms.len() + 1);
        let mut last = Some(otherwise);
        for arm in arms {
            let condition = self.get(arm.condition)?;
            match condition.node {
                Node::Number(0) => {}
                Node::Number(_) => {
                    last = None;
                    vals.push(self.copied_of(arm.value, at)?);
                    break;
                }
                _ => {
                    conditions.push(self.word_of(&condition, at)?);
                    vals.push(self.copied_of(arm.value, at)?);
                }
            }
        }
        if let Some(last) = last {
            vals.push(self.copied_of(last, at)?);
        }
        let (shape, loose) = self.merged(ty, &mut vals, at)?;
        if shape.width() == 0 {
            return Ok(Val::new(Node::Null, shape));
        }
        if conditions.is_empty() {
            return vals.pop().ok_or(Stop);
        }
        let mut words = Vec::with_capacity(vals.len());
        for val in &vals {
            words.push(self.sized(val, &shape, at)?);
        }
        let Some(mut word) = words.pop() else {
            return Err(Stop);
        };
        for (condition, value) in conditions.into_iter().zip(words).rev() {
            word = self.ops.mux(condition, [value, word], at)?;
        }
        Ok(Val {
            loose,
            ..self.val(word, shape)
        })
    }

    /// The bits of `val`, which has the type of `shape`, with the width of `shape`.
    pub(super) fn sized(&mut self, val: &Val, shape: &Shape, at: Place<'_>) -> R<ValueId> {
        match val.node {
            Node::Number(v) => self.ops.number(v, shape.width(), at),
            _ => self.word_of(val, at),
        }
    }

    fn aggregate(&mut self, list: &[Association], ty: TypeId, at: Place<'_>) -> R<Val> {
        let of = self.word.ty(self.du, ty);
        if matches!(&of.kind, TypeKind::Array { indexes, .. } if indexes.len() > 1) {
            return self.refuse(at, "aggregate of an array of several dimensions");
        }
        let base = of.base;
        let shape = self.typed(ty, None, at)?;
        // The parts from the lowest bit up.
        let parts = match &*shape {
            Shape::Record { fields, .. } => {
                let mut parts = Vec::with_capacity(fields.len());
                let mut chosen = vec![None; fields.len()];
                let mut others = None;
                let mut next = 0;
                for association in list {
                    if association.choices.is_empty() {
                        next += 1;
                        if let Some(field) = chosen.get_mut(next - 1) {
                            *field = Some(association.value);
                        }
                    }
                    for choice in &association.choices {
                        match choice {
                            Choice::Field(f) => {
                                if let Some(field) = chosen.get_mut(*f as usize) {
                                    *field = Some(association.value);
                                }
                            }
                            Choice::Others => others = Some(association.value),
                            _ => return self.refuse(at, "choice of a record aggregate"),
                        }
                    }
                }
                for (field, value) in fields.iter().zip(chosen) {
                    let Some(value) = value.or(others) else {
                        return self.refuse(at, "aggregate that leaves out an element");
                    };
                    let val = self.get(value)?;
                    let val = self.fit_to(&val, &field.shape, at)?;
                    if field.shape.width() > 0 {
                        parts.push(self.sized(&val, &field.shape, at)?);
                    }
                }
                parts
            }
            Shape::Vector { dim, .. } | Shape::Array { dim, .. } => {
                let spans = self.spans(list, base, *dim, at)?;
                let mut parts = self.elements(&spans, &shape, at)?;
                if matches!(&*shape, Shape::Vector { .. }) {
                    parts.reverse();
                }
                parts
            }
            Shape::Scalar(_) => return self.refuse(at, "aggregate of a scalar type"),
        };
        if parts.is_empty() {
            return Ok(Val::new(Node::Null, shape));
        }
        let parts: Vec<ValueId> = parts.into_iter().rev().collect();
        let word = self.ops.concat(&parts, at)?;
        Ok(Val::new(Node::Word(word), shape))
    }

    /// What the associations of an array aggregate give: runs of places from the left, without a
    /// gap.
    fn spans(
        &mut self,
        list: &[Association],
        base: downto::design::BaseType,
        dim: Dim,
        at: Place<'_>,
    ) -> R<Vec<Span>> {
        let (mut spans, mut others, mut next) = (Vec::new(), None, 0);
        for association in list {
            let value = association.value;
            let own = self.word.exprs[value.index()].ty;
            let is_slice = self.word.ty(self.du, own).base == base;
            if association.choices.is_empty() {
                let len = if is_slice {
                    self.get(value)?.len().ok_or(Stop)?
                } else {
                    1
                };
                spans.push(Span {
                    from: next,
                    len,
                    value,
                    is_slice,
                });
                next += len;
            }
            for choice in &association.choices {
                let (from, to) = match choice {
                    Choice::Value(Value::Integer(i)) => (dim.position(*i), dim.position(*i)),
                    Choice::Range(range) => {
                        let part = Dim::of(range).or_else(|e| self.refuse(at, e))?;
                        if part.len == 0 {
                            continue;
                        }
                        let of = |i: i32| dim.position(i.into());
                        let (l, r) = (of(part.left), of(part.right));
                        (l.min(r), l.max(r))
                    }
                    Choice::Others => {
                        others = Some((value, is_slice));
                        continue;
                    }
                    Choice::Value(_) | Choice::Field(_) | Choice::Expr(_) | Choice::Dynamic(_) => {
                        return self.refuse(at, "aggregate with a choice that is not static");
                    }
                };
                let (Some(from), Some(to)) = (from, to) else {
                    return self.refuse(at, "aggregate with a choice outside the array");
                };
                spans.push(Span {
                    from,
                    len: to - from + 1,
                    value,
                    is_slice,
                });
            }
        }
        spans.sort_by_key(|s| s.from);
        let mut all = Vec::with_capacity(spans.len());
        let mut end = 0;
        for span in spans.into_iter().map(Some).chain([None]) {
            let from = span.map_or(dim.len, |s| s.from);
            if from < end || from > dim.len {
                return self.refuse(at, "aggregate with other elements than the array");
            }
            if from > end {
                let Some((value, is_slice)) = others else {
                    return self.refuse(at, "aggregate that leaves out an element");
                };
                all.push(Span {
                    from: end,
                    len: from - end,
                    value,
                    is_slice,
                });
            }
            if let Some(span) = span {
                end = from + span.len;
                all.push(span);
            }
        }
        Ok(all)
    }

    /// The bits of the runs of an array aggregate, in order.
    fn elements(&mut self, spans: &[Span], shape: &Shape, at: Place<'_>) -> R<Vec<ValueId>> {
        let Some(element) = shape.element() else {
            return Err(Stop);
        };
        let mut parts = Vec::with_capacity(spans.len());
        if element.width() == 0 {
            return Ok(parts);
        }
        for span in spans {
            let val = self.get(span.value)?;
            if span.len == 0 {
                continue;
            }
            parts.push(if span.is_slice {
                let whole = array(&element, shape.is_signed(), Dim::down(span.len))
                    .or_else(|e| self.refuse(at, e))?;
                let val = self.fit_to(&val, &whole, at)?;
                self.word_of(&val, at)?
            } else {
                let val = self.fit_to(&val, &element, at)?;
                let one = self.sized(&val, &element, at)?;
                self.ops.replicate(one, span.len, at)?
            });
        }
        Ok(parts)
    }
}

/// A run of elements of an array aggregate that one association gives.
#[derive(Clone, Copy, Debug)]
struct Span {
    from: u32,
    len: u32,
    value: ExprId,
    /// Whether the value is an array of these elements and not each of them.
    is_slice: bool,
}

/// Whether an object is a signal or port.
fn is_net(net: &Result<Option<super::nets::Net<'_>>, String>) -> bool {
    !matches!(net, Ok(None))
}
