//! Each rewrite rule of `build.rs`: the shape that the rule matches, built with `intern` so that
//! nothing has rewritten it, every value of the operands at the widths 1 to 4, and the shape of
//! the result. A rule that does not fire fails its test, and so does a result that differs in
//! value.

use craft_bv::eval::{apply, eval};
use craft_bv::{Arena, Bv, Op, TermId};

/// The terms of `a` under `root`, made again with the rewriting `mk_*` functions.
fn rewritten(a: &Arena, root: TermId) -> (Arena, TermId) {
    let mut b = a.with_same_vars();
    let mut map: Vec<TermId> = Vec::new();
    for t in (0..a.len() as u32).map(TermId) {
        let n = a.node(t);
        let r = match n.op {
            Op::Var => b.var_term(n.args[0]),
            Op::Const => b.constant(&a.value(t).unwrap()),
            op => {
                let x: Vec<TermId> = n.children().map(|c| map[c.0 as usize]).collect();
                b.mk(op, n.width, n.args[1], &x)
            }
        };
        map.push(r);
    }
    let r = map[root.0 as usize];
    (b, r)
}

fn op(a: &Arena, t: TermId) -> Op {
    a.node(t).op
}

/// The operand `i` of a term.
fn arg(a: &Arena, t: TermId, i: usize) -> TermId {
    TermId(a.node(t).args[i])
}

/// The lowest bit of an extract.
fn low(a: &Arena, t: TermId) -> u32 {
    a.node(t).args[1]
}

/// A test of a term.
type Test<'a> = &'a dyn Fn(&Arena, TermId) -> bool;

/// True when the term is `o` with operands that `f` accepts, in order.
fn is(a: &Arena, t: TermId, o: Op, f: &[Test]) -> bool {
    op(a, t) == o && f.iter().enumerate().all(|(i, f)| f(a, arg(a, t, i)))
}

/// True when the term is `o` of two operands that `f` and `g` accept in either order.
fn is2(a: &Arena, t: TermId, o: Op, f: Test, g: Test) -> bool {
    op(a, t) == o
        && ((f(a, arg(a, t, 0)) && g(a, arg(a, t, 1)))
            || (g(a, arg(a, t, 0)) && f(a, arg(a, t, 1))))
}

fn value(a: &Arena, t: TermId) -> bool {
    op(a, t) == Op::Const
}

fn any(_: &Arena, _: TermId) -> bool {
    true
}

fn var(a: &Arena, t: TermId) -> bool {
    op(a, t) == Op::Var
}

/// All assignments of variables of these widths.
fn assignments(widths: &[u32]) -> Vec<Vec<Bv>> {
    let total: u32 = widths.iter().sum();
    assert!(total <= 16, "{total} bits of variables");
    (0..1u64 << total)
        .map(|mut n| {
            widths
                .iter()
                .map(|&w| {
                    let v = Bv::from_u64(w, n);
                    n >>= w;
                    v
                })
                .collect()
        })
        .collect()
}

/// `shape` makes a term with `intern` at a width from 1 to 4, or nothing when the rule needs
/// more. `fired` says that the result has the form the rule gives. At least one width must have
/// a shape.
fn rule(
    name: &str,
    shape: impl Fn(&mut Arena, u32) -> Option<TermId>,
    fired: impl Fn(&Arena, TermId) -> bool,
) {
    let mut ran = 0;
    for w in 1..=4 {
        let mut a = Arena::default();
        let Some(t) = shape(&mut a, w) else {
            continue;
        };
        ran += 1;
        let (b, r) = rewritten(&a, t);
        assert!(
            fired(&b, r),
            "{name}, width {w}: the rule did not fire: {:?} {:?}",
            b.node(r),
            b.node(r).children().map(|c| b.node(c)).collect::<Vec<_>>()
        );
        let widths: Vec<u32> = a.vars().iter().map(|v| v.1).collect();
        for v in assignments(&widths) {
            assert_eq!(
                eval(&a, &[t], &v)[0],
                eval(&b, &[r], &v)[0],
                "{name}, width {w}, values {v:?}"
            );
        }
    }
    assert!(ran > 0, "{name}: no width has a shape");
}

fn extract(a: &mut Arena, x: TermId, lo: u32, w: u32) -> TermId {
    a.intern(Op::Extract, w, [x.0, lo, 0])
}

fn not(a: &mut Arena, x: TermId) -> TermId {
    let w = a.width(x);
    a.intern(Op::Not, w, [x.0, 0, 0])
}

fn bin(a: &mut Arena, o: Op, x: TermId, y: TermId) -> TermId {
    let w = if o == Op::Concat {
        a.width(x) + a.width(y)
    } else if matches!(o, Op::Eq | Op::Ult | Op::Slt) {
        1
    } else {
        a.width(x)
    };
    a.intern(o, w, [x.0, y.0, 0])
}

// ---- extract ----------------------------------------------------------------------------

#[test]
fn extract_of_a_value() {
    rule(
        "BV_EXTRACT_EVAL",
        |a, w| {
            let c = a.small(w + 2, 0b10110);
            Some(extract(a, c, 1, w))
        },
        |a, t| op(a, t) == Op::Const,
    );
}

#[test]
fn extract_of_all_bits() {
    rule(
        "BV_EXTRACT_FULL",
        |a, w| {
            let x = a.var("x", w);
            Some(extract(a, x, 0, w))
        },
        var,
    );
}

#[test]
fn extract_of_extract() {
    rule(
        "BV_EXTRACT_EXTRACT",
        |a, w| {
            let x = a.var("x", w + 3);
            let e = extract(a, x, 1, w + 1);
            Some(extract(a, e, 1, w))
        },
        |a, t| low(a, t) == 2 && is(a, t, Op::Extract, &[&var]),
    );
    rule(
        "BV_EXTRACT_EXTRACT, complement",
        |a, w| {
            let x = a.var("x", w + 3);
            let e = extract(a, x, 1, w + 1);
            let n = not(a, e);
            Some(extract(a, n, 1, w))
        },
        |a, t| low(a, t) == 2 && is(a, t, Op::Extract, &[&|a, t| is(a, t, Op::Not, &[&var])]),
    );
}

#[test]
fn extract_of_one_side_of_a_concatenation() {
    for inv in [false, true] {
        let make = move |a: &mut Arena, w: u32| {
            let (x, y) = (a.var("x", w + 1), a.var("y", w + 1));
            let c = bin(a, Op::Concat, x, y);
            let c = if inv { not(a, c) } else { c };
            (c, y, x)
        };
        // Below the cut, and above it.
        rule(
            "BV_EXTRACT_CONCAT_LHS_RHS, lower",
            move |a, w| {
                let (c, _, _) = make(a, w);
                Some(extract(a, c, 0, w))
            },
            move |a, t| {
                low(a, t) == 0
                    && if inv {
                        is(a, t, Op::Extract, &[&|a, t| is(a, t, Op::Not, &[&var])])
                    } else {
                        is(a, t, Op::Extract, &[&var])
                    }
            },
        );
        rule(
            "BV_EXTRACT_CONCAT_LHS_RHS, upper",
            move |a, w| {
                let (c, _, _) = make(a, w);
                Some(extract(a, c, w + 2, w))
            },
            move |a, t| {
                low(a, t) == 1
                    && if inv {
                        is(a, t, Op::Extract, &[&|a, t| is(a, t, Op::Not, &[&var])])
                    } else {
                        is(a, t, Op::Extract, &[&var])
                    }
            },
        );
    }
}

#[test]
fn extract_from_bit_0_across_a_concatenation() {
    for inv in [false, true] {
        rule(
            "BV_EXTRACT_CONCAT",
            move |a, w| {
                let (x, y) = (a.var("x", w + 1), a.var("y", w));
                let c = bin(a, Op::Concat, x, y);
                let c = if inv { not(a, c) } else { c };
                Some(extract(a, c, 0, w + 1))
            },
            move |a, t| {
                is(
                    a,
                    t,
                    Op::Concat,
                    &[&move |a, t| {
                        if inv {
                            is(a, t, Op::Extract, &[&|a, t| is(a, t, Op::Not, &[&var])])
                        } else {
                            is(a, t, Op::Extract, &[&var])
                        }
                    }],
                )
            },
        );
    }
    // A part that reaches across the cut and starts above bit 0 stays.
    rule(
        "extract across a concatenation from above bit 0 stays",
        |a, w| {
            let (x, y) = (a.var("x", w + 1), a.var("y", w + 1));
            let c = bin(a, Op::Concat, x, y);
            Some(extract(a, c, 1, w + 1))
        },
        |a, t| is(a, t, Op::Extract, &[&|a, t| op(a, t) == Op::Concat]),
    );
}

#[test]
fn extract_of_an_and() {
    for inv in [false, true] {
        rule(
            "BV_EXTRACT_AND",
            move |a, w| {
                let (x, y) = (a.var("x", w + 1), a.var("y", w + 1));
                let c = bin(a, Op::And, x, y);
                let c = if inv { not(a, c) } else { c };
                Some(extract(a, c, 1, w))
            },
            move |a, t| {
                let part = |a: &Arena, t| is(a, t, Op::Extract, &[&var]);
                if inv {
                    is(a, t, Op::Not, &[&|a, t| is(a, t, Op::And, &[&part, &part])])
                } else {
                    is(a, t, Op::And, &[&part, &part])
                }
            },
        );
    }
    // Neither operand is a value, a variable or an extract: the extract stays.
    rule(
        "BV_EXTRACT_AND, operands that are none of the three",
        |a, w| {
            let (x, y) = (a.var("x", w + 1), a.var("y", w + 1));
            let (p, q) = (bin(a, Op::Add, x, y), bin(a, Op::Mul, x, y));
            let c = bin(a, Op::And, p, q);
            Some(extract(a, c, 1, w))
        },
        |a, t| is(a, t, Op::Extract, &[&|a, t| op(a, t) == Op::And]),
    );
}

#[test]
fn extract_of_an_ite() {
    for inv in [false, true] {
        rule(
            "BV_EXTRACT_ITE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y) = (a.var("c", 1), a.var("x", w + 1), a.var("y", w + 1));
                let t = a.intern(Op::Ite, w + 1, [c.0, x.0, y.0]);
                let t = if inv { not(a, t) } else { t };
                Some(extract(a, t, 1, w))
            },
            move |a, t| {
                let part = |a: &Arena, t| is(a, t, Op::Extract, &[&var]);
                if inv {
                    is(
                        a,
                        t,
                        Op::Not,
                        &[&|a, t| is(a, t, Op::Ite, &[&var, &part, &part])],
                    )
                } else {
                    is(a, t, Op::Ite, &[&var, &part, &part])
                }
            },
        );
    }
    rule(
        "BV_EXTRACT_ITE, branches that are none of the three",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, x, y) = (a.var("c", 1), a.var("x", w + 1), a.var("y", w + 1));
            let (p, q) = (bin(a, Op::Add, x, y), bin(a, Op::Mul, x, y));
            let t = a.intern(Op::Ite, w + 1, [c.0, p.0, q.0]);
            Some(extract(a, t, 1, w))
        },
        |a, t| is(a, t, Op::Extract, &[&|a, t| op(a, t) == Op::Ite]),
    );
}

#[test]
fn extract_of_the_low_bits_of_a_sum_or_a_product() {
    for o in [Op::Add, Op::Mul] {
        for inv in [false, true] {
            rule(
                "BV_EXTRACT_ADD_MUL",
                move |a, w| {
                    if w < 2 {
                        return None;
                    }
                    let (x, y, z) = (a.var("x", w + 1), a.var("y", w + 1), a.var("z", w + 1));
                    // A chain of sums, products and complements.
                    let p = bin(a, o, x, y);
                    let n = not(a, z);
                    let c = bin(a, Op::Add, p, n);
                    let c = if inv { not(a, c) } else { c };
                    Some(extract(a, c, 0, w))
                },
                move |a, t| {
                    let leaf = |a: &Arena, t| is(a, t, Op::Extract, &[&var]);
                    let inner = |a: &Arena, t| is(a, t, o, &[&leaf, &leaf]);
                    let negated = |a: &Arena, t| is(a, t, Op::Not, &[&leaf]);
                    // The operands of a sum are in the order of their numbers.
                    let sum = |a: &Arena, t| {
                        is(a, t, Op::Add, &[&inner, &negated])
                            || is(a, t, Op::Add, &[&negated, &inner])
                    };
                    if inv {
                        is(a, t, Op::Not, &[&sum])
                    } else {
                        sum(a, t)
                    }
                },
            );
        }
        rule(
            "a part of a sum or a product above bit 0 stays",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y) = (a.var("x", w + 1), a.var("y", w + 1));
                let p = bin(a, o, x, y);
                Some(extract(a, p, 1, w))
            },
            move |a, t| is(a, t, Op::Extract, &[&|a, t| op(a, t) == o]),
        );
    }
}

// ---- concat -----------------------------------------------------------------------------

#[test]
fn concat_of_values() {
    rule(
        "BV_CONCAT_EVAL",
        |a, w| {
            let (x, y) = (a.small(w, 1), a.small(w + 1, 2));
            Some(bin(a, Op::Concat, x, y))
        },
        |a, t| op(a, t) == Op::Const,
    );
}

#[test]
fn concat_joins_values_that_touch() {
    let value = |a: &Arena, t: TermId| op(a, t) == Op::Const;
    rule(
        "BV_CONCAT_CONST, lower",
        |a, w| {
            let (x, c, d) = (a.var("x", w), a.small(w, 1), a.small(2, 2));
            let t = bin(a, Op::Concat, x, c);
            Some(bin(a, Op::Concat, t, d))
        },
        move |a, t| is(a, t, Op::Concat, &[&var, &value]) && a.width(arg(a, t, 1)) >= 3,
    );
    rule(
        "BV_CONCAT_CONST, upper",
        |a, w| {
            let (x, c, d) = (a.var("x", w), a.small(w, 1), a.small(2, 2));
            let t = bin(a, Op::Concat, d, x);
            Some(bin(a, Op::Concat, c, t))
        },
        move |a, t| is(a, t, Op::Concat, &[&value, &var]) && a.width(arg(a, t, 0)) >= 3,
    );
}

#[test]
fn concat_of_neighbouring_parts() {
    for inv in [false, true] {
        rule(
            "BV_CONCAT_EXTRACT",
            move |a, w| {
                let x = a.var("x", w + 4);
                let (h, l) = (extract(a, x, 2, w + 1), extract(a, x, 0, 2));
                let (h, l) = if inv { (not(a, h), not(a, l)) } else { (h, l) };
                Some(bin(a, Op::Concat, h, l))
            },
            move |a, t| {
                let e = |a: &Arena, t| low(a, t) == 0 && is(a, t, Op::Extract, &[&var]);
                if inv {
                    is(a, t, Op::Not, &[&e])
                } else {
                    e(a, t)
                }
            },
        );
    }
}

#[test]
fn concat_with_an_and_of_a_variable() {
    let part = |a: &Arena, t: TermId| op(a, t) == Op::Concat;
    for inv in [false, true] {
        rule(
            "BV_CONCAT_AND, upper",
            move |a, w| {
                let (x, y, z) = (a.var("x", w), a.var("y", w), a.var("z", w));
                let c = bin(a, Op::And, x, y);
                let c = if inv { not(a, c) } else { c };
                Some(bin(a, Op::Concat, c, z))
            },
            move |a, t| {
                if inv {
                    is(a, t, Op::Not, &[&|a, t| is(a, t, Op::And, &[&part, &part])])
                } else {
                    is(a, t, Op::And, &[&part, &part])
                }
            },
        );
        rule(
            "BV_CONCAT_AND, lower",
            move |a, w| {
                let (x, y, z) = (a.var("x", w), a.var("y", w), a.var("z", w));
                let c = bin(a, Op::And, x, y);
                let c = if inv { not(a, c) } else { c };
                Some(bin(a, Op::Concat, z, c))
            },
            move |a, t| {
                if inv {
                    is(a, t, Op::Not, &[&|a, t| is(a, t, Op::And, &[&part, &part])])
                } else {
                    is(a, t, Op::And, &[&part, &part])
                }
            },
        );
    }
    // An and of two terms that are no value or variable stays inside.
    rule(
        "BV_CONCAT_AND, operands that are no value or variable",
        |a, w| {
            let (x, y, z) = (a.var("x", w), a.var("y", w), a.var("z", w));
            let (p, q) = (bin(a, Op::Add, x, y), bin(a, Op::Xor, x, z));
            let c = bin(a, Op::And, p, q);
            Some(bin(a, Op::Concat, c, z))
        },
        |a, t| is(a, t, Op::Concat, &[&|a, t| op(a, t) == Op::And, &any]),
    );
}

#[test]
fn concat_of_two_complements() {
    rule(
        "NORM_BV_CONCAT_BV_NOT",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (p, q) = (not(a, x), not(a, y));
            Some(bin(a, Op::Concat, p, q))
        },
        |a, t| {
            is(
                a,
                t,
                Op::Not,
                &[&|a, t| is(a, t, Op::Concat, &[&var, &var])],
            )
        },
    );
}

// ---- and --------------------------------------------------------------------------------

fn or(a: &mut Arena, x: TermId, y: TermId) -> TermId {
    let (p, q) = (not(a, x), not(a, y));
    let t = bin(a, Op::And, p, q);
    not(a, t)
}

fn zero_of(a: &Arena, t: TermId) -> bool {
    a.value(t).is_some_and(|v| v.is_zero())
}

fn negated(a: &Arena, t: TermId) -> bool {
    op(a, t) == Op::Not
}

fn vars3(a: &mut Arena, w: u32) -> (TermId, TermId, TermId) {
    (a.var("x", w), a.var("y", w), a.var("z", w))
}

#[test]
fn and_of_values_and_bounds() {
    rule(
        "BV_AND_EVAL",
        |a, w| {
            let (c, d) = (a.small(w, 1), a.small(w, 3));
            Some(bin(a, Op::And, c, d))
        },
        value,
    );
    rule(
        "BV_AND_SPECIAL_CONST, zero",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::And, z, x))
        },
        zero_of,
    );
    rule(
        "BV_AND_SPECIAL_CONST, ones",
        |a, w| {
            let (x, o) = (a.var("x", w), a.small(w, u64::MAX));
            Some(bin(a, Op::And, o, x))
        },
        var,
    );
    rule(
        "BV_AND_CONST",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 1), a.small(w, 1));
            let t = bin(a, Op::And, d, x);
            Some(bin(a, Op::And, c, t))
        },
        |a, t| is(a, t, Op::And, &[&value, &var]),
    );
}

#[test]
fn and_of_the_same_terms() {
    rule(
        "BV_AND_IDEM1",
        |a, w| {
            let x = a.var("x", w);
            Some(bin(a, Op::And, x, x))
        },
        var,
    );
    rule(
        "BV_AND_IDEM2",
        |a, w| {
            let (x, y, z) = vars3(a, w);
            let (p, q) = (bin(a, Op::And, x, y), bin(a, Op::And, x, z));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| is2(a, t, Op::And, &|a, t| op(a, t) == Op::And, &var),
    );
    rule(
        "BV_AND_IDEM3",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let p = bin(a, Op::And, x, y);
            Some(bin(a, Op::And, x, p))
        },
        |a, t| is(a, t, Op::And, &[&var, &var]),
    );
}

#[test]
fn and_of_a_term_and_its_complement() {
    rule(
        "BV_AND_CONTRA1",
        |a, w| {
            let x = a.var("x", w);
            let n = not(a, x);
            Some(bin(a, Op::And, x, n))
        },
        zero_of,
    );
    rule(
        "BV_AND_CONTRA2",
        |a, w| {
            let (x, y, z) = vars3(a, w);
            let n = not(a, x);
            let (p, q) = (bin(a, Op::And, x, y), bin(a, Op::And, n, z));
            Some(bin(a, Op::And, p, q))
        },
        zero_of,
    );
    rule(
        "BV_AND_CONTRA3",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let n = not(a, x);
            let q = bin(a, Op::And, n, y);
            Some(bin(a, Op::And, x, q))
        },
        zero_of,
    );
}

#[test]
fn and_of_ands_with_a_common_part() {
    rule(
        "BV_AND_RESOL1",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let ny = not(a, y);
            let (p, q) = (bin(a, Op::And, x, y), bin(a, Op::And, x, ny));
            let (p, q) = (not(a, p), not(a, q));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| is(a, t, Op::Not, &[&var]),
    );
    rule(
        "BV_AND_SUBSUM1",
        |a, w| {
            let (x, y, z) = vars3(a, w);
            let p = bin(a, Op::And, x, y);
            let q = or(a, x, z);
            Some(bin(a, Op::And, p, q))
        },
        |a, t| is(a, t, Op::And, &[&var, &var]),
    );
    rule(
        "BV_AND_SUBSUM2",
        |a, w| {
            let (x, z) = (a.var("x", w), a.var("z", w));
            let q = or(a, x, z);
            Some(bin(a, Op::And, x, q))
        },
        var,
    );
    rule(
        "BV_AND_NOT_AND1",
        |a, w| {
            let (x, y, z) = vars3(a, w);
            let (p, q) = (bin(a, Op::And, x, y), bin(a, Op::And, x, z));
            let q = not(a, q);
            Some(bin(a, Op::And, p, q))
        },
        |a, t| {
            is2(
                a,
                t,
                Op::And,
                &|a, t| is(a, t, Op::And, &[&var, &var]),
                &|a, t| is(a, t, Op::Not, &[&var]),
            )
        },
    );
    rule(
        "BV_AND_NOT_AND2",
        |a, w| {
            let (x, z) = (a.var("x", w), a.var("z", w));
            let q = bin(a, Op::And, x, z);
            let q = not(a, q);
            Some(bin(a, Op::And, x, q))
        },
        |a, t| is2(a, t, Op::And, &var, &|a, t| is(a, t, Op::Not, &[&var])),
    );
}

#[test]
fn and_of_concatenations_with_values_at_the_ends() {
    let zero = |a: &mut Arena, w| a.small(w, 0);
    let ones = |a: &mut Arena, w| a.small(w, u64::MAX);
    rule(
        "BV_AND_CONCAT, zero over zero",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), zero(a, w), zero(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            Some(bin(a, Op::And, p, q))
        },
        zero_of,
    );
    rule(
        "BV_AND_CONCAT, zero over ones",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), zero(a, w), ones(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| is(a, t, Op::Concat, &[&value, &var]),
    );
    rule(
        "BV_AND_CONCAT, ones over ones",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), ones(a, w), ones(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| is(a, t, Op::Concat, &[&var, &var]),
    );
    // The same complemented.
    rule(
        "BV_AND_CONCAT, complemented, ones over ones",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), ones(a, w), ones(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            let (p, q) = (not(a, p), not(a, q));
            Some(bin(a, Op::And, p, q))
        },
        zero_of,
    );
    rule(
        "BV_AND_CONCAT, complemented, ones over zero",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), ones(a, w), zero(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            let (p, q) = (not(a, p), not(a, q));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| {
            is(
                a,
                t,
                Op::Not,
                &[&|a, t| is(a, t, Op::Concat, &[&value, &var])],
            )
        },
    );
    rule(
        "BV_AND_CONCAT, complemented, zero over zero",
        |a, w| {
            let (x, y, c, d) = (a.var("x", w), a.var("y", w), zero(a, w), zero(a, w));
            let (p, q) = (bin(a, Op::Concat, c, x), bin(a, Op::Concat, y, d));
            let (p, q) = (not(a, p), not(a, q));
            Some(bin(a, Op::And, p, q))
        },
        |a, t| {
            is(
                a,
                t,
                Op::Not,
                &[&|a, t| is(a, t, Op::Concat, &[&var, &var])],
            )
        },
    );
}

#[test]
fn and_with_an_exclusive_or_of_the_same_term() {
    let not_var = |a: &Arena, t| is(a, t, Op::Not, &[&var]);
    for (inv, name) in [(false, "BV_AND_XOR"), (true, "BV_AND_XNOR")] {
        for neg in [false, true] {
            rule(
                name,
                move |a, w| {
                    let (x, y) = (a.var("x", w), a.var("y", w));
                    let e = bin(a, Op::Xor, x, y);
                    let e = if inv { not(a, e) } else { e };
                    // The other operand is x, or its complement.
                    let p = if neg { not(a, x) } else { x };
                    Some(bin(a, Op::And, p, e))
                },
                // a & (a ^ b) = a & ~b, ~a & (a ^ b) = ~a & b, and with ~(a ^ b) the other way.
                move |a, t| {
                    let keep = |a: &Arena, t| if neg { not_var(a, t) } else { var(a, t) };
                    let other = |a: &Arena, t: TermId| {
                        if neg == inv { not_var(a, t) } else { var(a, t) }
                    };
                    is2(a, t, Op::And, &keep, &other)
                },
            );
        }
    }
}

#[test]
fn and_of_two_orders_with_the_operands_swapped() {
    for o in [Op::Ult, Op::Slt] {
        rule(
            "AND_BV_LT_FALSE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y) = (a.var("x", w), a.var("y", w));
                let (p, q) = (bin(a, o, x, y), bin(a, o, y, x));
                Some(bin(a, Op::And, p, q))
            },
            zero_of,
        );
        rule(
            "AND_BV_LT",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y) = (a.var("x", w), a.var("y", w));
                let (p, q) = (bin(a, o, x, y), bin(a, o, y, x));
                let (p, q) = (not(a, p), not(a, q));
                Some(bin(a, Op::And, p, q))
            },
            |a, t| is2(a, t, Op::Eq, &var, &var),
        );
    }
}

#[test]
fn not_and_exclusive_or() {
    rule(
        "BV_NOT_BV_NOT",
        |a, w| {
            let x = a.var("x", w);
            let n = not(a, x);
            Some(not(a, n))
        },
        var,
    );
    rule(
        "BV_NOT_BV_NEG",
        |a, w| {
            // ~(1 + ~x) = x - 1
            let (x, one) = (a.var("x", w), a.small(w, 1));
            let n = not(a, x);
            let neg = bin(a, Op::Add, one, n);
            Some(not(a, neg))
        },
        |a, t| {
            // For w = 1 it is the exclusive or of x and 1.
            is2(a, t, Op::Add, &var, &value)
                || is2(a, t, Op::Xor, &var, &value)
                || op(a, t) == Op::Not
        },
    );
    rule(
        "BV_XOR_SAME",
        |a, w| {
            let x = a.var("x", w);
            Some(bin(a, Op::Xor, x, x))
        },
        zero_of,
    );
    rule(
        "BV_XOR_SPECIAL_CONST, zero",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::Xor, z, x))
        },
        var,
    );
    rule(
        "BV_XOR_SPECIAL_CONST, ones",
        |a, w| {
            let (x, o) = (a.var("x", w), a.small(w, u64::MAX));
            Some(bin(a, Op::Xor, o, x))
        },
        |a, t| is(a, t, Op::Not, &[&var]),
    );
    rule(
        "BV_XOR_NOT",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let n = not(a, x);
            Some(bin(a, Op::Xor, n, y))
        },
        |a, t| is(a, t, Op::Not, &[&|a, t| is2(a, t, Op::Xor, &var, &var)]),
    );
    rule(
        "BV_XOR_NOT, two complements",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (p, q) = (not(a, x), not(a, y));
            Some(bin(a, Op::Xor, p, q))
        },
        |a, t| is2(a, t, Op::Xor, &var, &var),
    );
    rule(
        "BV_OR_ELIM",
        |a, w| {
            let (x, y) = (a.var("x", w), a.var("y", w));
            Some(a.intern(Op::Or, w, [x.0, y.0, 0]))
        },
        |a, t| {
            is(
                a,
                t,
                Op::Not,
                &[&|a, t| is2(a, t, Op::And, &negated, &negated)],
            )
        },
    );
}

// ---- equality ---------------------------------------------------------------------------

fn eq_of(a: &mut Arena, x: TermId, y: TermId) -> TermId {
    a.intern(Op::Eq, 1, [x.0, y.0, 0])
}

fn ite(a: &mut Arena, c: TermId, x: TermId, y: TermId) -> TermId {
    let w = a.width(x);
    a.intern(Op::Ite, w, [c.0, x.0, y.0])
}

fn add(a: &mut Arena, x: TermId, y: TermId) -> TermId {
    bin(a, Op::Add, x, y)
}

/// The or of two terms, as the rewriter writes it: the complement of an and.
fn is_or(a: &Arena, t: TermId) -> bool {
    is(a, t, Op::Not, &[&|a, t| op(a, t) == Op::And])
}

fn eq_value_var(a: &Arena, t: TermId) -> bool {
    is2(a, t, Op::Eq, &value, &var)
}

#[test]
fn equality_of_values_and_the_same_term() {
    rule(
        "EQUAL_EVAL",
        |a, w| {
            let (c, d) = (a.small(w, 1), a.small(w, 1));
            Some(eq_of(a, c, d))
        },
        |a, t| a.value(t).is_some_and(|v| v.is_one()),
    );
    rule(
        "EQUAL_TRUE",
        |a, w| {
            let x = a.var("x", w);
            Some(eq_of(a, x, x))
        },
        |a, t| a.value(t).is_some_and(|v| v.is_one()),
    );
    // A truth value against a value.
    rule(
        "EQUAL_SPECIAL_CONST, truth value",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, one) = (a.var("x", 1), a.small(1, 1));
            Some(eq_of(a, one, x))
        },
        var,
    );
}

#[test]
fn equality_of_a_value_with_a_special_value_and_an_and_or_an_xor() {
    rule(
        "EQUAL_SPECIAL_CONST, 0 and an exclusive or",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            let _ = z;
            let (e, c) = (bin(a, Op::Xor, x, y), a.small(w, 0));
            Some(eq_of(a, c, e))
        },
        |a, t| is2(a, t, Op::Eq, &var, &var),
    );
    rule(
        "EQUAL_SPECIAL_CONST, 0 and the complement of an and",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (e, c) = (bin(a, Op::And, x, y), a.small(w, 0));
            let e = not(a, e);
            Some(eq_of(a, c, e))
        },
        |a, t| is2(a, t, Op::And, &eq_value_var, &eq_value_var),
    );
    rule(
        "EQUAL_SPECIAL_CONST, all ones and an and",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (e, c) = (bin(a, Op::And, x, y), a.small(w, u64::MAX));
            Some(eq_of(a, c, e))
        },
        |a, t| is2(a, t, Op::And, &eq_value_var, &eq_value_var),
    );
    rule(
        "EQUAL_SPECIAL_CONST, all ones and the complement of an exclusive or",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (e, c) = (bin(a, Op::Xor, x, y), a.small(w, u64::MAX));
            let e = not(a, e);
            Some(eq_of(a, c, e))
        },
        |a, t| is2(a, t, Op::Eq, &var, &var),
    );
}

#[test]
fn equality_of_a_value_with_an_and_or_an_or_by_runs_of_bits() {
    rule(
        "EQUAL_CONST, and",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (e, c) = (bin(a, Op::And, x, y), a.small(w, 1));
            Some(eq_of(a, c, e))
        },
        |a, t| op(a, t) == Op::And,
    );
    rule(
        "EQUAL_CONST, or",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (e, c) = (or(a, x, y), a.small(w, 1));
            Some(eq_of(a, c, e))
        },
        |a, t| op(a, t) == Op::And,
    );
}

#[test]
fn equality_of_terms_that_differ_by_their_form() {
    rule(
        "EQUAL_FALSE, a term and its complement",
        |a, w| {
            let x = a.var("x", w);
            let n = not(a, x);
            Some(eq_of(a, x, n))
        },
        zero_of,
    );
    for (name, make) in [
        (
            "EQUAL_FALSE, a sum with a value and the term",
            (|a: &mut Arena, w: u32| {
                let (x, c) = (a.var("x", w), a.small(w, 1));
                let s = add(a, c, x);
                eq_of(a, x, s)
            }) as fn(&mut Arena, u32) -> TermId,
        ),
        (
            "EQUAL_FALSE, the complement of a sum with a value and the complement of the term",
            |a, w| {
                let (x, c) = (a.var("x", w), a.small(w, 1));
                let s = add(a, c, x);
                let (p, q) = (not(a, s), not(a, x));
                eq_of(a, p, q)
            },
        ),
        (
            "EQUAL_FALSE, two sums of a term with different values",
            |a, w| {
                let x = a.var("x", w);
                let (c, d) = (a.small(w, 1), a.small(w, if w == 1 { 0 } else { 2 }));
                let (p, q) = (add(a, c, x), add(a, d, x));
                eq_of(a, p, q)
            },
        ),
    ] {
        rule(name, move |a, w| Some(make(a, w)), zero_of);
    }
}

#[test]
fn equality_of_two_ites_with_a_common_condition_and_branch() {
    rule(
        "EQUAL_ITE",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
            let (p, q) = (ite(a, c, x, y), ite(a, c, x, z));
            Some(eq_of(a, p, q))
        },
        is_or,
    );
    rule(
        "EQUAL_ITE, complements",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
            let (p, q) = (ite(a, c, x, y), ite(a, c, z, y));
            let (p, q) = (not(a, p), not(a, q));
            Some(eq_of(a, p, q))
        },
        is_or,
    );
}

#[test]
fn equality_of_complements_and_sums() {
    rule(
        "EQUAL_INV",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (p, q) = (not(a, x), not(a, y));
            Some(eq_of(a, p, q))
        },
        |a, t| is2(a, t, Op::Eq, &var, &var),
    );
    rule(
        "EQUAL_CONST_BV_ADD",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 2), a.small(w, 1));
            let s = add(a, d, x);
            Some(eq_of(a, c, s))
        },
        eq_value_var,
    );
    rule(
        "EQUAL_CONST_BV_MUL",
        |a, w| {
            if w < 3 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 3), a.small(w, 5));
            let m = bin(a, Op::Mul, d, x);
            Some(eq_of(a, c, m))
        },
        eq_value_var,
    );
    rule(
        "EQUAL_CONST_BV_NOT",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 1));
            let n = not(a, x);
            Some(eq_of(a, c, n))
        },
        eq_value_var,
    );
}

#[test]
fn equality_of_sums_products_and_concatenations() {
    rule(
        "EQUAL_BV_ADD",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let s = add(a, x, y);
            Some(eq_of(a, s, x))
        },
        |a, t| is2(a, t, Op::Eq, &var, &value),
    );
    rule(
        "EQUAL_BV_ADD_ADD",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            let (p, q) = (add(a, x, y), add(a, x, z));
            Some(eq_of(a, p, q))
        },
        |a, t| is2(a, t, Op::Eq, &var, &var),
    );
    rule(
        "EQUAL_BV_SUB",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            // x - y = z is x = y + z, with the difference as x + (1 + ~y).
            let (one, ny) = (a.small(w, 1), not(a, y));
            let neg = add(a, one, ny);
            let d = add(a, x, neg);
            Some(eq_of(a, d, z))
        },
        |a, t| is2(a, t, Op::Eq, &var, &|a, t| is2(a, t, Op::Add, &var, &var)),
    );
    rule(
        "EQUAL_BV_MUL_UDIV_ZERO",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (d, z) = (bin(a, Op::Udiv, x, y), a.small(w, 0));
            let m = bin(a, Op::Mul, d, y);
            Some(eq_of(a, m, z))
        },
        is_or,
    );
    rule(
        "EQUAL_BV_UDIV1",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (t, z, o) = (a.var("t", w), a.small(w, 0), a.small(w, u64::MAX));
            let d = bin(a, Op::Udiv, o, t);
            Some(eq_of(a, z, d))
        },
        zero_of,
    );
    // Concatenations are not split.
    rule(
        "EQUAL_BV_CONCAT is disabled",
        |a, w| {
            let (x, y, z, u) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("u", w));
            let (p, q) = (bin(a, Op::Concat, x, y), bin(a, Op::Concat, z, u));
            Some(eq_of(a, p, q))
        },
        |a, t| {
            is2(a, t, Op::Eq, &|a, t| op(a, t) == Op::Concat, &|a, t| {
                op(a, t) == Op::Concat
            })
        },
    );
}

#[test]
fn equality_of_a_term_and_an_ite_with_the_term_as_a_branch() {
    rule(
        "EQUAL_ITE_SAME, then",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, x, y) = (a.var("c", 1), a.var("x", w), a.var("y", w));
            let i = ite(a, c, x, y);
            Some(eq_of(a, x, i))
        },
        is_or,
    );
    rule(
        "EQUAL_ITE_SAME, else",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, x, y) = (a.var("c", 1), a.var("x", w), a.var("y", w));
            let i = ite(a, c, y, x);
            Some(eq_of(a, x, i))
        },
        is_or,
    );
    for then in [false, true] {
        rule(
            "EQUAL_ITE_INVERTED",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y) = (a.var("c", 1), a.var("x", w), a.var("y", w));
                let i = if then {
                    ite(a, c, x, y)
                } else {
                    ite(a, c, y, x)
                };
                let n = not(a, i);
                Some(eq_of(a, x, n))
            },
            |a, t| op(a, t) == Op::And,
        );
    }
    rule(
        "EQUAL_ITE_SAME, values, then",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, v, u) = (a.var("c", 1), a.small(w, 1), a.small(w, 2));
            let i = ite(a, c, v, u);
            Some(eq_of(a, v, i))
        },
        var,
    );
    rule(
        "EQUAL_ITE_SAME, values, else",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (c, v, u) = (a.var("c", 1), a.small(w, 1), a.small(w, 2));
            let i = ite(a, c, u, v);
            Some(eq_of(a, v, i))
        },
        |a, t| is(a, t, Op::Not, &[&var]),
    );
}

// ---- unsigned and signed order ----------------------------------------------------------

fn not_eq(a: &Arena, t: TermId) -> bool {
    is(a, t, Op::Not, &[&|a, t| op(a, t) == Op::Eq])
}

fn false_value(a: &Arena, t: TermId) -> bool {
    zero_of(a, t)
}

#[test]
fn unsigned_order_with_a_bound() {
    let lt = |a: &mut Arena, x, y| bin(a, Op::Ult, x, y);
    rule(
        "BV_ULT_EVAL",
        move |a, w| {
            let (c, d) = (a.small(w, 0), a.small(w, 1));
            Some(lt(a, c, d))
        },
        |a, t| a.value(t).is_some_and(|v| v.is_one()),
    );
    rule(
        "BV_ULT_SPECIAL_CONST, 0 below a term",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 0));
            Some(lt(a, c, x))
        },
        not_eq,
    );
    rule(
        "BV_ULT_SPECIAL_CONST, all ones below a term",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, u64::MAX));
            Some(lt(a, c, x))
        },
        false_value,
    );
    rule(
        "BV_ULT_SPECIAL_CONST, a term below 0",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 0));
            Some(lt(a, x, c))
        },
        false_value,
    );
    rule(
        "BV_ULT_SPECIAL_CONST, a term below 1",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 1));
            Some(lt(a, x, c))
        },
        |a, t| is2(a, t, Op::Eq, &var, &value),
    );
    rule(
        "BV_ULT_SPECIAL_CONST, a term below all ones",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, u64::MAX));
            Some(lt(a, x, c))
        },
        not_eq,
    );
    rule(
        "BV_ULT_SAME",
        move |a, w| {
            let x = a.var("x", w);
            Some(lt(a, x, x))
        },
        false_value,
    );
    rule(
        "BV_ULT_BV1",
        move |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(lt(a, x, y))
        },
        |a, t| is2(a, t, Op::And, &|a, t| is(a, t, Op::Not, &[&var]), &var),
    );
}

#[test]
fn unsigned_order_of_ites_and_concatenations() {
    for inv in [false, true] {
        rule(
            "BV_ULT_ITE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
                let (p, q) = (ite(a, c, x, y), ite(a, c, z, y));
                let (p, q) = if inv { (not(a, p), not(a, q)) } else { (p, q) };
                Some(bin(a, Op::Ult, p, q))
            },
            // The equal branches give false: the result is the condition and one order.
            |a, t| op(a, t) == Op::And,
        );
    }
    rule(
        "BV_ULT_CONCAT, equal upper parts",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            let (p, q) = (bin(a, Op::Concat, x, y), bin(a, Op::Concat, x, z));
            Some(bin(a, Op::Ult, p, q))
        },
        |a, t| is(a, t, Op::Ult, &[&var, &var]),
    );
    rule(
        "BV_ULT_CONCAT, equal lower parts",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            let (p, q) = (bin(a, Op::Concat, y, x), bin(a, Op::Concat, z, x));
            Some(bin(a, Op::Ult, p, q))
        },
        |a, t| is(a, t, Op::Ult, &[&var, &var]),
    );
}

#[test]
fn signed_order() {
    let lt = |a: &mut Arena, x, y| bin(a, Op::Slt, x, y);
    // The smallest and largest signed value of the width.
    let min = |a: &mut Arena, w: u32| a.small(w, 1 << (w - 1));
    let max = |a: &mut Arena, w: u32| a.small(w, (1 << (w - 1)) - 1);
    rule(
        "BV_SLT_SPECIAL_CONST, the largest below a term",
        move |a, w| {
            let (x, c) = (a.var("x", w), max(a, w));
            Some(lt(a, c, x))
        },
        false_value,
    );
    rule(
        "BV_SLT_SPECIAL_CONST, the smallest below a term",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), min(a, w));
            Some(lt(a, c, x))
        },
        not_eq,
    );
    rule(
        "BV_SLT_SPECIAL_CONST, a term below the largest",
        move |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), max(a, w));
            Some(lt(a, x, c))
        },
        not_eq,
    );
    rule(
        "BV_SLT_SPECIAL_CONST, a term below the smallest",
        move |a, w| {
            let (x, c) = (a.var("x", w), min(a, w));
            Some(lt(a, x, c))
        },
        false_value,
    );
}

#[test]
fn signed_order_of_equal_parts_and_ites() {
    let lt = |a: &mut Arena, x, y| bin(a, Op::Slt, x, y);
    rule(
        "BV_SLT_SAME",
        move |a, w| {
            let x = a.var("x", w);
            Some(lt(a, x, x))
        },
        false_value,
    );
    rule(
        "BV_SLT_BV1",
        move |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(lt(a, x, y))
        },
        |a, t| is2(a, t, Op::And, &var, &|a, t| is(a, t, Op::Not, &[&var])),
    );
    for inv in [false, true] {
        rule(
            "BV_SLT_ITE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
                let (p, q) = (ite(a, c, x, y), ite(a, c, z, y));
                let (p, q) = if inv { (not(a, p), not(a, q)) } else { (p, q) };
                Some(bin(a, Op::Slt, p, q))
            },
            |a, t| op(a, t) == Op::And,
        );
    }
    rule(
        "BV_SLT_CONCAT",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, z) = vars3(a, w);
            let (p, q) = (bin(a, Op::Concat, y, x), bin(a, Op::Concat, z, x));
            Some(bin(a, Op::Slt, p, q))
        },
        |a, t| is(a, t, Op::Slt, &[&var, &var]),
    );
    rule(
        "BV_SLT_BV_UDIV1",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (t, z, c) = (a.var("t", w), a.small(w, 0), a.small(w, 1));
            let d = bin(a, Op::Udiv, c, t);
            Some(bin(a, Op::Slt, z, d))
        },
        |a, t| op(a, t) == Op::And,
    );
    for o in [Op::Ule, Op::Sle] {
        rule(
            "BV_ULE_ELIM, BV_SLE_ELIM",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y) = (a.var("x", w), a.var("y", w));
                Some(a.intern(o, 1, [x.0, y.0, 0]))
            },
            |a, t| {
                is(
                    a,
                    t,
                    Op::Not,
                    &[&|a, t| matches!(op(a, t), Op::Ult | Op::Slt)],
                )
            },
        );
    }
}

// ---- ite --------------------------------------------------------------------------------

fn ite_of(a: &Arena, t: TermId) -> bool {
    op(a, t) == Op::Ite
}

fn not_var(a: &Arena, t: TermId) -> bool {
    is(a, t, Op::Not, &[&var])
}

#[test]
fn ite_with_a_value_or_the_same_branches() {
    for (name, cond, want) in [("ITE_EVAL, true", 1, 0), ("ITE_EVAL, false", 0, 1)] {
        rule(
            name,
            move |a, w| {
                let (x, y, c) = (a.var("x", w), a.var("y", w), a.small(1, cond));
                Some(ite(a, c, x, y))
            },
            move |a, t| var(a, t) && a.node(t).args[0] == want,
        );
    }
    rule(
        "ITE_SAME",
        |a, w| {
            let (x, c) = (a.var("x", w), a.var("c", 1));
            Some(ite(a, c, x, x))
        },
        var,
    );
    rule(
        "a complemented condition swaps the branches",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y, c) = (a.var("x", w), a.var("y", w), a.var("c", 1));
            let n = not(a, c);
            Some(ite(a, n, x, y))
        },
        // The branches are in the other order: x is the variable 0 and y the variable 1.
        |a, t| is(a, t, Op::Ite, &[&var, &var, &var]) && a.node(arg(a, t, 1)).args[0] == 1,
    );
}

#[test]
fn ite_with_a_branch_that_is_an_ite() {
    let and_cond = |a: &Arena, t: TermId| op(a, t) == Op::And;
    for inv in [false, true] {
        let wrap = move |a: &mut Arena, t: TermId| if inv { not(a, t) } else { t };
        let leaf = move |a: &Arena, t: TermId| if inv { not_var(a, t) } else { var(a, t) };
        rule(
            "ITE_THEN_ITE1",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y, z, c) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("c", 1));
                let i = ite(a, c, x, y);
                let i = wrap(a, i);
                Some(ite(a, c, i, z))
            },
            move |a, t| is(a, t, Op::Ite, &[&var, &leaf, &var]),
        );
        rule(
            "ITE_ELSE_ITE1",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y, z, c) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("c", 1));
                let i = ite(a, c, x, y);
                let i = wrap(a, i);
                Some(ite(a, c, z, i))
            },
            move |a, t| is(a, t, Op::Ite, &[&var, &var, &leaf]),
        );
        // A branch of the inner ite is the outer branch, or the complement of it.
        for (name, inner_then, outer_then) in [
            ("ITE_THEN_ITE2", true, true),
            ("ITE_THEN_ITE3", false, true),
            ("ITE_ELSE_ITE2", true, false),
            ("ITE_ELSE_ITE3", false, false),
        ] {
            rule(
                name,
                move |a, w| {
                    if w < 2 {
                        return None;
                    }
                    let (x, y, d, c) = (a.var("x", w), a.var("y", w), a.var("d", 1), a.var("c", 1));
                    // The inner ite has x in one branch (or its complement when `inv`), y in the
                    // other.
                    let xx = if inv { not(a, x) } else { x };
                    let i = if inner_then {
                        ite(a, d, xx, y)
                    } else {
                        ite(a, d, y, xx)
                    };
                    let i = wrap(a, i);
                    Some(if outer_then {
                        ite(a, c, i, x)
                    } else {
                        ite(a, c, x, i)
                    })
                },
                move |a, t| is(a, t, Op::Ite, &[&and_cond, &leaf, &var]),
            );
        }
    }
}

#[test]
fn ite_of_truth_values() {
    rule(
        "ITE_BOOL",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y, c) = (a.var("x", 1), a.var("y", 1), a.var("c", 1));
            Some(ite(a, c, x, y))
        },
        |a, t| is2(a, t, Op::And, &is_or, &is_or),
    );
}

#[test]
fn ite_of_concatenations_and_operators_with_a_common_part() {
    for (name, common_upper, inv) in [
        ("ITE_BV_CONCAT, upper", true, false),
        ("ITE_BV_CONCAT, lower", false, false),
        ("ITE_BV_CONCAT, complemented", true, true),
    ] {
        rule(
            name,
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y, z, c) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("c", 1));
                // With complements, the common part of the second is the complement of the first.
                let nx = if inv { not(a, x) } else { x };
                let (p, q) = if common_upper {
                    (bin(a, Op::Concat, x, y), bin(a, Op::Concat, nx, z))
                } else {
                    (bin(a, Op::Concat, y, x), bin(a, Op::Concat, z, nx))
                };
                let p = if inv { not(a, p) } else { p };
                Some(ite(a, c, p, q))
            },
            move |a, t| {
                op(a, t) == Op::Concat
                    && (0..2).any(|i| ite_of(a, arg(a, t, i)))
                    && (0..2).any(|i| {
                        let u = arg(a, t, i);
                        var(a, u) || not_var(a, u)
                    })
            },
        );
    }
    for o in [Op::Add, Op::And, Op::Mul, Op::Udiv, Op::Urem] {
        let commutes = !matches!(o, Op::Udiv | Op::Urem);
        // The common operand is the first, or the second.
        for first in [true, false] {
            rule(
                "ITE_BV_OP",
                move |a, w| {
                    if w < 2 {
                        return None;
                    }
                    let (x, y, z, c) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("c", 1));
                    let (p, q) = if first {
                        (bin(a, o, x, y), bin(a, o, x, z))
                    } else {
                        (bin(a, o, y, x), bin(a, o, z, x))
                    };
                    Some(ite(a, c, p, q))
                },
                move |a, t| is2(a, t, o, &var, &ite_of),
            );
        }
        if commutes {
            // The operands of a commutative operator are in the order of their numbers, so the
            // common operand is the second of one and the first of the other.
            rule(
                "ITE_BV_OP, crossed",
                move |a, w| {
                    if w < 2 {
                        return None;
                    }
                    let (x, y, z, c) = (a.var("x", w), a.var("y", w), a.var("z", w), a.var("c", 1));
                    let (p, q) = (bin(a, o, y, z), bin(a, o, x, y));
                    Some(ite(a, c, p, q))
                },
                move |a, t| is2(a, t, o, &var, &ite_of),
            );
        }
    }
}

// ---- sum and product --------------------------------------------------------------------

fn mul(a: &mut Arena, x: TermId, y: TermId) -> TermId {
    bin(a, Op::Mul, x, y)
}

/// The negation as the rewriter writes it: `1 + ~x`.
fn neg(a: &mut Arena, x: TermId) -> TermId {
    let (one, n) = (a.small(a.width(x), 1), not(a, x));
    add(a, one, n)
}

fn shifted_left_by_one(a: &Arena, t: TermId) -> bool {
    is(a, t, Op::Concat, &[&|a, t| op(a, t) == Op::Extract, &value])
}

#[test]
fn sum_of_values_and_equal_terms() {
    rule(
        "BV_ADD_EVAL",
        |a, w| {
            let (c, d) = (a.small(w, 1), a.small(w, 1));
            Some(add(a, c, d))
        },
        value,
    );
    rule(
        "BV_ADD_SPECIAL_CONST",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(add(a, z, x))
        },
        var,
    );
    rule(
        "BV_ADD_CONST",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 1), a.small(w, 1));
            let s = add(a, d, x);
            Some(add(a, c, s))
        },
        |a, t| is(a, t, Op::Add, &[&value, &var]),
    );
    rule(
        "BV_ADD_BV1",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(add(a, x, y))
        },
        |a, t| is2(a, t, Op::Xor, &var, &var),
    );
    rule(
        "BV_ADD_SAME",
        |a, w| {
            if w < 2 {
                return None;
            }
            let x = a.var("x", w);
            Some(add(a, x, x))
        },
        shifted_left_by_one,
    );
    rule(
        "BV_ADD_NOT",
        |a, w| {
            if w < 2 {
                return None;
            }
            let x = a.var("x", w);
            let n = not(a, x);
            Some(add(a, x, n))
        },
        |a, t| a.value(t).is_some_and(|v| v.is_ones()),
    );
    for swap in [false, true] {
        rule(
            "BV_ADD_NEG",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let x = a.var("x", w);
                let n = neg(a, x);
                Some(if swap { add(a, n, x) } else { add(a, x, n) })
            },
            zero_of,
        );
    }
}

#[test]
fn sum_with_a_negated_product_a_quotient_or_an_ite() {
    rule(
        "BV_ADD_UREM",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let q = bin(a, Op::Udiv, x, y);
            let m = mul(a, q, y);
            let n = neg(a, m);
            Some(add(a, x, n))
        },
        |a, t| is(a, t, Op::Urem, &[&var, &var]),
    );
    for inv in [false, true] {
        rule(
            "BV_ADD_ITE1",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
                let (p, q) = (ite(a, c, x, y), ite(a, c, x, z));
                let (p, q) = if inv { (not(a, p), not(a, q)) } else { (p, q) };
                Some(add(a, p, q))
            },
            |a, t| is(a, t, Op::Ite, &[&var, &any, &any]),
        );
    }
    for zero_then in [true, false] {
        rule(
            "BV_ADD_ITE2",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.small(w, 0));
                let i = if zero_then {
                    ite(a, c, z, y)
                } else {
                    ite(a, c, y, z)
                };
                Some(add(a, x, i))
            },
            |a, t| is(a, t, Op::Ite, &[&var, &any, &any]),
        );
    }
    rule(
        "BV_ADD_NEG_MUL",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let m = mul(a, x, y);
            let s = add(a, x, m);
            Some(neg(a, s))
        },
        |a, t| is2(a, t, Op::Mul, &var, &not_var),
    );
}

#[test]
fn product_with_a_special_value() {
    rule(
        "BV_MUL_EVAL",
        |a, w| {
            let (c, d) = (a.small(w, 1), a.small(w, 1));
            Some(mul(a, c, d))
        },
        value,
    );
    rule(
        "BV_MUL_ZERO",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(mul(a, z, x))
        },
        zero_of,
    );
    rule(
        "BV_MUL_ONE",
        |a, w| {
            let (x, o) = (a.var("x", w), a.small(w, 1));
            Some(mul(a, o, x))
        },
        var,
    );
    rule(
        "BV_MUL_ONES",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, o) = (a.var("x", w), a.small(w, u64::MAX));
            Some(mul(a, o, x))
        },
        |a, t| is2(a, t, Op::Add, &value, &|a, t| is(a, t, Op::Not, &[&var])),
    );
    rule(
        "BV_MUL_POW2",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 2));
            Some(mul(a, c, x))
        },
        shifted_left_by_one,
    );
    rule(
        "BV_MUL_POW2, minus a power of two",
        |a, w| {
            if w < 3 {
                return None;
            }
            // -2 is 2^w - 2.
            let (x, c) = (a.var("x", w), a.constant(&Bv::from_u64(w, 2).neg()));
            Some(mul(a, c, x))
        },
        |a, t| is(a, t, Op::Concat, &[&any, &value]),
    );
    rule(
        "BV_MUL_BV1",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(mul(a, x, y))
        },
        |a, t| is2(a, t, Op::And, &var, &var),
    );
}

#[test]
fn product_with_values_sums_shifts_negations_and_ites() {
    rule(
        "BV_MUL_CONST",
        |a, w| {
            if w != 4 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 3), a.small(w, 3));
            let m = mul(a, d, x);
            Some(mul(a, c, m))
        },
        |a, t| is(a, t, Op::Mul, &[&value, &var]),
    );
    rule(
        "BV_MUL_CONST_ADD",
        |a, w| {
            if w < 3 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 3), a.small(w, 1));
            let s = add(a, d, x);
            Some(mul(a, c, s))
        },
        |a, t| {
            is2(a, t, Op::Add, &value, &|a, t| {
                is(a, t, Op::Mul, &[&value, &var])
            })
        },
    );
    rule(
        "BV_MUL_CONST_SHL",
        |a, w| {
            if w < 3 {
                return None;
            }
            let (x, c, d) = (a.var("x", w), a.small(w, 3), a.small(w, 1));
            let s = bin(a, Op::Shl, d, x);
            Some(mul(a, c, s))
        },
        |a, t| is(a, t, Op::Shl, &[&value, &var]),
    );
    rule(
        "BV_MUL_NEG",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let n = neg(a, x);
            Some(mul(a, n, y))
        },
        |a, t| {
            is2(a, t, Op::Add, &value, &|a, t| {
                is(a, t, Op::Not, &[&|a, t| op(a, t) == Op::Mul])
            })
        },
    );
    rule(
        "BV_MUL_NEG, two negations",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, y) = (a.var("x", w), a.var("y", w));
            let (p, q) = (neg(a, x), neg(a, y));
            Some(mul(a, p, q))
        },
        |a, t| is2(a, t, Op::Mul, &var, &var),
    );
    for zero_then in [true, false] {
        rule(
            "BV_MUL_ITE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.small(w, 0));
                let i = if zero_then {
                    ite(a, c, z, y)
                } else {
                    ite(a, c, y, z)
                };
                Some(mul(a, x, i))
            },
            |a, t| is(a, t, Op::Ite, &[&var, &any, &any]),
        );
    }
}

// ---- shifts, quotients and remainders ---------------------------------------------------

fn shift_by_one_to_the_right(a: &Arena, t: TermId) -> bool {
    is(a, t, Op::Concat, &[&value, &|a, t| op(a, t) == Op::Extract])
}

#[test]
fn shifts_by_values_and_of_equal_terms() {
    for o in [Op::Shl, Op::Lshr, Op::Ashr] {
        rule(
            "BV_SHL_EVAL, BV_SHR_EVAL, BV_ASHR_EVAL",
            move |a, w| {
                let (c, d) = (a.small(w, 3), a.small(w, 1));
                Some(bin(a, o, c, d))
            },
            value,
        );
        rule(
            "BV_SHL_SPECIAL_CONST, BV_SHR_SPECIAL_CONST, BV_ASHR_SPECIAL_CONST, 0 shifted",
            move |a, w| {
                let (x, z) = (a.var("x", w), a.small(w, 0));
                Some(bin(a, o, z, x))
            },
            zero_of,
        );
        rule(
            "BV_SHL_SPECIAL_CONST, BV_SHR_SPECIAL_CONST, BV_ASHR_SPECIAL_CONST, shifted by 0",
            move |a, w| {
                let (x, z) = (a.var("x", w), a.small(w, 0));
                Some(bin(a, o, x, z))
            },
            var,
        );
    }
    for (o, name) in [(Op::Shl, "BV_SHL_CONST"), (Op::Lshr, "BV_SHR_CONST")] {
        rule(
            name,
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, c) = (a.var("x", w), a.small(w, 1));
                Some(bin(a, o, x, c))
            },
            move |a, t| {
                if o == Op::Shl {
                    shifted_left_by_one(a, t)
                } else {
                    shift_by_one_to_the_right(a, t)
                }
            },
        );
        rule(
            name,
            move |a, w| {
                let (x, c) = (a.var("x", w), a.small(w, w.into()));
                Some(bin(a, o, x, c))
            },
            zero_of,
        );
    }
    // There is no rule for an arithmetic shift by a value.
    rule(
        "BV_ASHR_CONST is disabled",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 1));
            Some(bin(a, Op::Ashr, x, c))
        },
        |a, t| is(a, t, Op::Ashr, &[&var, &value]),
    );
    rule(
        "BV_SHR_SAME",
        |a, w| {
            let x = a.var("x", w);
            Some(bin(a, Op::Lshr, x, x))
        },
        zero_of,
    );
    for swap in [false, true] {
        rule(
            "BV_SHR_NOT",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let x = a.var("x", w);
                let n = not(a, x);
                Some(if swap {
                    bin(a, Op::Lshr, x, n)
                } else {
                    bin(a, Op::Lshr, n, x)
                })
            },
            |a, t| is(a, t, Op::Lshr, &[&value, &any]),
        );
    }
}

#[test]
fn quotients_and_remainders_with_special_values() {
    rule(
        "BV_UDIV_EVAL",
        |a, w| {
            let (c, d) = (a.small(w, 3), a.small(w, 1));
            Some(bin(a, Op::Udiv, c, d))
        },
        value,
    );
    rule(
        "BV_UDIV_SPECIAL_CONST, 0 divided",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::Udiv, z, x))
        },
        ite_of,
    );
    rule(
        "BV_UDIV_SPECIAL_CONST, division by 0",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::Udiv, x, z))
        },
        |a, t| a.value(t).is_some_and(|v| v.is_ones()),
    );
    rule(
        "BV_UDIV_SPECIAL_CONST, division by 1",
        |a, w| {
            let (x, o) = (a.var("x", w), a.small(w, 1));
            Some(bin(a, Op::Udiv, x, o))
        },
        var,
    );
    rule(
        "BV_UDIV_POW2",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 2));
            Some(bin(a, Op::Udiv, x, c))
        },
        shift_by_one_to_the_right,
    );
    rule(
        "BV_UDIV_BV1",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(bin(a, Op::Udiv, x, y))
        },
        is_or,
    );
    rule(
        "BV_UDIV_SAME",
        |a, w| {
            if w < 2 {
                return None;
            }
            let x = a.var("x", w);
            Some(bin(a, Op::Udiv, x, x))
        },
        ite_of,
    );
    for inv in [false, true] {
        rule(
            "BV_UDIV_ITE",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (c, x, y, z) = (a.var("c", 1), a.var("x", w), a.var("y", w), a.var("z", w));
                let (p, q) = (ite(a, c, x, y), ite(a, c, x, z));
                let (p, q) = if inv { (not(a, p), not(a, q)) } else { (p, q) };
                Some(bin(a, Op::Udiv, p, q))
            },
            ite_of,
        );
    }
}

#[test]
fn remainders_with_special_values() {
    rule(
        "BV_UREM_SPECIAL_CONST, 0 divided",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::Urem, z, x))
        },
        zero_of,
    );
    rule(
        "BV_UREM_SPECIAL_CONST, remainder by 0",
        |a, w| {
            let (x, z) = (a.var("x", w), a.small(w, 0));
            Some(bin(a, Op::Urem, x, z))
        },
        var,
    );
    rule(
        "BV_UREM_SPECIAL_CONST, remainder by 1",
        |a, w| {
            let (x, o) = (a.var("x", w), a.small(w, 1));
            Some(bin(a, Op::Urem, x, o))
        },
        zero_of,
    );
    rule(
        "BV_UREM_SPECIAL_CONST, remainder by a power of two",
        |a, w| {
            if w < 2 {
                return None;
            }
            let (x, c) = (a.var("x", w), a.small(w, 2));
            Some(bin(a, Op::Urem, x, c))
        },
        |a, t| is(a, t, Op::Concat, &[&value, &|a, t| op(a, t) == Op::Extract]),
    );
    rule(
        "BV_UREM_BV1",
        |a, w| {
            if w > 1 {
                return None;
            }
            let (x, y) = (a.var("x", 1), a.var("y", 1));
            Some(bin(a, Op::Urem, x, y))
        },
        |a, t| is2(a, t, Op::And, &var, &not_var),
    );
    rule(
        "BV_UREM_SAME",
        |a, w| {
            let x = a.var("x", w);
            Some(bin(a, Op::Urem, x, x))
        },
        zero_of,
    );
}

#[test]
fn signed_quotients_and_remainders_by_the_unsigned_ones() {
    for o in [Op::Sdiv, Op::Srem, Op::Smod] {
        rule(
            "BV_SDIV_ELIM, BV_SREM_ELIM, BV_SMOD_ELIM",
            move |a, w| {
                if w < 2 {
                    return None;
                }
                let (x, y) = (a.var("x", w), a.var("y", w));
                Some(a.intern(o, w, [x.0, y.0, 0]))
            },
            ite_of,
        );
        // A truth value: the unsigned operation, or the general form for the modulus.
        rule(
            "BV_SDIV_ELIM, BV_SREM_ELIM, BV_SMOD_ELIM on truth values",
            move |a, w| {
                if w > 1 {
                    return None;
                }
                let (x, y) = (a.var("x", 1), a.var("y", 1));
                Some(a.intern(o, 1, [x.0, y.0, 0]))
            },
            |a, t| matches!(op(a, t), Op::And | Op::Not | Op::Var | Op::Xor),
        );
    }
}

/// The values of each term of `a`, for the 16 values of two variables of 2 bits. `v` has those of
/// the terms that are already done.
fn fill(a: &Arena, v: &mut Vec<Vec<Bv>>) {
    for t in (v.len() as u32..a.len() as u32).map(TermId) {
        let n = a.node(t);
        let row = (0..16u64).map(|i| match n.op {
            Op::Var => Bv::from_u64(2, i >> (2 * n.args[0])),
            Op::Const => a.value(t).unwrap(),
            o => {
                let x: Vec<&Bv> = n.children().map(|c| &v[c.0 as usize][i as usize]).collect();
                apply(o, n.width, n.args[1], &x)
            }
        });
        let row = row.collect();
        v.push(row);
    }
}

/// Every operator on every pair of a set of small terms: sums with a value, products, bitwise
/// operators and if-then-else, each also complemented. It finds a rule that fires where its
/// condition must stop it.
#[test]
fn every_operator_on_every_pair_of_small_terms_keeps_its_value() {
    const OPS: [Op; 13] = [
        Op::And,
        Op::Xor,
        Op::Add,
        Op::Mul,
        Op::Udiv,
        Op::Urem,
        Op::Shl,
        Op::Lshr,
        Op::Ashr,
        Op::Concat,
        Op::Eq,
        Op::Ult,
        Op::Slt,
    ];
    let mut a = Arena::default();
    let (x, y) = (a.var("x", 2), a.var("y", 2));
    let k: Vec<TermId> = (0..4).map(|i| a.small(2, i)).collect();
    let c = a.mk_ult(x, y);
    let mut terms = vec![x, y, a.mk_and(x, y), a.mk_mul(x, y), a.mk_udiv(x, y)];
    terms.extend([a.mk_ite(c, x, k[0]), a.mk_ite(c, x, k[2]), a.mk_add(x, y)]);
    for t in terms.clone() {
        terms.extend(k.iter().map(|&k| a.mk_add(k, t)));
    }
    for t in terms.clone() {
        terms.push(a.mk_not(t));
    }
    terms.extend(k);
    terms.sort_unstable();
    terms.dedup();
    assert!(terms.len() > 60, "{} terms", terms.len());
    let mut v = Vec::new();
    for &p in &terms {
        for &q in &terms {
            for o in OPS {
                let w = match o {
                    Op::Eq | Op::Ult | Op::Slt => 1,
                    Op::Concat => 4,
                    _ => 2,
                };
                let r = a.mk(o, w, 0, &[p, q]);
                fill(&a, &mut v);
                let of = |t: TermId| &v[t.0 as usize];
                for (i, got) in of(r).iter().enumerate() {
                    let want = apply(o, w, 0, &[&of(p)[i], &of(q)[i]]);
                    let (m, n) = (a.node(p), a.node(q));
                    assert_eq!(*got, want, "{o:?} of {m:?} and {n:?}, values {i}");
                }
            }
        }
    }
}
