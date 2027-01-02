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

use craft_api::diag::Diagnostic;
use craft_db::library::{FnVar, MasterClass};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Circuit, Lit, SatResult, SatSolver};

use crate::function::{self, Read};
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
    c: Circuit,
    memo: HashMap<usize, Lit>,
    cells: usize,
    truncated: bool,
}

impl Enc<'_, '_> {
    fn net(&mut self, ix: usize, depth: u32) -> Lit {
        if let Some(l) = self.memo.get(&ix) {
            return *l;
        }
        let l = match self.vals.get(self.mi, ix).known() {
            Some(true) => self.c.tru(),
            Some(false) => self.c.fals(),
            None => self.driven(ix, depth),
        };
        self.memo.insert(ix, l);
        l
    }

    fn driven(&mut self, ix: usize, depth: u32) -> Lit {
        let md = &self.m.mods[self.mi];
        let Drv::Cell { inst, ix: pix, .. } = md.driver[ix] else {
            return self.c.fresh();
        };
        let Some(master) = self.m.master(inst) else {
            return self.c.fresh();
        };
        let mp = &master.pins[usize::from(pix)];
        let (Some(f), None) = (&mp.function, &mp.three_state) else {
            return self.c.fresh();
        };
        if master.seq.is_some() || master.class != MasterClass::Core {
            return self.c.fresh();
        }
        if self.cells >= MAX_CELLS || depth >= MAX_DEPTH {
            self.truncated = true;
            return self.c.fresh();
        }
        self.cells += 1;
        let pins = self.m.pin_map(inst, master);
        let nets: Vec<Option<usize>> = pins
            .iter()
            .map(|p| p.and_then(|p| self.m.pin_net(p)).and_then(|n| md.net_ix(n)))
            .collect();
        let input = |enc: &mut Self, v: &FnVar| -> Lit {
            match v {
                FnVar::Pin(p) => match nets.get(usize::from(*p)).copied().flatten() {
                    Some(n) => enc.net(n, depth + 1),
                    None => enc.c.fresh(),
                },
                FnVar::State(_) => enc.c.fresh(),
            }
        };
        // A function that cannot be read cuts the encoding: a fresh variable would only
        // over-approximate, so the answer is undecided (as in the shift rule).
        let Ok(rs) = function::reads(f, &|_| None) else {
            self.truncated = true;
            return self.c.fresh();
        };
        let ins: Vec<Lit> = rs
            .iter()
            .map(|r| match r {
                Read::Const(b) => self.c.konst(*b),
                Read::Var(v) => input(self, v),
            })
            .collect();
        function::function(&mut self.c, f, &ins).unwrap_or_else(|_| {
            self.truncated = true;
            self.c.fresh()
        })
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
    let mut enc = Enc {
        m,
        vals,
        mi,
        c: Circuit::new(BatSolver::new()),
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
    let can_be_1 = enc.c.solver_mut().solve(&[l], budget, &job)?;
    let can_be_0 = enc.c.solver_mut().solve(&[!l], budget, &job)?;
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
