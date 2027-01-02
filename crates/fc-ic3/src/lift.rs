//! Lifting of a state found by a solver: the fewest literals of the state that still force the
//! target, by the core of one more call.
//!
//! Source: `src/transys/lift.rs` (`TsLift`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The
//! solver of the lift has gates only. The assumptions are the inputs and the literals of the
//! state of the model; the clause is the negation of the target. It is unsatisfiable (the
//! inputs and the state fix the cycle) and the core has the literals of the state that matter.
//! The target has the assumptions of the system too: every state of the lifted cube must be
//! allowed under the inputs.
//!
//! Only the cone of the target is read: its gates are the ones that the solver has, its
//! variables the ones decided on, and its registers and inputs the ones taken from the model.
//! The query that gave the model had this cone in its domain, since the target is made of what it
//! assumed and of the assumptions of the system. The model is partial: a register outside the
//! cone has no value that means anything, and the lifted state says nothing of it. The state
//! is a cube and never a full state.
//!
//! The literals that do not matter go by the core only. The test of rIC3 that frees a register in
//! the model of its solver (`flip_to_none`) needs the inside of a solver and is not ported.
//!
//! With an unrolling (`with_unroll`) the solver has every cycle of it, the state is that of
//! cycle 0 and the inputs are those of every cycle (`complex_lift` of rIC3 with `num_unroll`
//! above 0).

use std::rc::Rc;

use sc_sat::{Lit, Model, SatResult, SatSolver, Var};

use crate::ctx::Ctx;
use crate::domain::{Domain, Gates};
use crate::solver::{R, Shared, Stop};
use crate::unroll::Unroll;

/// What a variable of the solver is, when its value comes from the model.
#[derive(Clone, Copy)]
enum Leaf {
    /// A gate, or the constant.
    None,
    State,
    /// An input of the system in a cycle.
    Input(Var, u32),
}

/// The gates of the lift: those of one cycle, or of every cycle of an unrolling.
enum Circuit {
    Cycle(Rc<Ctx>),
    Cycles(Unroll),
}

impl Gates for Circuit {
    fn gate(&self, v: Var) -> Option<(Lit, Lit, Lit)> {
        match self {
            Circuit::Cycle(ctx) => ctx.gate(v),
            Circuit::Cycles(unroll) => unroll.gate(v),
        }
    }
}

pub(crate) struct Lifter<S: SatSolver> {
    sat: S,
    circuit: Circuit,
    sh: Rc<Shared<S>>,
    acts: u32,
    /// For each variable of the solver.
    leaf: Vec<Leaf>,
    /// The cone of the target.
    domain: Domain,
    /// The variables whose cone is in the solver (`Gates::load_cone`).
    loaded: Vec<bool>,
}

impl<S: SatSolver> Lifter<S> {
    pub(crate) fn new(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>) -> R<Self> {
        Self::build(ctx, sh, None)
    }

    /// A lifter over every cycle of `unroll` (of the same system).
    pub(crate) fn with_unroll(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>, unroll: Unroll) -> R<Self> {
        Self::build(ctx, sh, Some(unroll))
    }

    fn build(ctx: &Rc<Ctx>, sh: &Rc<Shared<S>>, unroll: Option<Unroll>) -> R<Self> {
        let num_vars = unroll.as_ref().map_or(ctx.num_vars, |u| u.max_var + 1);
        let mut leaf = vec![Leaf::None; num_vars as usize];
        for &r in &ctx.regs {
            leaf[r.0 as usize] = Leaf::State;
        }
        for k in 0..=unroll.as_ref().map_or(0, |u| u.num_unroll) {
            for &i in &ctx.inputs {
                let at = unroll.as_ref().map_or(i, |u| u.var_next(i, k));
                leaf[at.0 as usize] = Leaf::Input(i, u32::try_from(k).unwrap_or(u32::MAX));
            }
        }
        let mut s = Self {
            sat: sh.solver()?,
            circuit: unroll.map_or_else(|| Circuit::Cycle(ctx.clone()), Circuit::Cycles),
            sh: sh.clone(),
            acts: 0,
            leaf,
            domain: Domain::new(num_vars),
            loaded: vec![false; num_vars as usize],
        };
        s.load_vars();
        Ok(s)
    }

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    pub(crate) fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts) {
        let Self {
            sat,
            leaf,
            domain,
            loaded,
            ..
        } = self;
        h.count("lifter variables", u64::from(sat.num_vars()));
        h.drop_part("lifter sat solver", live, sat);
        h.drop_part("lifter tables", live, (leaf, domain, loaded));
    }

    fn load_vars(&mut self) {
        while (self.sat.num_vars() as usize) < self.loaded.len() {
            self.sat.new_var();
        }
        self.sat.add_clause(&[Lit::neg(Var(0))]);
        self.loaded.fill(false);
    }

    /// The gates of the cone of `target` go to the solver, and the search decides on the cone.
    fn enter(&mut self, target: &[Lit]) {
        let roots = target.iter().map(|l| l.var());
        self.circuit
            .load_cone(&mut self.sat, &mut self.loaded, roots.clone());
        self.domain.reset();
        self.domain.extend(&self.circuit, roots);
        self.sat.restrict_decisions(self.domain.vars());
    }

    fn renew(&mut self, target: &[Lit]) {
        self.sat.reset();
        self.load_vars();
        self.enter(target);
        self.acts = 0;
    }

    /// The fewest literals of the state of `model` that force `target`, and the inputs of
    /// `model` in the cone of the target. `order(i, state)` reorders the state before the
    /// `i`-th call and says whether to go on.
    pub(crate) fn lift(
        &mut self,
        model: &Model,
        target: &[Lit],
        order: impl FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        let (state, inputs) = self.lift_cycles(model, target, order)?;
        Ok((state, inputs.into_iter().next().unwrap_or_default()))
    }

    /// `lift` with the inputs of every cycle. An empty target gives an empty state and no
    /// inputs.
    pub(crate) fn lift_cycles(
        &mut self,
        model: &Model,
        target: &[Lit],
        mut order: impl FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Vec<Lit>>)> {
        if target.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        self.sh.lifted.set(self.sh.lifted.get() + 1);
        self.enter(target);
        let cycles = match &self.circuit {
            Circuit::Cycle(_) => 1,
            Circuit::Cycles(u) => u.num_unroll + 1,
        };
        let mut inputs: Vec<Vec<Lit>> = vec![Vec::new(); cycles];
        let mut given: Vec<Lit> = Vec::new();
        let mut state: Vec<Lit> = Vec::new();
        for &v in self.domain.vars() {
            let value = model.value(v);
            match self.leaf[v.0 as usize] {
                Leaf::None => {}
                Leaf::State => state.push(Lit::new(v, value)),
                Leaf::Input(input, k) => {
                    inputs[k as usize].push(Lit::new(input, value));
                    given.push(Lit::new(v, value));
                }
            }
        }
        // The orders of the caller are stable sorts: they start from the order of the variables.
        state.sort_unstable();
        for cycle in &mut inputs {
            cycle.sort_unstable();
        }
        let clause: Vec<Lit> = target.iter().map(|&l| !l).collect();
        for i in 0.. {
            if state.is_empty() || !order(i, &mut state) {
                break;
            }
            let olen = state.len();
            if self.acts >= self.sh.limits.renew_after {
                self.renew(target);
            }
            let a = Lit::pos(self.sat.new_var());
            self.acts += 1;
            let mut c = clause.clone();
            c.push(!a);
            self.sat.add_clause(&c);
            let mut assumps = given.clone();
            assumps.extend_from_slice(&state);
            assumps.push(a);
            let res = self.sh.solve(&mut self.sat, &assumps);
            self.sat.add_clause(&[!a]);
            match res? {
                SatResult::Unsat(core) => {
                    state.retain(|l| core.binary_search(l).is_ok());
                }
                SatResult::Sat(_) => {
                    // The inputs and the state fix the cycle, so this cannot happen for a
                    // target that the model meets.
                    panic!("the lift of a model is satisfiable: the target does not hold");
                }
                SatResult::Exhausted => return Err(Stop::Limit),
            }
            if state.len() == olen {
                break;
            }
        }
        Ok((state, inputs))
    }
}
