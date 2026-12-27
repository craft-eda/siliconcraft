//! SAT for the nets the propagation leaves unknown on a clock or control path.
//!
//! The question is whether a net is constant under the test constants, which the three-valued
//! propagation misses where the unknowns meet again (`a & !a`). The cone of the net in its
//! module is encoded as clauses, with a known net as a constant and a port, a sequential output
//! and an instance output as a free variable, and the solver is asked whether the net can be
//! 1 and whether it can be 0.
//!
//! One solver and one job per query; the budget counts conflicts (`sat.inproc_conflicts`), never
//! time. A cone of more than [`MAX_CELLS`] cells is not encoded: the answer is undecided, which
//! the caller counts. Memory: the clauses of at most [`MAX_CELLS`] cells (64 clauses a cell).

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_db::library::{Aig, FnVar, Function, MasterClass};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver};

use crate::model::{Drv, Model};
use crate::propagate::Values;
use crate::value::V3;

/// The most cells one cone may have.
pub const MAX_CELLS: usize = 2048;
/// The deepest chain of cells one cone may follow.
const MAX_DEPTH: u32 = 512;

/// The answer for a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proved {
    /// The net is this constant under the test constants.
    Const(bool),
    /// The net can be 0 and can be 1.
    Free,
    /// The cone is too large or the budget ran out.
    Undecided,
}

struct Enc<'a, 'm> {
    m: &'a Model<'m>,
    vals: &'a Values,
    mi: usize,
    s: BatSolver,
    t: Lit,
    memo: HashMap<usize, Lit>,
    cells: usize,
    truncated: bool,
}

impl Enc<'_, '_> {
    fn fresh(&mut self) -> Lit {
        Lit::pos(self.s.new_var())
    }

    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        let o = self.fresh();
        self.s.add_clause(&[!o, a]);
        self.s.add_clause(&[!o, b]);
        self.s.add_clause(&[o, !a, !b]);
        o
    }

    fn net(&mut self, ix: usize, depth: u32) -> Lit {
        if let Some(l) = self.memo.get(&ix) {
            return *l;
        }
        let l = match self.vals.get(self.mi, ix).known() {
            Some(true) => self.t,
            Some(false) => !self.t,
            None => self.driven(ix, depth),
        };
        self.memo.insert(ix, l);
        l
    }

    fn driven(&mut self, ix: usize, depth: u32) -> Lit {
        let md = &self.m.mods[self.mi];
        let Drv::Cell { inst, ix: pix, .. } = md.driver[ix] else {
            return self.fresh();
        };
        let Some(master) = self.m.master(inst) else {
            return self.fresh();
        };
        let mp = &master.pins[usize::from(pix)];
        let (Some(f), None) = (&mp.function, &mp.three_state) else {
            return self.fresh();
        };
        if master.seq.is_some() || master.class != MasterClass::Core {
            return self.fresh();
        }
        if self.cells >= MAX_CELLS || depth >= MAX_DEPTH {
            self.truncated = true;
            return self.fresh();
        }
        self.cells += 1;
        let pins = self.m.pin_map(inst, master);
        let nets: Vec<Option<usize>> = pins
            .iter()
            .map(|p| p.and_then(|p| self.m.pin_net(p)).and_then(|n| md.net_ix(n)))
            .collect();
        let mut input = |enc: &mut Self, v: &FnVar| -> Lit {
            match v {
                FnVar::Pin(p) => match nets.get(usize::from(*p)).copied().flatten() {
                    Some(n) => enc.net(n, depth + 1),
                    None => enc.fresh(),
                },
                FnVar::State(_) => enc.fresh(),
            }
        };
        match f {
            Function::TruthTable { vars, bits } if vars.len() <= 6 => {
                let ins: Vec<Lit> = vars.iter().map(|v| input(self, v)).collect();
                let o = self.fresh();
                for row in 0..(1usize << ins.len()) {
                    let mut clause: Vec<Lit> = ins
                        .iter()
                        .enumerate()
                        .map(|(j, &l)| if row >> j & 1 == 1 { !l } else { l })
                        .collect();
                    clause.push(if bits >> row & 1 == 1 { o } else { !o });
                    self.s.add_clause(&clause);
                }
                o
            }
            Function::Aig(a) => self.aig(a, &mut input),
            Function::TruthTable { .. } => {
                // A fresh variable would only over-approximate; cutting is for consistency with
                // the shift rule, which also leaves a function it cannot read undecided.
                self.truncated = true;
                self.fresh()
            }
        }
    }

    fn aig(&mut self, a: &Aig, input: &mut impl FnMut(&mut Self, &FnVar) -> Lit) -> Lit {
        let mut node: Vec<Lit> = Vec::with_capacity(1 + a.vars.len() + a.ands.len());
        node.push(!self.t);
        for v in &a.vars {
            let l = input(self, v);
            node.push(l);
        }
        // A literal naming a node the function does not have cannot be read: cut the encoding.
        let mut missing = false;
        let zero = !self.t;
        let mut lit = |node: &[Lit], l: u32| -> Lit {
            let n = node.get((l >> 1) as usize).copied().unwrap_or_else(|| {
                missing = true;
                zero
            });
            if l & 1 == 1 { !n } else { n }
        };
        for [x, y] in &a.ands {
            let (lx, ly) = (lit(&node, *x), lit(&node, *y));
            let o = self.and(lx, ly);
            node.push(o);
        }
        let out = lit(&node, a.output);
        self.truncated |= missing;
        out
    }
}

/// Whether a combinational cell with a function drives the net: only then can the cone say more
/// than the propagation did.
pub fn is_comb_driven(m: &Model<'_>, mi: usize, ix: usize) -> bool {
    let Drv::Cell { inst, ix: pix, .. } = m.mods[mi].driver[ix] else {
        return false;
    };
    m.master(inst).is_some_and(|master| {
        master.seq.is_none()
            && master.class == MasterClass::Core
            && master.pins[usize::from(pix)].function.is_some()
            && master.pins[usize::from(pix)].three_state.is_none()
    })
}

/// Whether the net at local index `ix` of module row `mi` is constant under the values `vals`.
///
/// # Errors
/// `KRN0003` or `KRN0002` from the solver job; neither happens with the unlimited job made here.
pub fn prove_const(
    m: &Model<'_>,
    vals: &Values,
    mi: usize,
    ix: usize,
    conflicts: u64,
) -> Result<Proved, Diagnostic> {
    let mut s = BatSolver::new();
    let t = Lit::pos(s.new_var());
    s.add_clause(&[t]);
    let mut enc = Enc {
        m,
        vals,
        mi,
        s,
        t,
        memo: HashMap::new(),
        cells: 0,
        truncated: false,
    };
    let l = enc.net(ix, 0);
    if enc.truncated {
        return Ok(Proved::Undecided);
    }
    let job = Job::new(None);
    let budget = Budget::conflicts(conflicts);
    let can_be_1 = enc.s.solve(&[l], budget, &job)?;
    let can_be_0 = enc.s.solve(&[!l], budget, &job)?;
    Ok(match (can_be_1, can_be_0) {
        (SatResult::Exhausted, _) | (_, SatResult::Exhausted) => Proved::Undecided,
        (SatResult::Unsat(_), SatResult::Sat(_)) => Proved::Const(false),
        (SatResult::Sat(_), SatResult::Unsat(_)) => Proved::Const(true),
        _ => Proved::Free,
    })
}

impl V3 {
    /// The value a proved constant gives.
    pub fn of_proved(p: Proved) -> V3 {
        match p {
            Proved::Const(b) => V3::from_bool(b),
            _ => V3::X,
        }
    }
}
