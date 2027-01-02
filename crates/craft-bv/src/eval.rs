//! The meaning of the operators, and the evaluation of terms.

use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The result of an operator on values. `width` is the width of the result and `lo` the lowest
/// bit of an extract.
///
/// # Panics
///
/// For [`Op::Const`] and [`Op::Var`], which have no operands.
#[must_use]
pub fn apply(op: Op, width: u32, lo: u32, x: &[&Bv]) -> Bv {
    match op {
        Op::Not => x[0].not(),
        Op::Neg => x[0].neg(),
        Op::And => x[0].and(x[1]),
        Op::Or => x[0].or(x[1]),
        Op::Xor => x[0].xor(x[1]),
        Op::Add => x[0].add(x[1]),
        Op::Sub => x[0].sub(x[1]),
        Op::Mul => x[0].mul(x[1]),
        Op::Udiv => x[0].udiv(x[1]),
        Op::Urem => x[0].urem(x[1]),
        Op::Sdiv => x[0].sdiv(x[1]),
        Op::Srem => x[0].srem(x[1]),
        Op::Smod => x[0].smod(x[1]),
        Op::Shl => x[0].shl(x[1]),
        Op::Lshr => x[0].lshr(x[1]),
        Op::Ashr => x[0].ashr(x[1]),
        Op::Eq => Bv::bit1(x[0] == x[1]),
        Op::Ult => Bv::bit1(x[0].ult(x[1])),
        Op::Ule => Bv::bit1(!x[1].ult(x[0])),
        Op::Slt => Bv::bit1(x[0].slt(x[1])),
        Op::Sle => Bv::bit1(!x[1].slt(x[0])),
        Op::Ite => x[if x[0].is_one() { 1 } else { 2 }].clone(),
        Op::Concat => x[0].concat(x[1]),
        Op::Extract => x[0].extract(lo, width),
        Op::Sext => x[0].sext(width),
        Op::Const | Op::Var => unreachable!("a leaf has no operands"),
    }
}

/// The values of `roots` when variable number `i` has the value `vars[i]`.
///
/// # Panics
///
/// When `vars` is shorter than the variables of the arena.
#[must_use]
pub fn eval(a: &Arena, roots: &[TermId], vars: &[Bv]) -> Vec<Bv> {
    let mut val: Vec<Option<Bv>> = vec![None; a.len()];
    let get = |val: &[Option<Bv>], t: TermId| -> Bv {
        val[t.0 as usize]
            .clone()
            .unwrap_or_else(|| unreachable!("operands come first"))
    };
    for t in a.cone(roots) {
        let n = a.node(t);
        let v = match n.op {
            Op::Var => vars[n.args[0] as usize].clone(),
            Op::Const => a
                .value(t)
                .unwrap_or_else(|| unreachable!("a constant has a value")),
            op => {
                let x: Vec<Bv> = n.children().map(|c| get(&val, c)).collect();
                apply(op, n.width, n.args[1], &x.iter().collect::<Vec<_>>())
            }
        };
        val[t.0 as usize] = Some(v);
    }
    roots.iter().map(|&t| get(&val, t)).collect()
}
