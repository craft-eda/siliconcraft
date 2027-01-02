//! The left side of an assignment: which bits of which variables it writes.
//!
//! A left side is a variable, a select of one, or a concatenation of those. [`written`] gives
//! the bits it writes without making any op, for the driver plan. [`targets`] lowers the
//! starts that are computed and gives the targets that a right side is split into. Both walk
//! a concatenation with an explicit stack, so the depth of a left side never reaches the call
//! stack.

use craft_api::diag::Diagnostic;
use craft_word::ValueId;

use super::expr::{
    BitSel, Dynamic, ElemTarget, Extent, Fixed, Level, clipped_target, dynamic_target, elem_target,
    fixed_target, invalid_select, packed_width, static_prefix, support::packed_type, target_error,
    target_var, two_state_constant,
};
use super::{Cx, Reads};
use crate::exchange::check::expr_ty;
use crate::exchange::model::{Expr, Span, Type};

/// Bits that an assignment writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    /// A constant range of a variable.
    Fixed {
        /// The variable.
        var: u32,
        /// The lowest bit.
        lo: u32,
        /// The number of bits.
        width: u32,
    },
    /// A range whose start is computed: `offset` is the bit offset from bit 0 of the variable,
    /// a signed value wide enough that a start before the variable is negative.
    Dynamic {
        /// The variable.
        var: u32,
        /// The bit offset of the lowest bit.
        offset: ValueId,
        /// The number of bits.
        width: u32,
        /// The bits `[lo, hi)` of the variable that the select is taken from.
        lo: u32,
        /// One past the highest of them.
        hi: u32,
        /// The values between the variable and the window that the window is clipped at.
        extents: Vec<Extent>,
    },
    /// An element of an unpacked array with a computed index: the element whose position
    /// equals each computed position is written, and no element when the index is outside its
    /// dimension (IEEE 1800-2023 7.4.5). The bit offset is `lo` plus the sum over the levels of
    /// `position * stride`.
    Elem {
        /// The variable.
        var: u32,
        /// The constant part of the bit offset.
        lo: u32,
        /// The number of bits.
        width: u32,
        /// The bit of the value that goes to the lowest bit written.
        skip: u32,
        /// The computed indices, outermost array first.
        levels: Vec<Level>,
        /// A select with a computed start inside the element.
        bit: Option<BitSel>,
    },
    /// A constant select outside its variable: the write does nothing (IEEE 1800-2023 7.4.5).
    /// Only [`targets`] gives it; [`written`] leaves it out.
    Outside {
        /// The variable.
        var: u32,
    },
    /// A constant select that sticks out of its variable: only the bits that are inside are
    /// written (IEEE 1800-2023 11.5.1). Bit `skip` of the value goes to bit `lo`. Only
    /// [`targets`] gives it.
    Clipped {
        /// The variable.
        var: u32,
        /// The lowest bit written.
        lo: u32,
        /// The number of bits written.
        width: u32,
        /// The bit of the value that goes to bit `lo`.
        skip: u32,
        /// The indices of the select that are inside, as written (left, right).
        indices: (i64, i64),
        /// Whether it is a slice of an unpacked array.
        unpacked: bool,
    },
}

impl Target {
    /// The variable that the target writes.
    pub(crate) fn var(&self) -> u32 {
        match self {
            Target::Fixed { var, .. }
            | Target::Dynamic { var, .. }
            | Target::Elem { var, .. }
            | Target::Outside { var }
            | Target::Clipped { var, .. } => *var,
        }
    }
}

/// The leaves of a left side, first item of a concatenation first: the expressions that are
/// not concatenations.
fn leaves(cx: &Cx<'_>, lhs: u32) -> Result<Vec<u32>, Diagnostic> {
    let mut out = Vec::new();
    let mut stack = vec![lhs];
    while let Some(i) = stack.pop() {
        let e = usize::try_from(i)
            .ok()
            .and_then(|i| cx.md.exprs.get(i))
            .ok_or_else(|| target_error(cx, i))?;
        if let Expr::Concat { items, .. } = e {
            stack.extend(items.iter().rev());
        } else {
            out.push(i);
        }
    }
    Ok(out)
}

/// The value of the constant `rhs` for the left side `lhs`, when an x or z bit of it goes to an
/// operand of a two-state type ([`two_state_constant`]); `None` for any other right side.
///
/// # Errors
/// The errors of reading the constant and the types.
pub(crate) fn assigned_constant(
    cx: &mut Cx<'_>,
    (lhs, rhs): (u32, u32),
    span: &Span,
) -> Result<Option<ValueId>, Diagnostic> {
    let mut parts = Vec::new();
    for leaf in leaves(cx, lhs)? {
        // An operand of an unpacked type has no conversion of its bits.
        if !matches!(
            cx.ex
                .types
                .get(expr_ty(&cx.md.exprs[leaf as usize]) as usize),
            Some(Type::Bits { .. })
        ) {
            return Ok(None);
        }
        parts.push(packed_type(cx, leaf)?);
    }
    two_state_constant(cx, &parts, rhs, span)
}

/// What the plan knows of one write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Written {
    /// The variable.
    pub var: u32,
    /// The bits `[lo, hi)` that the write drives: the longest static prefix of the left side
    /// (IEEE 1800-2023 11.5.3), which is the whole select when its indices are constant.
    pub range: Option<(u32, u32)>,
    /// Whether the write is exactly these bits: no computed index, and no constant select
    /// that is outside.
    pub exact: bool,
}

/// The bits that the left side `lhs` drives, in the order of its leaves. A select with a
/// computed index drives the window of its longest static prefix. A constant select that
/// sticks out of its variable drives the bits inside it, and one that is an invalid index
/// drives nothing, as [`targets`] gives them.
///
/// # Errors
/// `RTL0255` for a left side that is not a variable or a select of one.
pub(crate) fn written(cx: &Cx<'_>, lhs: u32) -> Result<Vec<Written>, Diagnostic> {
    let mut out = Vec::new();
    for leaf in leaves(cx, lhs)? {
        if let Some(c) = clipped_target(cx, leaf)? {
            if c.width > 0 {
                out.push(Written {
                    var: c.var,
                    range: Some((c.lo, c.lo + c.width)),
                    exact: false,
                });
            }
            continue;
        }
        if invalid_select(cx, leaf)? {
            // An invalid index: the write does nothing (IEEE 1800-2023 7.4.5).
            continue;
        }
        if let Some(Fixed { var, lo, width }) = fixed_target(cx, leaf)? {
            out.push(Written {
                var,
                range: Some((lo, lo + width)),
                exact: true,
            });
        } else if let Some((var, lo, hi)) = static_prefix(cx, leaf)? {
            // A select with a computed index, or one that `targets` reports.
            out.push(Written {
                var,
                range: Some((lo, hi)),
                exact: false,
            });
        } else {
            return Err(target_error(cx, leaf));
        }
    }
    Ok(out)
}

/// The targets of the left side `lhs`, each with the width of its part of the right side, most
/// significant first (the first item of a concatenation first). A constant select that is an
/// invalid index is a [`Target::Outside`], because the write does nothing (IEEE 1800-2023
/// 7.4.5), and one that sticks out of its variable is a [`Target::Clipped`] (11.5.1).
///
/// # Errors
/// `RTL0255` for a left side that is not a variable or a select of one, `RTL0257` for a
/// constant select that sticks out of an element with a computed index, and the errors of
/// lowering a computed start.
pub(crate) fn targets(
    cx: &mut Cx<'_>,
    rd: &mut dyn Reads,
    lhs: u32,
) -> Result<Vec<(Target, u32)>, Diagnostic> {
    let mut out = Vec::new();
    for leaf in leaves(cx, lhs)? {
        let w = packed_width(cx, leaf)?;
        if let Some(c) = clipped_target(cx, leaf)? {
            out.push((
                if c.width == 0 {
                    Target::Outside { var: c.var }
                } else {
                    Target::Clipped {
                        var: c.var,
                        lo: c.lo,
                        width: c.width,
                        skip: c.skip,
                        indices: c.indices,
                        unpacked: c.unpacked,
                    }
                },
                w,
            ));
            continue;
        }
        if invalid_select(cx, leaf)? {
            // An invalid index anywhere in the chain: the write does nothing (IEEE 1800-2023
            // 7.4.5), whatever the other indices are.
            if let Some(var) = target_var(cx, leaf)? {
                out.push((Target::Outside { var }, w));
                continue;
            }
        }
        let fixed = fixed_target(cx, leaf)?;
        if let Some(Fixed { var, lo, width }) = fixed {
            out.push((Target::Fixed { var, lo, width }, w));
        } else if let Some(t) = elem_target(cx, rd, leaf)? {
            out.push((
                match t {
                    ElemTarget::Elem(e) => Target::Elem {
                        var: e.var,
                        lo: e.lo,
                        width: e.width,
                        skip: e.skip,
                        levels: e.levels,
                        bit: e.bit,
                    },
                    ElemTarget::Outside(var) => Target::Outside { var },
                },
                w,
            ));
        } else if let Some(Dynamic {
            var,
            lo,
            hi,
            offset,
            width,
            extents,
        }) = dynamic_target(cx, rd, leaf)?
        {
            out.push((
                Target::Dynamic {
                    var,
                    offset,
                    width,
                    lo,
                    hi,
                    extents,
                },
                w,
            ));
        } else {
            return Err(target_error(cx, leaf));
        }
    }
    Ok(out)
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "the index is `i`, the variable `y` and the left side `e`"
)]
mod tests {
    use craft_api::diag::Diagnostic;
    use craft_word::{OpSpec, SrcSpan, WordIr};

    use super::*;
    use crate::codes::RTL0255;
    use crate::exchange::build::{ExBuilder, ModBuilder, span};
    use crate::exchange::model::{Exchange, PartDir, Span, VarKind};
    use crate::fold::Fold;
    use crate::lower::eval::OPTS;
    use crate::lower::eval::{Built, Dc, eval};

    /// Reads variable 0, the index `i`, as the input value `v`.
    struct Index(ValueId);

    impl Reads for Index {
        fn read(
            &mut self,
            cx: &mut Cx<'_>,
            var: u32,
            lo: u32,
            width: u32,
            _span: &Span,
        ) -> Result<ValueId, Diagnostic> {
            assert_eq!((var, lo, width), (0, 0, 4));
            let _ = cx;
            Ok(self.0)
        }
    }

    /// A left side to build, the width of the target and the offset it gives for each start.
    type Case = (
        &'static str,
        fn(&mut ModBuilder<'_>, u32) -> u32,
        u32,
        fn(i128) -> i128,
    );

    /// `y` is variable 1, an 8-bit variable.
    fn exchange(lhs: impl FnOnce(&mut ModBuilder<'_>, u32) -> u32) -> (Exchange, u32) {
        let mut b = ExBuilder::new();
        let t4 = b.bits(4, false, false);
        let t8 = b.bits(8, false, false);
        let mut m = b.module("t");
        m.input("i", t4);
        let y = m.var("y", VarKind::Wire, t8);
        let e = lhs(&mut m, y);
        m.done();
        (b.finish(&[0]), e)
    }

    /// Lowers the targets of the left side `e` and returns them with the module that holds
    /// the offsets, as an interpreter module with one output per target.
    fn lowered(ex: &Exchange, e: u32) -> Result<(Vec<(Target, u32)>, Built), Diagnostic> {
        let md = &ex.modules[0];
        let mut ir = WordIr::new();
        let m = ir.add_module("t").unwrap();
        let sp = SrcSpan {
            file: "test.sv",
            start: 0,
            end: 0,
        };
        let op = ir
            .add_op(
                m,
                OpSpec::Input {
                    name: "i",
                    width: 4,
                },
                None,
                Some(sp),
            )
            .unwrap();
        let i = ValueId::new(ir.op_results(op).start);
        let (mut fold, mut diags) = (Fold::default(), Vec::new());
        let layouts = crate::lower::name::Layouts::new(ex);
        let mut cx = Cx {
            ex,
            md,
            ir: &mut ir,
            m,
            fold: &mut fold,
            diags: &mut diags,
            opts: &OPTS,
            layouts: &layouts,
            known: std::collections::BTreeMap::new(),
            known_expr: std::collections::BTreeMap::new(),
            roots: std::collections::BTreeMap::new(),
            kept: std::collections::BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
            mems: crate::lower::memory::Mems::default(),
        };
        let parts = targets(&mut cx, &mut Index(i), e)?;
        for (k, (t, _)) in parts.iter().enumerate() {
            if let Target::Dynamic { offset, .. } = t {
                ir.add_op(
                    m,
                    OpSpec::Output {
                        name: &format!("o{k}"),
                        value: *offset,
                    },
                    None,
                    None,
                )
                .unwrap();
            }
        }
        Ok((
            parts,
            Built {
                ir,
                m,
                reads: Vec::new(),
                diags: Vec::new(),
            },
        ))
    }

    fn select(m: &mut ModBuilder<'_>, y: u32, left: i32, right: i32, elem: u32) -> u32 {
        let base = m.refv(y);
        let index = m.refv(0);
        let ty = m.bits(elem, false, false);
        m.expr(Expr::Index {
            base,
            index,
            left,
            right,
            elem,
            ty,
            span: span(),
        })
    }

    fn indexed(
        m: &mut ModBuilder<'_>,
        y: u32,
        (n, dir): (u32, PartDir),
        (left, right): (i32, i32),
    ) -> u32 {
        let base = m.refv(y);
        let start = m.refv(0);
        let ty = m.bits(n, false, false);
        m.expr(Expr::Part {
            base,
            start,
            width: n,
            dir,
            left,
            right,
            elem: 1,
            ty,
            span: span(),
        })
    }

    /// The offset for every `i` from 0 to 15, as a signed number of the 58-bit offset value.
    fn offsets(ex: &Exchange, e: u32) -> (Target, u32, Vec<i128>) {
        let (parts, b) = lowered(ex, e).unwrap();
        assert_eq!(parts.len(), 1);
        let (t, w) = parts[0].clone();
        let all = (0..16u128)
            .map(|i| {
                let v = eval(&b, &[("i", i)], Dc::Zero)["o0"];
                // The offset has 58 bits: a start before the variable wraps to the top.
                crate::lower::eval::signed(v, 58)
            })
            .collect();
        (t, w, all)
    }

    #[test]
    fn computed_starts_give_the_bit_offset() {
        // Descending `y[7:0]`: `y[i]` is bit i, `y[i +: 3]` starts at i and `y[i -: 3]` at i - 2.
        let cases: [Case; 6] = [
            ("y[i]", |m, y| select(m, y, 7, 0, 1), 1, |i| i),
            (
                "y[i +: 3]",
                |m, y| indexed(m, y, (3, PartDir::Up), (7, 0)),
                3,
                |i| i,
            ),
            (
                "y[i -: 3]",
                |m, y| indexed(m, y, (3, PartDir::Down), (7, 0)),
                3,
                |i| i - 2,
            ),
            // Ascending `y[0:7]`: element k is bit 7 - k.
            ("asc y[i]", |m, y| select(m, y, 0, 7, 1), 1, |i| 7 - i),
            (
                "asc y[i +: 3]",
                |m, y| indexed(m, y, (3, PartDir::Up), (0, 7)),
                3,
                |i| 5 - i,
            ),
            (
                "asc y[i -: 3]",
                |m, y| indexed(m, y, (3, PartDir::Down), (0, 7)),
                3,
                |i| 7 - i,
            ),
        ];
        for (name, f, width, want) in cases {
            let (ex, e) = exchange(f);
            let (t, w, got) = offsets(&ex, e);
            assert_eq!(w, width, "{name}");
            let Target::Dynamic { var, width: tw, .. } = t else {
                panic!("{name}: {t:?}");
            };
            assert_eq!((var, tw), (1, width), "{name}");
            for (i, g) in got.iter().enumerate() {
                assert_eq!(*g, want(i as i128), "{name}: i = {i}");
            }
        }
    }

    #[test]
    fn a_computed_element_wider_than_a_bit_as_the_whole_left_side_is_a_row() {
        // `y[i]` of the 2-bit elements of `y[3:0]` writes one row per value of `i`, not every
        // bit of the value at every bit offset; a single bit (`y[i]` above) stays an offset.
        let (ex, e) = exchange(|m, y| select(m, y, 3, 0, 2));
        let (parts, _) = lowered(&ex, e).unwrap();
        assert_eq!(parts.len(), 1);
        let (t, w) = &parts[0];
        assert_eq!(*w, 2);
        let Target::Elem {
            var,
            lo,
            width,
            skip,
            levels,
            bit,
        } = t
        else {
            panic!("{t:?}");
        };
        assert_eq!((*var, *lo, *width, *skip, bit), (1, 0, 2, 0, &None));
        assert_eq!(levels.len(), 1);
        assert_eq!((levels[0].count, levels[0].stride), (4, 2));
    }

    #[test]
    fn a_start_before_the_variable_is_above_its_width() {
        // `y[i -: 3]` at i = 0 starts at bit -2: the offset is a huge unsigned value, so one
        // unsigned compare with the variable width finds it out of range.
        let (ex, e) = exchange(|m, y| indexed(m, y, (3, PartDir::Down), (7, 0)));
        let (parts, b) = lowered(&ex, e).unwrap();
        assert_eq!(parts.len(), 1);
        let raw = eval(&b, &[("i", 0)], Dc::Zero)["o0"];
        assert_eq!(raw, (1u128 << 58) - 2);
        assert!(raw > 8);
    }

    #[test]
    fn constant_selects_are_fixed_and_concatenations_split_in_order() {
        // {y[7:4], y[1]}: a 4-bit part and a 1-bit part, most significant first.
        let (ex, e) = exchange(|m, y| {
            let t4 = m.bits(4, false, false);
            let t1 = m.bits(1, false, false);
            let base = m.refv(y);
            let hi = m.expr(Expr::Range {
                base,
                msb: 7,
                lsb: 4,
                left: 7,
                right: 0,
                elem: 1,
                ty: t4,
                span: span(),
            });
            let base = m.refv(y);
            let it = m.bits(32, false, false);
            let index = m.konst(it, "1");
            let lo = m.expr(Expr::Index {
                base,
                index,
                left: 7,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            });
            let t5 = m.bits(5, false, false);
            m.expr(Expr::Concat {
                items: vec![hi, lo],
                ty: t5,
                span: span(),
            })
        });
        let (parts, _) = lowered(&ex, e).unwrap();
        assert_eq!(
            parts,
            [
                (
                    Target::Fixed {
                        var: 1,
                        lo: 4,
                        width: 4
                    },
                    4
                ),
                (
                    Target::Fixed {
                        var: 1,
                        lo: 1,
                        width: 1
                    },
                    1
                )
            ]
        );
    }

    #[test]
    fn forms_that_are_no_target_are_errors() {
        // A constant is not a target; a select outside the variable writes nothing.
        let (ex, e) = exchange(|m, _| {
            let t = m.bits(4, false, false);
            m.konst(t, "1")
        });
        let d = lowered(&ex, e).err().expect("the left side is no target");
        assert_eq!(d.code(), RTL0255);
        assert_eq!(
            d.message,
            "this form is not a packed variable or a select of one, so it cannot be written here"
        );
        let (ex, e) = exchange(|m, y| {
            let t1 = m.bits(1, false, false);
            let base = m.refv(y);
            let it = m.bits(32, false, false);
            let index = m.konst(it, "9");
            m.expr(Expr::Index {
                base,
                index,
                left: 7,
                right: 0,
                elem: 1,
                ty: t1,
                span: span(),
            })
        });
        let (parts, _) = lowered(&ex, e).expect("an outside select is a target");
        assert_eq!(parts, vec![(Target::Outside { var: 1 }, 1)]);
    }
}
