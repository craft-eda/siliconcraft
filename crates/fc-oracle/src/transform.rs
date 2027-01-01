//! Rewrites of a system that must not change any verdict.
//!
//! Each returns a new system with the same properties in the same order. Traces of the new
//! system are not traces of the old one (the order of inputs and registers changes), but the
//! verdicts and the minimal depths are the same.

use crate::Rng;
use fc_ts::{Init, Lit, NodeKind, Ts, TsBuilder};

/// Where the inputs and registers of a copy go: the new index of each old one, and for a
/// register whether the new one holds the complement.
struct Map {
    inputs: Vec<u32>,
    regs: Vec<(u32, bool)>,
}

/// Copies the logic of `ts` into `b` under `map`; returns the literal of every old node.
fn copy_logic(b: &mut TsBuilder, ts: &Ts, map: &Map) -> Vec<Lit> {
    let mut at: Vec<Lit> = vec![Lit::FALSE];
    for node in 1..ts.num_nodes() {
        let lit = match ts.kind(node) {
            Some(NodeKind::Input(i)) => b.input(map.inputs[i as usize]),
            Some(NodeKind::Reg(r)) => {
                let (to, inv) = map.regs[r as usize];
                b.reg(to).not_if(inv)
            }
            _ => {
                let f = ts.and_fanins(node).unwrap_or([Lit::FALSE; 2]);
                let (x, y) = (tr(&at, f[0]), tr(&at, f[1]));
                b.and(x, y)
            }
        };
        at.push(lit);
    }
    at
}

fn tr(at: &[Lit], l: Lit) -> Lit {
    at[l.node() as usize].not_if(l.is_compl())
}

/// Copies registers' next and initial values, with the register polarity of `map`.
fn copy_regs(b: &mut TsBuilder, ts: &Ts, map: &Map, at: &[Lit]) {
    for r in 0..ts.num_regs() {
        let (to, inv) = map.regs[r as usize];
        b.set_next(to, tr(at, ts.reg_nexts()[r as usize]).not_if(inv));
        let init = match ts.reg_inits()[r as usize] {
            Init::Zero => {
                if inv {
                    Init::One
                } else {
                    Init::Zero
                }
            }
            Init::One => {
                if inv {
                    Init::Zero
                } else {
                    Init::One
                }
            }
            Init::Free => Init::Free,
            Init::Lit(l) => Init::Lit(tr(at, l).not_if(inv)),
        };
        b.set_init(to, init);
    }
}

fn copy_props(b: &mut TsBuilder, ts: &Ts, at: &[Lit]) {
    for &l in ts.assumptions() {
        b.assume(tr(at, l));
    }
    for &l in ts.safety() {
        b.safety(tr(at, l));
    }
    for k in 0..ts.num_justice() {
        let lits: Vec<Lit> = ts.justice(k).iter().map(|&l| tr(at, l)).collect();
        b.justice(&lits);
    }
    for &l in ts.fairness() {
        b.fairness(tr(at, l));
    }
}

fn finish(b: TsBuilder) -> Ts {
    match b.build() {
        Ok(ts) => ts,
        Err(ds) => panic!("a transformation made a bad system: {}", ds[0].message),
    }
}

fn rebuild(ts: &Ts, map: &Map) -> Ts {
    let mut b = TsBuilder::new(ts.num_inputs(), ts.num_regs());
    let at = copy_logic(&mut b, ts, map);
    copy_regs(&mut b, ts, map, &at);
    copy_props(&mut b, ts, &at);
    finish(b)
}

/// The inputs and the registers in another order.
#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "a panic is a bug of the transformation"
)]
pub fn permute(ts: &Ts, rng: &mut Rng) -> Ts {
    let inputs = rng.permutation(ts.num_inputs());
    let regs = rng
        .permutation(ts.num_regs())
        .into_iter()
        .map(|r| (r, false))
        .collect();
    rebuild(ts, &Map { inputs, regs })
}

/// Each register stored as its complement with probability `percent`: the next literal,
/// the initial value and every reader change with it.
#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "a panic is a bug of the transformation"
)]
pub fn invert_registers(ts: &Ts, rng: &mut Rng, percent: u32) -> Ts {
    let regs = (0..ts.num_regs())
        .map(|r| (r, rng.chance(percent)))
        .collect();
    let inputs = (0..ts.num_inputs()).collect();
    rebuild(ts, &Map { inputs, regs })
}

/// `extra_inputs` new inputs and `extra_regs` new registers with random logic over them and
/// the old signals, read by no property and no assumption.
#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "a panic is a bug of the transformation"
)]
pub fn add_unused(ts: &Ts, rng: &mut Rng, extra_inputs: u32, extra_regs: u32) -> Ts {
    let (ni, nr) = (ts.num_inputs(), ts.num_regs());
    let mut b = TsBuilder::new(ni + extra_inputs, nr + extra_regs);
    let map = Map {
        inputs: (0..ni).collect(),
        regs: (0..nr).map(|r| (r, false)).collect(),
    };
    let at = copy_logic(&mut b, ts, &map);
    copy_regs(&mut b, ts, &map, &at);
    copy_props(&mut b, ts, &at);
    let mut pool: Vec<Lit> = at.iter().skip(1).copied().collect();
    pool.extend((0..extra_inputs).map(|i| b.input(ni + i)));
    pool.extend((0..extra_regs).map(|r| b.reg(nr + r)));
    for r in 0..extra_regs {
        let (x, y) = (
            pool[rng.below(pool.len() as u32) as usize],
            pool[rng.below(pool.len() as u32) as usize],
        );
        let g = b.and(x.not_if(rng.chance(50)), y.not_if(rng.chance(50)));
        pool.push(g);
        b.set_next(nr + r, g);
        b.set_init(
            nr + r,
            [Init::Zero, Init::One, Init::Free][rng.below(3) as usize],
        );
    }
    finish(b)
}

/// Two copies side by side, with the properties of the first copy and then those of the
/// second. `None` when the system has assumptions or fairness literals: they would constrain
/// the other copy too, and a verdict could change.
#[must_use]
#[allow(
    clippy::missing_panics_doc,
    reason = "a panic is a bug of the transformation"
)]
pub fn two_copies(ts: &Ts) -> Option<Ts> {
    if !ts.assumptions().is_empty() || !ts.fairness().is_empty() {
        return None;
    }
    let (ni, nr) = (ts.num_inputs(), ts.num_regs());
    let mut b = TsBuilder::new(2 * ni, 2 * nr);
    for copy in 0..2 {
        let map = Map {
            inputs: (0..ni).map(|i| copy * ni + i).collect(),
            regs: (0..nr).map(|r| (copy * nr + r, false)).collect(),
        };
        let at = copy_logic(&mut b, ts, &map);
        copy_regs(&mut b, ts, &map, &at);
        copy_props(&mut b, ts, &at);
    }
    Some(finish(b))
}
