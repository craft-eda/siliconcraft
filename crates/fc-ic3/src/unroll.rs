//! The unrolling of the system over a few cycles.
//!
//! Source: `src/transys/unroll.rs` (`TranSysUnroll`) of rIC3 (BSD-3-Clause, see
//! `LICENSE-RIC3`), on the cone of the property as `Ctx` has it. Cycle 0 is the system itself
//! (every variable has its own number); each unrolling adds a cycle:
//!
//! - a register of cycle `k + 1` is the literal of its next-state function in cycle `k`
//!   (no new variable), except with `enable_optional_connect`, where it is a new variable that
//!   the next-state function of cycle `k` fixes only when its activation variable is true;
//! - every other node (input, gate) of cycle `k + 1` is a new variable;
//! - the constant is the constant in every cycle.
//!
//! The clauses of a cycle are loaded by `load_trans`, cycle by cycle, so a solver that gets the
//! cycles one after the other keeps what it learned. Options, as in rIC3: a simple path
//! (no two cycles have the same state), an optional connection of each next-state function
//! (local abstraction of the transition relation) and an optional constraint (local
//! abstraction of the assumptions). The activation variables are in `opt`, keyed by the
//! variable of the function or of the assumption, in the order of the variables.

use std::collections::BTreeMap;
use std::rc::Rc;

use sc_sat::{Lit, Model, SatSolver, Var, gates};

use crate::config::Fault;
use crate::ctx::{Ctx, InitVal, NO_GATE, NOT_A_REGISTER};
use crate::domain::Gates;

/// The inputs and the states of the cycles of a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Cex {
    /// The inputs of each cycle, as literals of the variables of cycle 0.
    pub(crate) input: Vec<Vec<Lit>>,
    /// The registers of each cycle, as literals of the variables of cycle 0.
    pub(crate) state: Vec<Vec<Lit>>,
}

#[derive(Clone)]
#[allow(
    clippy::struct_field_names,
    reason = "`num_unroll` is the name of rIC3"
)]
pub(crate) struct Unroll {
    pub(crate) ctx: Rc<Ctx>,
    pub(crate) num_unroll: usize,
    pub(crate) max_var: u32,
    /// For each variable, its positive literal in each cycle.
    next_map: Vec<Vec<Lit>>,
    made_by: Vec<Option<(usize, usize)>>,
    /// The clauses of the simple path, for each cycle from 1.
    simple_path: Option<Vec<Vec<Vec<Lit>>>>,
    /// The activation variable of an optional connection or constraint.
    pub(crate) opt: BTreeMap<Var, Var>,
    /// The optional connections: the clauses of each cycle.
    connect: Option<Vec<Vec<Vec<Lit>>>>,
    /// The optional constraints: the clauses of each cycle.
    optcst: Option<Vec<Vec<Vec<Lit>>>>,
    /// The literal that switches the assumptions of each cycle from 1 on.
    guards: Option<Vec<Lit>>,
}

impl Unroll {
    pub(crate) fn new(ctx: &Rc<Ctx>) -> Self {
        let next_map = (0..ctx.num_vars).map(|v| vec![Lit::pos(Var(v))]).collect();
        Self {
            ctx: ctx.clone(),
            num_unroll: 0,
            max_var: ctx.num_vars - 1,
            next_map,
            made_by: Vec::new(),
            simple_path: None,
            opt: BTreeMap::new(),
            connect: None,
            optcst: None,
            guards: None,
        }
    }

    /// The assumptions of each cycle above 0, optional or not, hold only when `guard` of the
    /// cycle is true. The guard of a cycle implies that of the cycle before. So one solver that
    /// has many cycles can ask for a path of fewer: the cycles after its end are not allowed ones
    /// by force.
    pub(crate) fn enable_guards(&mut self) {
        assert_eq!(self.num_unroll, 0);
        self.guards = Some(Vec::new());
    }

    /// The guard of cycle `u`, when it has one.
    pub(crate) fn guard(&self, u: usize) -> Option<Lit> {
        Some(self.guards.as_ref()?[u.checked_sub(1)?])
    }

    #[allow(
        dead_code,
        reason = "no engine of this crate takes a simple path; its test is here"
    )]
    pub(crate) fn enable_simple_path(&mut self) {
        assert_eq!(self.num_unroll, 0);
        self.simple_path = Some(Vec::new());
    }

    pub(crate) fn enable_optional_connect(&mut self) {
        assert_eq!(self.num_unroll, 0);
        for i in 0..self.ctx.regs.len() {
            let n = self.ctx.next[i];
            if !self.opt.contains_key(&n.var()) {
                let c = self.new_var();
                self.opt.insert(n.var(), c);
            }
        }
        self.connect = Some(vec![Vec::new()]);
    }

    pub(crate) fn enable_optional_constraint(&mut self) {
        assert_eq!(self.num_unroll, 0);
        let mut rel = Vec::new();
        for c in self.ctx.assumptions.clone() {
            let cc = if let Some(&cc) = self.opt.get(&c.var()) {
                cc
            } else {
                let cc = self.new_var();
                self.opt.insert(c.var(), cc);
                cc
            };
            rel.push(vec![Lit::neg(cc), c]);
        }
        self.optcst = Some(vec![rel]);
    }

    pub(crate) fn new_var(&mut self) -> Var {
        self.max_var += 1;
        Var(self.max_var)
    }

    /// The literal of `lit` in cycle `num`.
    pub(crate) fn lit_next(&self, lit: Lit, num: usize) -> Lit {
        let l = self.next_map[lit.var().0 as usize][num];
        if lit.is_neg() { !l } else { l }
    }

    pub(crate) fn var_next(&self, var: Var, num: usize) -> Var {
        self.next_map[var.0 as usize][num].var()
    }

    fn single_simple_path(&mut self, i: usize, j: usize) {
        let mut ors = Vec::new();
        let mut clauses = Vec::new();
        for r in 0..self.ctx.regs.len() {
            let l = Lit::pos(self.ctx.regs[r]);
            let li = self.lit_next(l, i);
            let lj = self.lit_next(l, j);
            let n = Lit::pos(self.new_var());
            // n is the xor of the two.
            clauses.push(vec![!n, li, lj]);
            clauses.push(vec![!n, !li, !lj]);
            clauses.push(vec![n, !li, lj]);
            clauses.push(vec![n, li, !lj]);
            ors.push(n);
        }
        clauses.push(ors);
        let at = self.num_unroll - 1;
        if let Some(sp) = self.simple_path.as_mut() {
            sp[at].extend(clauses);
        }
    }

    fn simple_path(&mut self) {
        let Some(sp) = self.simple_path.as_mut() else {
            return;
        };
        assert_eq!(sp.len(), self.num_unroll - 1);
        sp.push(Vec::new());
        for i in 0..self.num_unroll {
            self.single_simple_path(i, self.num_unroll);
        }
    }

    /// For each variable of a cycle above 0 that is the output of a gate: the cycle and the gate.
    fn note_gates(&mut self, k: usize) {
        self.made_by.resize(self.max_var as usize + 1, None);
        for (g, &(out, _, _)) in self.ctx.gates.iter().enumerate() {
            let at = self.var_next(out.var(), k);
            self.made_by[at.0 as usize] = Some((k, g));
        }
    }

    /// Adds a cycle.
    pub(crate) fn unroll(&mut self) {
        let k = self.num_unroll;
        self.next_map[0].push(Lit::pos(Var(0)));
        if self.connect.is_none() {
            for i in 0..self.ctx.regs.len() {
                let next = self.lit_next(self.ctx.next[i], k);
                self.next_map[self.ctx.regs[i].0 as usize].push(next);
            }
        }
        for v in 0..self.ctx.num_vars as usize {
            if self.next_map[v].len() == k + 1 {
                self.max_var += 1;
                self.next_map[v].push(Lit::pos(Var(self.max_var)));
            }
            assert_eq!(self.next_map[v].len(), k + 2);
        }
        if self.connect.is_some() {
            let mut cr = Vec::new();
            for i in 0..self.ctx.regs.len() {
                let l = Lit::pos(self.ctx.regs[i]);
                let n = self.ctx.next[i];
                let c = Lit::pos(self.opt[&n.var()]);
                let n1 = self.lit_next(n, k);
                let n2 = self.lit_next(l, k + 1);
                cr.push(vec![!c, n1, !n2]);
                cr.push(vec![!c, !n1, n2]);
            }
            if let Some(crel) = self.connect.as_mut() {
                crel.push(cr);
            }
        }
        if self.optcst.is_some() {
            let mut cr = Vec::new();
            for &c in &self.ctx.assumptions {
                let cc = Lit::pos(self.opt[&c.var()]);
                let cn = self.lit_next(c, k + 1);
                cr.push(vec![!cc, cn]);
            }
            if let Some(crel) = self.optcst.as_mut() {
                crel.push(cr);
            }
        }
        if self.guards.is_some() {
            let guard = Lit::pos(self.new_var());
            if let Some(guards) = self.guards.as_mut() {
                guards.push(guard);
            }
        }
        self.num_unroll += 1;
        self.note_gates(k + 1);
        if self.simple_path.is_some() {
            self.simple_path();
        }
    }

    pub(crate) fn unroll_to(&mut self, k: usize) {
        while self.num_unroll < k {
            self.unroll();
        }
    }

    /// Loads the constant and the gates of cycle `u`, and with `constraint` its assumptions,
    /// and what the options add for the cycle.
    pub(crate) fn load_trans<S: SatSolver + ?Sized>(
        &self,
        sat: &mut S,
        u: usize,
        constraint: bool,
    ) {
        while sat.num_vars() <= self.max_var {
            sat.new_var();
        }
        sat.add_clause(&[Lit::neg(Var(0))]);
        for &(out, a, b) in &self.ctx.gates {
            gates::add_and(
                sat,
                self.lit_next(out, u),
                self.lit_next(a, u),
                self.lit_next(b, u),
            );
        }
        let guard = self.guard(u);
        if let (Some(g), Some(before)) = (guard, self.guard(u.saturating_sub(1))) {
            sat.add_clause(&[!g, before]);
        }
        let mut assume = |clause: &[Lit]| {
            let mut c = clause.to_vec();
            c.extend(guard.map(|g| !g));
            sat.add_clause(&c);
        };
        if constraint {
            for &a in &self.ctx.assumptions {
                assume(&[self.lit_next(a, u)]);
            }
        }
        for c in self.optcst.iter().flat_map(|rel| &rel[u]) {
            assume(c);
        }
        if let Some(sp) = &self.simple_path
            && u > 0
        {
            for c in &sp[u - 1] {
                sat.add_clause(c);
            }
        }
        for c in self.connect.iter().flat_map(|rel| &rel[u]) {
            sat.add_clause(c);
        }
    }

    /// The initial values of cycle 0 (`Ctx::load_init`).
    pub(crate) fn load_init<S: SatSolver + ?Sized>(&self, sat: &mut S) {
        self.ctx.load_init(sat);
    }

    /// The system with its internal signals in the state, from an unrolling of one cycle
    /// (`TranSysUnroll::internal_signals` of rIC3). An internal signal is a gate that no input
    /// reaches: its value is a function of the registers. It becomes a state variable whose
    /// next-state literal is the same gate in cycle 1, a copy over the next-state functions of
    /// the registers. The gates of the system stay as they are, so the variable is also the
    /// output of its gate in the current cycle.
    ///
    /// The initial value of an internal signal is the value that the fixed initial values of
    /// the registers give it, when they give one, else it is free. The initial test is then a
    /// query (`has_lit_init`).
    pub(crate) fn internal_signals(&self, fault: Option<Fault>) -> Ctx {
        assert_eq!(self.num_unroll, 1);
        let base = &*self.ctx;
        let n = base.num_vars as usize;
        // The inputs and the gates that an input reaches.
        let mut keep = vec![false; n];
        for &i in &base.inputs {
            keep[i.0 as usize] = true;
        }
        let mut level = vec![0u32; n];
        // The value of each variable in the initial states when the fixed values give one.
        let mut value: Vec<Option<bool>> = vec![None; n];
        value[0] = Some(false);
        for (i, &r) in base.regs.iter().enumerate() {
            value[r.0 as usize] = match base.init[i] {
                InitVal::Zero => Some(false),
                InitVal::One => Some(true),
                _ => None,
            };
        }
        let lit_value =
            |value: &[Option<bool>], l: Lit| value[l.var().0 as usize].map(|v| v ^ l.is_neg());
        let mut gates_of_internal = Vec::new();
        for (g, &(out, a, b)) in base.gates.iter().enumerate() {
            let o = out.var().0 as usize;
            level[o] = 1 + level[a.var().0 as usize].max(level[b.var().0 as usize]);
            if keep[a.var().0 as usize] || keep[b.var().0 as usize] {
                keep[o] = true;
            } else {
                gates_of_internal.push(g);
            }
            value[o] = match (lit_value(&value, a), lit_value(&value, b)) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        let mut ctx = base.clone();
        ctx.level = level;
        ctx.num_vars = self.max_var + 1;
        ctx.gate_of.resize(ctx.num_vars as usize, NO_GATE);
        ctx.has_lit_init = true;
        for g in gates_of_internal {
            let (out, a, b) = base.gates[g];
            let v = out.var();
            let copy = Lit::pos(self.var_next(v, 1));
            ctx.regs.push(v);
            ctx.next.push(if fault == Some(Fault::InnNextIsCurrent) {
                Lit::pos(v)
            } else {
                copy
            });
            ctx.init.push(match value[v.0 as usize] {
                Some(x) => {
                    let x = x ^ (fault == Some(Fault::InnInitFlipped));
                    if x { InitVal::One } else { InitVal::Zero }
                }
                None => InitVal::Free,
            });
            ctx.reg_of.push(NOT_A_REGISTER);
            ctx.gate_of[copy.var().0 as usize] = ctx.gates.len() as u32;
            ctx.gates
                .push((copy, self.lit_next(a, 1), self.lit_next(b, 1)));
        }
        ctx.index_regs();
        ctx.forget_gip();
        ctx
    }

    /// The inputs and the registers of cycles `0..=num_unroll` of `model`.
    pub(crate) fn cex(&self, model: &Model) -> Cex {
        let mut cex = Cex::default();
        for k in 0..=self.num_unroll {
            let value = |v: Var| model.lit_value(self.lit_next(Lit::pos(v), k));
            cex.input.push(
                self.ctx
                    .inputs
                    .iter()
                    .map(|&v| Lit::new(v, value(v)))
                    .collect(),
            );
            cex.state.push(
                self.ctx
                    .regs
                    .iter()
                    .map(|&v| Lit::new(v, value(v)))
                    .collect(),
            );
        }
        cex
    }
}

/// The gates of every cycle. An optional connection is not a gate: a register of a later cycle
/// that is a variable of its own is a leaf.
impl Gates for Unroll {
    fn gate(&self, v: Var) -> Option<(Lit, Lit, Lit)> {
        if v.0 < self.ctx.num_vars {
            return self.ctx.gate(v);
        }
        let &(k, g) = self.made_by.get(v.0 as usize)?.as_ref()?;
        let (out, a, b) = self.ctx.gates[g];
        Some((
            self.lit_next(out, k),
            self.lit_next(a, k),
            self.lit_next(b, k),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_oracle::{Limits, Verdict, generate};
    use sc_kernel::Job;
    use sc_sat::{BatSolver, Budget, SatResult};

    fn sat_at(u: &Unroll, time: usize) -> Option<Model> {
        let mut s = BatSolver::new();
        u.load_init(&mut s);
        for k in 0..=time {
            u.load_trans(&mut s, k, true);
        }
        let bad = u.lit_next(u.ctx.bad, time);
        match s.solve(&[bad], Budget::UNLIMITED, &Job::default()) {
            Ok(SatResult::Sat(m)) => Some(m),
            _ => None,
        }
    }

    fn system(seed: u64, k: usize) -> Option<(Rc<Ctx>, Verdict)> {
        let g = generate(seed);
        if g.ts.safety().len() <= k {
            return None;
        }
        let rep = fc_oracle::check(&g.ts, &Limits::default()).unwrap();
        let ctx = Rc::new(Ctx::new(&g.ts, k as u32)?);
        Some((ctx, rep.safety[k].clone()))
    }

    /// The first cycle where the bad literal can be true is the least depth of the oracle, and
    /// the model of that cycle is a path: the registers of each cycle follow from the last.
    #[test]
    fn the_first_bad_cycle_is_the_least_depth() {
        let (mut failing, mut holding) = (0, 0);
        for seed in 0..150 {
            let Some((ctx, verdict)) = system(seed, 0) else {
                continue;
            };
            let mut u = Unroll::new(&ctx);
            u.unroll_to(6);
            match verdict {
                Verdict::Fails { depth, .. } if depth <= 6 => {
                    failing += 1;
                    for d in 0..depth {
                        assert!(sat_at(&u, d).is_none(), "seed {seed} depth {d}");
                    }
                    let m = sat_at(&u, depth).expect("sat at the least depth");
                    let cex = u.cex(&m);
                    assert_eq!(cex.state.len(), 7);
                    // The next-state literals of cycle k give the registers of cycle k + 1.
                    for k in 0..6 {
                        for (i, &r) in ctx.regs.iter().enumerate() {
                            let want = m.lit_value(u.lit_next(ctx.next[i], k));
                            let got = m.lit_value(u.lit_next(Lit::pos(r), k + 1));
                            assert_eq!(want, got, "seed {seed} cycle {k}");
                        }
                    }
                }
                Verdict::Holds => {
                    holding += 1;
                    for d in 0..=6 {
                        assert!(sat_at(&u, d).is_none(), "seed {seed} depth {d}");
                    }
                }
                Verdict::Fails { .. } => {}
            }
        }
        assert!(failing > 20 && holding > 20, "{failing} {holding}");
    }

    /// With the simple path no two cycles of a model have the same state; a counter of `n`
    /// registers that only counts up has a simple path of `2^n` cycles and no more.
    #[test]
    fn a_simple_path_has_no_repeated_state() {
        let mut b = fc_ts::TsBuilder::new(0, 2);
        let (r0, r1) = (b.reg(0), b.reg(1));
        b.set_next(0, !r0);
        let x = b.xor(r0, r1);
        b.set_next(1, x);
        let bad = b.and(r0, r1);
        b.safety(bad);
        let ts = b.build().unwrap();
        let ctx = Rc::new(Ctx::new(&ts, 0).unwrap());
        for (cycles, want_sat) in [(3usize, true), (4, false)] {
            let mut u = Unroll::new(&ctx);
            u.enable_simple_path();
            u.unroll_to(cycles);
            let mut s = BatSolver::new();
            u.load_init(&mut s);
            for k in 0..=cycles {
                u.load_trans(&mut s, k, true);
            }
            let r = s.solve(&[], Budget::UNLIMITED, &Job::default()).unwrap();
            assert_eq!(matches!(r, SatResult::Sat(_)), want_sat, "{cycles} cycles");
        }
    }

    /// A register that is 1 from cycle 1 on, an assumption that is false in cycle 2 and later:
    /// the bad cycle 1 is reached, and no allowed cycle follows it. A solver that has three
    /// cycles still finds the path of two, with the guard of its last cycle.
    #[test]
    fn a_guard_switches_off_the_assumptions_after_the_path() {
        let mut b = fc_ts::TsBuilder::new(0, 2);
        let (r0, r1) = (b.reg(0), b.reg(1));
        b.set_next(0, fc_ts::Lit::TRUE);
        b.set_next(1, r0);
        b.assume(!r1);
        b.safety(r0);
        let ts = b.build().unwrap();
        let ctx = Rc::new(Ctx::new(&ts, 0).unwrap());
        for optional in [false, true] {
            let mut u = Unroll::new(&ctx);
            if optional {
                u.enable_optional_constraint();
            }
            u.enable_guards();
            u.unroll_to(3);
            let mut s = BatSolver::new();
            u.load_init(&mut s);
            for k in 0..=3 {
                u.load_trans(&mut s, k, !optional);
            }
            let bad = u.lit_next(ctx.bad, 1);
            for (end, want_sat) in [(1, true), (2, false), (3, false)] {
                let mut with: Vec<Lit> = u.opt.values().map(|&v| Lit::pos(v)).collect();
                with.extend(u.guard(end));
                with.push(bad);
                let r = s.solve(&with, Budget::UNLIMITED, &Job::default()).unwrap();
                let sat = matches!(r, SatResult::Sat(_));
                assert_eq!(sat, want_sat, "optional {optional}, path to cycle {end}");
            }
        }
    }

    /// With every connection optional and none assumed, the registers of the next cycle are
    /// free; with all assumed the unrolling is the system.
    #[test]
    fn an_optional_connection_cuts_the_next_state_until_it_is_assumed() {
        let mut cut = 0;
        for seed in 0..150 {
            let Some((ctx, Verdict::Fails { depth, .. })) = system(seed, 0) else {
                continue;
            };
            if depth == 0 || depth > 5 {
                continue;
            }
            let mut u = Unroll::new(&ctx);
            u.enable_optional_connect();
            u.unroll_to(depth);
            let mut s = BatSolver::new();
            u.load_init(&mut s);
            for k in 0..=depth {
                u.load_trans(&mut s, k, true);
            }
            let bad = u.lit_next(ctx.bad, depth);
            let all: Vec<Lit> = u.opt.values().map(|&v| Lit::pos(v)).collect();
            let mut with = all.clone();
            with.push(bad);
            let r = s.solve(&with, Budget::UNLIMITED, &Job::default()).unwrap();
            assert!(matches!(r, SatResult::Sat(_)), "seed {seed}: all connected");
            // One cycle before the least depth, the bad literal is false when all are
            // connected. With none connected it can be true when a register is in the cone.
            let earlier = u.lit_next(ctx.bad, depth - 1);
            let r = s
                .solve(&[earlier], Budget::UNLIMITED, &Job::default())
                .unwrap();
            if matches!(r, SatResult::Sat(_)) {
                cut += 1;
            }
            let mut with = all;
            with.push(earlier);
            let r = s.solve(&with, Budget::UNLIMITED, &Job::default()).unwrap();
            assert!(
                matches!(r, SatResult::Unsat(_)),
                "seed {seed}: all connected, cycle {}",
                depth - 1
            );
        }
        assert!(cut > 5, "{cut}");
    }
}
