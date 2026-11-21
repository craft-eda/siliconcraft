//! Three-valued logic and the evaluation of library functions over it.

use sc_db::library::{Aig, FnVar, Function};

/// A value of a net under the test constants: 0, 1 or unknown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum V3 {
    Zero,
    One,
    X,
}

impl V3 {
    pub(crate) fn from_bool(b: bool) -> V3 {
        if b { V3::One } else { V3::Zero }
    }

    pub(crate) fn known(self) -> Option<bool> {
        match self {
            V3::Zero => Some(false),
            V3::One => Some(true),
            V3::X => None,
        }
    }

    pub(crate) fn not(self) -> V3 {
        match self {
            V3::Zero => V3::One,
            V3::One => V3::Zero,
            V3::X => V3::X,
        }
    }

    fn and(self, o: V3) -> V3 {
        match (self, o) {
            (V3::Zero, _) | (_, V3::Zero) => V3::Zero,
            (V3::One, V3::One) => V3::One,
            _ => V3::X,
        }
    }
}

/// The value of `f` when pin `i` has the value `pin(i)`. A state variable is unknown. A table
/// is evaluated by every completion of its unknown variables: known when they all agree.
pub(crate) fn eval(f: &Function, pin: &dyn Fn(u16) -> V3) -> V3 {
    match f {
        Function::TruthTable { vars, bits } => {
            if vars.len() > 6 {
                return V3::X;
            }
            let vals: Vec<V3> = vars
                .iter()
                .map(|v| match v {
                    FnVar::Pin(p) => pin(*p),
                    FnVar::State(_) => V3::X,
                })
                .collect();
            let mut base = 0usize;
            let mut unknown: Vec<usize> = Vec::new();
            for (i, v) in vals.iter().enumerate() {
                match v {
                    V3::One => base |= 1 << i,
                    V3::X => unknown.push(i),
                    V3::Zero => {}
                }
            }
            let mut seen: Option<bool> = None;
            for k in 0..(1usize << unknown.len()) {
                let mut row = base;
                for (j, &u) in unknown.iter().enumerate() {
                    if k >> j & 1 == 1 {
                        row |= 1 << u;
                    }
                }
                let b = bits >> row & 1 == 1;
                match seen {
                    None => seen = Some(b),
                    Some(s) if s != b => return V3::X,
                    Some(_) => {}
                }
            }
            seen.map_or(V3::X, V3::from_bool)
        }
        Function::Aig(a) => eval_aig(a, pin),
    }
}

fn eval_aig(a: &Aig, pin: &dyn Fn(u16) -> V3) -> V3 {
    let mut node: Vec<V3> = Vec::with_capacity(1 + a.vars.len() + a.ands.len());
    node.push(V3::Zero);
    for v in &a.vars {
        node.push(match v {
            FnVar::Pin(p) => pin(*p),
            FnVar::State(_) => V3::X,
        });
    }
    let lit = |node: &[V3], l: u32| -> V3 {
        let v = node.get((l >> 1) as usize).copied().unwrap_or(V3::X);
        if l & 1 == 1 { v.not() } else { v }
    };
    for [x, y] in &a.ands {
        let v = lit(&node, *x).and(lit(&node, *y));
        node.push(v);
    }
    lit(&node, a.output)
}
