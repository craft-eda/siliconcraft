//! The operations of the bundled packages `std_logic_1164`, `numeric_std` and `numeric_bit`
//! (IEEE 1076-2008 16.7, 16.8), by the identity that `downto` gives them.

use downto::design::{DeclarationId, Segment, TypeId, UnaryOp};
use sc_word::{MAX_WIDTH, OpKind, ValueId};
use std::rc::Rc;

use super::emit::{Place, is_meta, strong};
use super::expr::{Node, Val};
use super::ops::Logic;
use super::shape::Shape;
use super::unit::{Body, boolean};
use super::{R, Stop};
use crate::NoteKind;
use crate::vhdl::{
    Dim, LOGIC_OFF, LOGIC_UNKNOWN, LOGIC_UNSET, Numeric, Quotient, Relation, Shift, relation,
};

/// The logical operator that an operator symbol names.
fn logic(name: &str) -> Option<Logic> {
    Some(match name {
        "\"and\"" => (OpKind::And, false),
        "\"or\"" => (OpKind::Or, false),
        "\"nand\"" => (OpKind::And, true),
        "\"nor\"" => (OpKind::Or, true),
        "\"xor\"" => (OpKind::Xor, false),
        "\"xnor\"" => (OpKind::Xor, true),
        _ => return None,
    })
}

/// The reduction that goes with a logical operator.
fn reduction((op, inverted): Logic) -> Logic {
    let op = match op {
        OpKind::And => OpKind::AndR,
        OpKind::Or => OpKind::OrR,
        _ => OpKind::XorR,
    };
    (op, inverted)
}

/// The length and sign of a vector.
fn vector(val: &Val) -> Option<(u32, bool)> {
    match &*val.shape {
        Shape::Vector { dim, signed, .. } => Some((dim.len, *signed)),
        _ => None,
    }
}

/// `1 to n`, the index range of most results of `std_logic_1164`.
fn up(val: Val) -> Val {
    match vector(&val) {
        Some((len, _)) => val.ranged(Dim::up(len)),
        None => val,
    }
}

/// `n - 1 downto 0`, the index range of the results of `numeric_std`.
fn down(val: Val) -> Val {
    match vector(&val) {
        Some((len, _)) => val.ranged(Dim::down(len)),
        None => val,
    }
}

/// Whether an operand is a null array. The arithmetic of the packages gives a null array then.
fn has_null<'a>(vals: impl IntoIterator<Item = &'a Val>) -> bool {
    let mut lengths = vals.into_iter().filter_map(vector);
    lengths.any(|(len, _)| len == 0)
}

/// The shape of a result of `width` bits: that of the operand which is a vector.
fn result([a, b]: [&Val; 2], width: u32) -> Rc<Shape> {
    let vector = if vector(a).is_some() { a } else { b };
    Rc::new(vector.shape.resized(width))
}

impl Body<'_, '_> {
    pub(super) fn package(
        &mut self,
        declaration: DeclarationId,
        is_function: bool,
        (args, ty): (&[Val], TypeId),
        at: Place<'_>,
    ) -> R<Val> {
        let d = &self.du.unit.declarations[declaration.index()];
        let (Some(Segment::Name { name: package, .. }), Some(Segment::Name { name, .. })) =
            (d.path.first(), d.path.last())
        else {
            return self.refuse(at, "call of an unnamed subprogram");
        };
        let (package, name) = (package.as_str(), name.as_str());
        let is_known = d.library.as_str() == "ieee" && is_function && d.path.len() == 2;
        let done = match package {
            "std_logic_1164" if is_known => self.logic_1164(name, args, ty, at)?,
            "numeric_std" if is_known => self.numeric(Numeric::Std, name, (args, ty), at)?,
            "numeric_bit" if is_known => self.numeric(Numeric::Bit, name, (args, ty), at)?,
            _ => None,
        };
        done.map_or_else(
            || self.refuse(at, format!("subprogram {package}.{name}")),
            Ok,
        )
    }

    /// The operations that both kinds of package have; `None` for any other.
    fn logic_operation(&mut self, name: &str, args: &[Val], at: Place<'_>) -> R<Option<Val>> {
        let val = match args {
            [a] if name == "\"not\"" => self.not(a, at)?,
            [a] if name == "is_x" => self.is_x(a, at)?,
            [a] => {
                let Some(op) = logic(name) else {
                    return Ok(None);
                };
                self.reduce(reduction(op), a, at)?
            }
            [a, b] => {
                let Some(op) = logic(name) else {
                    return Ok(None);
                };
                self.logical(op, [a, b], at)?
            }
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    fn logic_1164(
        &mut self,
        name: &str,
        args: &[Val],
        ty: TypeId,
        at: Place<'_>,
    ) -> R<Option<Val>> {
        if let Some(val) = self.logic_operation(name, args, at)? {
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
            return self.shift(shift, a, n, at).map(|v| Some(up(v)));
        }
        let val = match (name, args) {
            ("\"??\"", [a]) => self.unary(UnaryOp::Condition, a, at)?,
            // The conversions of a driven bit, and of an array of them, keep it. The second
            // argument is the value for a metavalue, which no driven bit has.
            (
                "to_bit" | "to_bitvector" | "to_stdulogic" | "to_stdlogicvector"
                | "to_stdulogicvector" | "to_01" | "to_x01" | "to_x01z" | "to_ux01",
                [a, ..],
            ) => self.same_bits(name, a, ty, at)?,
            _ => return Ok(None),
        };
        Ok(Some(val))
    }

    /// The bits of `a` in the type of the result of the conversion `name`.
    fn same_bits(&mut self, name: &str, a: &Val, ty: TypeId, at: Place<'_>) -> R<Val> {
        // What these keep of the metavalues; they give `'X'` for any other one.
        let kept = match name {
            "to_x01" => Some(None),
            "to_x01z" => Some(Some(LOGIC_OFF)),
            "to_ux01" => Some(Some(LOGIC_UNSET)),
            _ => None,
        };
        let is_copy = matches!(
            name,
            "to_stdulogic" | "to_stdlogicvector" | "to_stdulogicvector"
        );
        let has_meta = (self.odd_cells(a)).is_some_and(|c| c.iter().any(|c| is_meta(*c)));
        if has_meta && kept.is_none() && !is_copy {
            return self.refuse(at, "strength conversion of a constant metavalue");
        }
        if !is_copy {
            let same: &[u8] = match kept {
                None => &[],
                Some(None) => &[LOGIC_UNKNOWN],
                Some(Some(own)) => &[LOGIC_UNKNOWN, own],
            };
            self.no_choice("strength conversion of", a, same, at)?;
        }
        let val = match kept {
            _ if is_copy => a.clone(),
            None => self.mapped(a, strong, at)?,
            Some(kept) => {
                let new = |c: u8| match c {
                    _ if is_meta(c) && kept != Some(c) => LOGIC_UNKNOWN,
                    _ => strong(c),
                };
                self.mapped(a, new, at)?
            }
        };
        let shape = self.typed(ty, val.shape.dim(), at)?;
        let val = self.fit_to(&val, &shape, at)?;
        Ok(if kept.is_some() { up(val) } else { down(val) })
    }

    fn numeric(
        &mut self,
        package: Numeric,
        name: &str,
        (args, ty): (&[Val], TypeId),
        at: Place<'_>,
    ) -> R<Option<Val>> {
        if let Some(val) = self.logic_operation(name, args, at)? {
            // With a single bit as an operand the result is that of the operator on the plain
            // vector: `1 to n` in `std_logic_1164`, and that of the operand for `bit`.
            let is_single = args.iter().any(|a| vector(a).is_none());
            return Ok(Some(match (is_single, package) {
                (false, _) => down(val),
                (true, Numeric::Std) => up(val),
                (true, Numeric::Bit) => val,
            }));
        }
        if let (Some((relation, matching)), [a, b]) = (relation(name), args) {
            let val = self.numeric_relation(package, (relation, matching), [a, b], at)?;
            return self.as_type(&val, ty, at).map(Some);
        }
        if let Some(val) = self.numeric_shift(name, args, at)? {
            return Ok(Some(val));
        }
        let arithmetic = [
            "\"+\"", "\"-\"", "\"*\"", "\"/\"", "\"rem\"", "\"mod\"", "minimum", "maximum",
        ];
        if let [a, b] = args
            && arithmetic.contains(&name)
            && has_null(args)
        {
            return Ok(Some(Val::new(Node::Null, result([a, b], 0))));
        }
        let val = match (name, args) {
            ("\"-\"", [a]) => {
                let width = vector(a).ok_or(Stop)?.0;
                if width == 0 {
                    return Ok(Some(a.clone()));
                }
                let word = self.fit(a, width, at)?;
                let word = self.ops.nary(OpKind::Neg, &[word], at)?;
                self.val(word, Rc::new(a.shape.resized(width)))
            }
            ("\"abs\"", [a]) => {
                let width = vector(a).ok_or(Stop)?.0;
                if width == 0 {
                    return Ok(Some(a.clone()));
                }
                down(self.magnitude(a, width, at)?)
            }
            ("\"+\"", [a, b]) => self.numeric_sum(OpKind::Add, [a, b], at)?,
            ("\"-\"", [a, b]) => self.numeric_sum(OpKind::Sub, [a, b], at)?,
            ("\"*\"", [a, b]) => self.numeric_product([a, b], at)?,
            ("\"/\"", [a, b]) => self.numeric_quotient(Quotient::Div, [a, b], at)?,
            ("\"rem\"", [a, b]) => self.numeric_quotient(Quotient::Rem, [a, b], at)?,
            ("\"mod\"", [a, b]) => self.numeric_quotient(Quotient::Mod, [a, b], at)?,
            ("minimum" | "maximum", [a, b]) => {
                let lengths = self.lengths([a, b], at)?;
                let [a, b] = self.at_length([a, b], lengths, at)?;
                let width = lengths[0].max(lengths[1]);
                let (a, b) = (self.widened(&a, width, at)?, self.widened(&b, width, at)?);
                self.extreme(name == "maximum", true, [&a, &b], at)?
            }
            ("resize", [a, n]) => self.numeric_resize(a, n, at)?,
            ("to_integer", [a]) => {
                let (width, signed) = vector(a).ok_or(Stop)?;
                let has_meta = (self.odd_cells(a)).is_some_and(|c| c.iter().any(|c| is_meta(*c)));
                // The body of the package gives 0 for these, with a warning for a metavalue.
                if has_meta {
                    let text = "`to_integer` of a value with a metavalue is 0";
                    self.log.note(NoteKind::Metavalue, at, text);
                }
                if width == 0 || has_meta {
                    return Ok(Some(Val::integer(0)));
                }
                let mut word = self.operand(a, at)?;
                if let Some(meta) = self.has_meta_now(&[a], at)? {
                    word = self.without(word, meta, at)?;
                }
                self.val(word, Rc::new(Shape::integer(width, signed)))
            }
            ("to_unsigned" | "to_signed", [a, n]) => {
                let width = self.new_length(n, at)?;
                let shape = self.typed(ty, Some(Dim::down(width)), at)?;
                if width == 0 {
                    return Ok(Some(Val::new(Node::Null, shape)));
                }
                let word = self.fit(a, width, at)?;
                self.val(word, shape)
            }
            ("std_match", [_, _]) if has_null(args) => self.decided(false, false, at),
            ("std_match", [a, b]) => self.matching((true, true), [a, b], at)?,
            ("to_01" | "to_x01" | "to_x01z" | "to_ux01", [a, ..]) => {
                self.same_bits(name, a, ty, at)?
            }
            _ => return Ok(None),
        };
        if name == "\"abs\"" || arithmetic.contains(&name) {
            self.summed(name, args, &val, at)?;
        }
        Ok(Some(val))
    }

    /// The shifts and rotations; `None` for another name.
    fn numeric_shift(&mut self, name: &str, args: &[Val], at: Place<'_>) -> R<Option<Val>> {
        let [a, n] = args else {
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
        let (len, is_signed) = vector(a).ok_or(Stop)?;
        let shift = if is_signed { signed } else { unsigned };
        // The count of a function is a NATURAL, and that of an operator can be negative.
        let natural = match &n.node {
            Node::Number(_) => None,
            _ if name.starts_with('"') || !n.shape.is_signed() => None,
            _ => Some(self.natural(n, at)?),
        };
        let n = natural.as_ref().unwrap_or(n);
        let val = self.shift(shift, a, n, at)?;
        // A shift to the right with the sign gives the operand itself when there is nothing to
        // shift, and then the result has the index range of the operand.
        let is_static = matches!(n.node, Node::Number(_));
        let negative = matches!(n.node, Node::Number(n) if n < 0);
        let copies = match shift {
            Shift::RightSigned => !negative,
            Shift::LeftSigned => negative || !is_static && n.shape.is_signed(),
            _ => false,
        };
        let itself = match n.node {
            Node::Number(n) => Some(n == 0 || len <= 1),
            _ if len <= 1 => Some(true),
            _ => None,
        };
        Ok(Some(match (copies, itself) {
            (true, Some(true)) => val,
            (true, None) => {
                let loose = val.loose || val.shape.dim() != Some(Dim::down(len));
                Val { loose, ..val }
            }
            _ => down(val),
        }))
    }

    /// A number with a sign that is not negative, without the sign.
    fn natural(&mut self, n: &Val, at: Place<'_>) -> R<Val> {
        let width = n.shape.width().saturating_sub(1).max(1);
        let word = self.operand(n, at)?;
        let word = self.ops.extract(word, 0, width, at)?;
        Ok(self.val(word, Rc::new(Shape::integer(width, false))))
    }

    /// The lengths of the operands of an operation of `numeric_std`. One that is no vector takes
    /// that of the vector.
    fn lengths(&mut self, [a, b]: [&Val; 2], at: Place<'_>) -> R<[u32; 2]> {
        let lengths = match (vector(a), vector(b)) {
            (Some(own), Some(other)) => [own.0, other.0],
            (Some(own), None) => [own.0, own.0],
            (None, Some(other)) => [other.0, other.0],
            (None, None) => return self.refuse(at, "numeric operation without a vector"),
        };
        if lengths.contains(&0) {
            return self.refuse(at, "null array as an operand of a numeric operation");
        }
        Ok(lengths)
    }

    /// `+` and `-`: the length of the longer vector. An integer is taken at the length of the
    /// vector, and a single bit is added as 0 or 1.
    fn numeric_sum(&mut self, kind: OpKind, vals: [&Val; 2], at: Place<'_>) -> R<Val> {
        let lengths = self.lengths(vals, at)?;
        let width = lengths[0].max(lengths[1]);
        self.arithmetic(kind, vals, width, at)
    }

    /// An operation whose operands and result have `width` bits.
    fn arithmetic(&mut self, kind: OpKind, [a, b]: [&Val; 2], width: u32, at: Place<'_>) -> R<Val> {
        let sides = [self.fit(a, width, at)?, self.fit(b, width, at)?];
        let word = self.ops.nary(kind, &sides, at)?;
        Ok(self.val(word, result([a, b], width)))
    }

    /// The operands with an integer at the length of the vector: its low bits, as `to_unsigned`
    /// and `to_signed` give them.
    fn at_length(&mut self, vals: [&Val; 2], lengths: [u32; 2], at: Place<'_>) -> R<[Val; 2]> {
        let mut out = vals.map(Clone::clone);
        for (val, len) in out.iter_mut().zip(lengths) {
            if vector(val).is_none() {
                let word = self.fit(val, len, at)?;
                *val = self.val(word, result(vals, len));
            }
        }
        Ok(out)
    }

    /// A vector with `width` bits and the index range `width - 1 downto 0`.
    fn widened(&mut self, val: &Val, width: u32, at: Place<'_>) -> R<Val> {
        let word = self.fit(val, width, at)?;
        Ok(self.val(word, Rc::new(val.shape.resized(width))))
    }

    /// `*`: the length is the sum of the lengths. An integer is taken at the length of the
    /// vector first.
    fn numeric_product(&mut self, vals: [&Val; 2], at: Place<'_>) -> R<Val> {
        let lengths = self.lengths(vals, at)?;
        let width = lengths[0] + lengths[1];
        if width > MAX_WIDTH {
            return self.refuse(at, format!("value wider than {MAX_WIDTH} bits"));
        }
        let [a, b] = self.at_length(vals, lengths, at)?;
        self.arithmetic(OpKind::Mul, [&a, &b], width, at)
    }

    /// `/` has the length of the left operand and `rem` and `mod` that of the right; with an
    /// integer it is the length of the vector. The operation is exact at a width that holds
    /// both operands.
    fn numeric_quotient(&mut self, op: Quotient, vals: [&Val; 2], at: Place<'_>) -> R<Val> {
        let lengths = self.lengths(vals, at)?;
        let length = match op {
            Quotient::Div => lengths[0],
            Quotient::Rem | Quotient::Mod => lengths[1],
        };
        let [a, b] = vals;
        let shape = result(vals, length);
        let signed = shape.is_signed();
        if signed && vector(a).is_none() {
            return self.refuse(at, "division of an integer by a signed vector");
        }
        let kind = match (op, signed) {
            (Quotient::Div, false) => OpKind::DivU,
            (Quotient::Div, true) => OpKind::DivS,
            // Without a sign `mod` and `rem` agree.
            (_, false) => OpKind::ModU,
            (_, true) => OpKind::ModS,
        };
        let holds = |v: &Val| v.shape.width() + u32::from(signed && !v.shape.is_signed());
        let width = holds(a).max(holds(b));
        let (x, y) = (self.fit(a, width, at)?, self.fit(b, width, at)?);
        self.divisor(y, at);
        let mut word = self.ops.nary(kind, &[x, y], at)?;
        if signed && op == Quotient::Mod {
            word = self.modulus(word, y, at)?;
        }
        let word = self.ops.resize(word, length, signed, at)?;
        if signed && op != Quotient::Rem && vector(b).is_none() && holds(b) > length {
            return self.by_integer(op, [a, b], (word, length), at);
        }
        Ok(self.val(word, shape))
    }

    /// The result of `signed / integer` and of `signed mod integer` when the integer may not fit
    /// the vector; `word` is that of numbers.
    fn by_integer(
        &mut self,
        op: Quotient,
        [a, b]: [&Val; 2],
        (word, length): (ValueId, u32),
        at: Place<'_>,
    ) -> R<Val> {
        let shape = result([a, b], length);
        if op == Quotient::Mod {
            return self.refuse(
                at,
                "signed `mod` by an integer that the vector may not hold",
            );
        }
        // It is 0 for a divisor that does not fit the vector. The exact quotient is 0 for each of
        // them but one: the least number of the vector by its negation.
        if length > 62 {
            return Ok(self.val(word, shape));
        }
        let end = 1i64 << (length - 1);
        let is_odd = self.compare(Relation::Eq, b, &Val::integer(end), at)?;
        let zero = self.ops.number(0, length, at)?;
        let word = self.ops.mux(is_odd, [zero, word], at)?;
        Ok(self.val(word, shape))
    }

    /// The relations compare numbers, whatever the lengths. A matching one of `numeric_std`
    /// takes an integer at the length of the vector first; the others do not. A metavalue makes
    /// `=` false and `/=` true, and an order with one is an error (IEEE 1076-2008 16.8.2.4.4). The
    /// bodies of the packages give FALSE for a null array, and TRUE for `/=`.
    fn numeric_relation(
        &mut self,
        package: Numeric,
        (relation, matching): (Relation, bool),
        vals: [&Val; 2],
        at: Place<'_>,
    ) -> R<Val> {
        if !matching && has_null(vals) {
            return Ok(self.decided(relation == Relation::Ne, false, at));
        }
        let lengths = self.lengths(vals, at)?;
        let is_equality = matches!(relation, Relation::Eq | Relation::Ne);
        let mut vals = vals.map(Clone::clone);
        if matching && package == Numeric::Std {
            vals = self.at_length([&vals[0], &vals[1]], lengths, at)?;
            let is_odd = vals.iter().any(|v| self.odd_cells(v).is_some())
                || vals.iter().any(|v| self.has_choice(v));
            if is_odd && is_equality {
                let width = lengths[0].max(lengths[1]);
                if lengths[0] != lengths[1] {
                    vals = [
                        self.numeric_resized(&vals[0], width, at)?,
                        self.numeric_resized(&vals[1], width, at)?,
                    ];
                }
                let [a, b] = &vals;
                return self.matching((relation == Relation::Eq, false), [a, b], at);
            }
        } else if is_equality {
            let odd = vals.iter().filter_map(|v| self.odd_cells(v));
            let has_meta = odd.flatten().any(is_meta);
            if has_meta {
                return Ok(self.decided(relation == Relation::Ne, true, at));
            }
        }
        if matching {
            for val in &vals {
                self.no_choice("order of", val, &[], at)?;
            }
        }
        let bad = self.has_meta_now(&[&vals[0], &vals[1]], at)?;
        let mut word = self.compare(relation, &vals[0], &vals[1], at)?;
        if let Some(bad) = bad {
            word = if relation == Relation::Ne {
                self.ops.nary(OpKind::Or, &[word, bad], at)?
            } else {
                self.without(word, bad, at)?
            };
        }
        Ok(self.val(word, boolean()))
    }

    /// The static length that `resize`, `to_unsigned` and `to_signed` give their result: a
    /// number, or that of a vector.
    fn new_length(&mut self, size: &Val, at: Place<'_>) -> R<u32> {
        let width = match (size.node, vector(size)) {
            (_, Some((len, _))) => Some(len),
            (Node::Number(n), None) => u32::try_from(n).ok(),
            _ => None,
        };
        match width {
            Some(width) if width > MAX_WIDTH => {
                self.refuse(at, format!("value wider than {MAX_WIDTH} bits"))
            }
            Some(width) => Ok(width),
            None => self.refuse(at, "resize to a length that is not static"),
        }
    }

    fn numeric_resize(&mut self, val: &Val, size: &Val, at: Place<'_>) -> R<Val> {
        let width = self.new_length(size, at)?;
        self.numeric_resized(val, width, at)
    }

    /// `resize`: a signed value that gets shorter keeps its sign bit (IEEE 1076-2008 16.8,
    /// function R.1), any other keeps its low bits. The elements are copied.
    fn numeric_resized(&mut self, val: &Val, width: u32, at: Place<'_>) -> R<Val> {
        let (len, signed) = vector(val).ok_or(Stop)?;
        let shape = Rc::new(val.shape.resized(width));
        if width == 0 {
            return Ok(Val::new(Node::Null, shape));
        }
        if len == 0 {
            let zero = self.ops.number(0, width, at)?;
            return Ok(Val::new(Node::Word(zero), shape));
        }
        let word = self.word_of(val, at)?;
        let word = if !signed || width >= len {
            self.ops.resize(word, width, signed, at)?
        } else {
            let mut parts = vec![self.ops.extract(word, len - 1, 1, at)?];
            if width > 1 {
                parts.push(self.ops.extract(word, 0, width - 1, at)?);
            }
            self.ops.concat(&parts, at)?
        };
        Ok(Val::new(Node::Word(word), shape))
    }
}
