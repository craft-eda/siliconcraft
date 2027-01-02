//! The value of the alternative that a selector chooses (IEEE 1076-2008 10.9).
//!
//! An ordinary case of several alternatives is one `onehot_mux`: its choices differ, so at most
//! one of them is met. Any other one, and one that gives an array with a part replaced, is a chain
//! of `mux` ops.

use craft_word::{OpKind, OpSpec, Pred, ValueId};
use downto::design::{Choice, Direction, ExprId, TypeId, Value};
use downto::word::Alternative;
use std::collections::BTreeSet;

use super::emit::{Place, is_meta, is_one, is_plain};
use super::expr::{Node, Val};
use super::shape::Shape;
use super::unit::Body;
use super::{R, Stop};
use crate::vhdl::{Class, LOGIC_ANY, LOGIC_OFF, Relation, integer_width};

/// How the alternatives are merged.
struct Chosen {
    /// For each alternative but the last one, whether it is chosen.
    by: Vec<ValueId>,
    vals: Vec<Val>,
    /// Whether each choice is the comparison with one value.
    is_exact: bool,
}

impl Body<'_, '_> {
    pub(super) fn case(
        &mut self,
        (matching, selector): (bool, ExprId),
        alternatives: &[Alternative],
        ty: TypeId,
        at: Place<'_>,
    ) -> R<Val> {
        let selector = self.get(selector)?;
        let Chosen {
            by: hits,
            mut vals,
            is_exact,
        } = self.chosen(matching, &selector, alternatives, at)?;
        let (shape, loose) = self.merged(ty, &mut vals, at)?;
        if shape.width() == 0 {
            return Ok(Val::new(Node::Null, shape));
        }
        let mut words = Vec::with_capacity(vals.len());
        for val in &vals {
            words.push(self.sized(val, &shape, at)?);
        }
        let is_known = hits.iter().any(|h| self.ops.known(*h).is_some());
        // The op has no form for arrays, and a store of an array wants one value of that type. It
        // has none for bits that only some arms write either.
        let is_other =
            |w: &ValueId| self.ops.view(*w).is_some() || !self.ops.free_in(*w).is_empty();
        let is_other = words.iter().any(is_other);
        let word = if is_exact && !is_known && !is_other && hits.len() > 1 {
            let any = self.ops.nary(OpKind::Or, &hits, at)?;
            let mut select = vec![self.ops.not(any, at)?];
            select.extend(hits.iter().rev());
            let sel = self.ops.concat(&select, at)?;
            let spec = OpSpec::OnehotMux { sel, data: &words };
            self.ops.value(spec, at)?
        } else {
            let mut word = words.pop().ok_or(Stop)?;
            for (hit, value) in hits.into_iter().zip(words).rev() {
                word = self.ops.mux(hit, [value, word], at)?;
            }
            word
        };
        Ok(Val {
            loose,
            ..self.val(word, shape)
        })
    }

    /// The alternatives that can be chosen. The choices cover every value of the selector
    /// (IEEE 1076-2008 10.9), so the last one is chosen when no other is.
    fn chosen(
        &mut self,
        matching: bool,
        selector: &Val,
        alternatives: &[Alternative],
        at: Place<'_>,
    ) -> R<Chosen> {
        if self.odd_cells(selector).is_some() {
            return self.refuse(at, "case on a value other than '0' and '1'");
        }
        let is_flat = match &*selector.shape {
            Shape::Scalar(_) | Shape::Vector { .. } => true,
            // An array of characters.
            Shape::Array { elem, .. } => matches!(&**elem, Shape::Scalar(_)),
            Shape::Record { .. } => false,
        };
        if !is_flat || selector.shape.width() == 0 {
            return self.refuse(at, "case on a null array or a composite value");
        }
        let word = self.word_of(selector, at)?;
        let meta = self.suspect(selector, at)?.map(|s| s.marks.meta);
        let selected = (selector, word, meta);
        // With the marks of a metavalue the select would not be proved one-hot.
        let mut is_exact = !matching && meta.is_none();
        let mut of: Vec<(Vec<ValueId>, Val)> = Vec::with_capacity(alternatives.len());
        let mut others = None;
        for alternative in alternatives {
            if alternative.choices.contains(&Choice::Others) {
                others = Some(self.copied_of(alternative.value, at)?);
                continue;
            }
            let mut met = Met::default();
            for choice in &alternative.choices {
                match choice {
                    Choice::Value(value) => {
                        self.meet(matching, selected, value, &mut met, at)?;
                    }
                    Choice::Range(range) => {
                        let (left, right) = (range.left, range.right);
                        let (low, high) = match range.direction {
                            Direction::To => (left, right),
                            Direction::Downto => (right, left),
                        };
                        if is_logic(&selector.shape) {
                            for position in low..=high {
                                let value = Value::Integer(position);
                                self.meet(matching, selected, &value, &mut met, at)?;
                            }
                        } else if low <= high {
                            is_exact = false;
                            let (low, high) = (Val::integer(low), Val::integer(high));
                            let low = self.compare(Relation::Ge, selector, &low, at)?;
                            let high = self.compare(Relation::Le, selector, &high, at)?;
                            met.hits.push(self.ops.nary(OpKind::And, &[low, high], at)?);
                        }
                    }
                    Choice::Others => {}
                    Choice::Field(_) | Choice::Expr(_) | Choice::Dynamic(_) => {
                        return self.refuse(at, "choice that is not static");
                    }
                }
            }
            if !met.weak.is_subset(&met.strong) {
                // The hardware has one value for the weak and the strong one (IEEE 1076-2008
                // 16.8.2.4.2), and the strong one chooses another alternative.
                return self.refuse(at, "choice of 'L' or 'H' without that of '0' or '1'");
            }
            if !met.hits.is_empty() {
                of.push((met.hits, self.copied_of(alternative.value, at)?));
            }
        }
        if let Some(others) = others {
            of.push((Vec::new(), others));
        }
        if alternatives.iter().flat_map(|a| &a.choices).any(|choice| {
            let Choice::Value(value) = choice else {
                return false;
            };
            let cells = selector.shape.cells(value);
            cells.is_ok_and(|cells| cells.contains(&LOGIC_OFF))
        }) {
            let text = "a choice with 'Z' never occurs, also for this selector, which can be 'Z'";
            self.ask((word, false), at, text);
        }
        let Some((_, last)) = of.pop() else {
            return self.refuse(at, "case without a choice that can occur");
        };
        let mut out = Chosen {
            by: Vec::with_capacity(of.len()),
            vals: Vec::with_capacity(of.len() + 1),
            is_exact,
        };
        for (hits, val) in of {
            out.by.push(match &*hits {
                [one] => *one,
                _ => self.ops.nary(OpKind::Or, &hits, at)?,
            });
            out.vals.push(val);
        }
        out.vals.push(last);
        Ok(out)
    }

    /// Adds to `met` when the selector has the value `value`. A choice with a metavalue never
    /// occurs (IEEE 1076-2008 16.8.2.4.5), but for `'-'` in a matching case, which stands for
    /// any value there.
    fn meet(
        &mut self,
        matching: bool,
        (selector, word, meta): (&Val, ValueId, Option<ValueId>),
        value: &Value,
        met: &mut Met,
        at: Place<'_>,
    ) -> R<()> {
        let shape = &*selector.shape;
        if let (Shape::Scalar(s), Value::Integer(v)) = (shape, value)
            && !is_logic(shape)
        {
            if let Node::Number(own) = selector.node {
                met.hits.push(self.ops.number((own == *v).into(), 1, at)?);
            } else if integer_width(0.min(*v), *v).0 + u32::from(s.signed && *v >= 0) <= s.width
                && (s.signed || *v >= 0)
            {
                let value = self.ops.number(*v, s.width, at)?;
                met.hits.push(self.ops.icmp(Pred::Eq, [word, value], at)?);
            }
            return Ok(());
        }
        let cells = shape
            .cells(value)
            .or_else(|e| self.refuse(at, format!("choice: {e}")))?;
        let is_any = |c: u8| matching && c == LOGIC_ANY;
        if cells.iter().any(|c| is_meta(*c) && !is_any(*c)) {
            if meta.is_some() && !matching {
                let text = "choice with a metavalue for a value that can be one";
                return self.refuse(at, text);
            }
            return Ok(());
        }
        let bits: Vec<bool> = cells.iter().map(|c| is_one(*c)).collect();
        if !matching && !cells.iter().all(|c| is_plain(*c)) {
            met.weak.insert(bits);
            return Ok(());
        }
        let width = shape.width();
        let (mut side, mut meta) = (word, meta);
        if cells.iter().any(|c| is_any(*c)) {
            let mask = |i: u32| !is_any(cells[i as usize]);
            let mask = self.ops.bits(width, mask, at)?;
            side = self.ops.nary(OpKind::And, &[word, mask], at)?;
            if let Some(meta) = &mut meta {
                *meta = self.ops.nary(OpKind::And, &[*meta, mask], at)?;
            }
        }
        let value = self.ops.bits(width, |i| bits[i as usize], at)?;
        let mut hit = self.ops.icmp(Pred::Eq, [side, value], at)?;
        if let Some(meta) = meta {
            let meta = self.ops.nary(OpKind::OrR, &[meta], at)?;
            hit = self.verdict(hit, (Some(meta), false), at)?;
        }
        met.hits.push(hit);
        met.strong.insert(bits);
        Ok(())
    }
}

/// What the choices of an alternative are.
#[derive(Default)]
struct Met {
    /// Whether the selector has the value of a choice.
    hits: Vec<ValueId>,
    /// The bits of the choices of `'0'` and `'1'`.
    strong: BTreeSet<Vec<bool>>,
    /// The bits of the choices with a weak value.
    weak: BTreeSet<Vec<bool>>,
}

fn is_logic(shape: &Shape) -> bool {
    matches!(shape, Shape::Scalar(s) if s.class == Class::Logic)
}
