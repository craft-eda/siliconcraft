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

use sc_sat::{Lit, SatSolver, Var};

use crate::ctx::Ctx;
use crate::dense::{Dense, Values};
use crate::domain::{Domain, Gates};
use crate::solver::{R, Shared};
use crate::unroll::Unroll;

/// What a variable of the solver is, when its value comes from the model: `LEAF_NONE` for a
/// gate or the constant, `LEAF_STATE` for a register, and `LEAF_INPUT + i` for the input
/// `inputs[i]` of a cycle.
const LEAF_NONE: u32 = 0;
const LEAF_STATE: u32 = 1;
const LEAF_INPUT: u32 = 2;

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
    dense: Dense<S>,
    circuit: Circuit,
    sh: Rc<Shared<S>>,
    acts: u32,
    /// For each variable of the solver.
    leaf: Vec<u32>,
    /// The input of the system and the cycle, for each input variable of the solver.
    inputs: Vec<(Var, u32)>,
    /// The cone of the target.
    domain: Domain,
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
        let mut leaf = vec![LEAF_NONE; num_vars as usize];
        let mut inputs = Vec::new();
        for &r in &ctx.regs {
            leaf[r.0 as usize] = LEAF_STATE;
        }
        for k in 0..=unroll.as_ref().map_or(0, |u| u.num_unroll) {
            for &i in &ctx.inputs {
                let at = unroll.as_ref().map_or(i, |u| u.var_next(i, k));
                leaf[at.0 as usize] = LEAF_INPUT + inputs.len() as u32;
                inputs.push((i, u32::try_from(k).unwrap_or(u32::MAX)));
            }
        }
        Ok(Self {
            dense: Dense::new(sh, num_vars)?,
            circuit: unroll.map_or_else(|| Circuit::Cycle(ctx.clone()), Circuit::Cycles),
            sh: sh.clone(),
            acts: 0,
            leaf,
            inputs,
            domain: Domain::new(num_vars),
        })
    }

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    pub(crate) fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut crate::heap::HeapParts) {
        let Self {
            dense,
            leaf,
            inputs,
            domain,
            ..
        } = self;
        let mut own = crate::heap::HeapParts::default();
        dense.heap_parts(live, &mut own);
        h.count(
            "lifter variables",
            own.counts.get("solver variables").copied().unwrap_or(0),
        );
        h.add(
            "lifter sat solver",
            own.bytes.get("sat solver").copied().unwrap_or(0),
        );
        h.add(
            "lifter tables",
            own.bytes.values().sum::<isize>() - own.bytes.get("sat solver").copied().unwrap_or(0),
        );
        h.drop_part("lifter tables", live, (leaf, inputs, domain));
    }

    /// The gates of the cone of `target` go to the solver, and the search decides on the cone.
    fn enter(&mut self, target: &[Lit]) {
        let roots = target.iter().map(|l| l.var());
        self.circuit.load_cone(&mut self.dense, roots.clone());
        self.domain.reset();
        self.domain.extend(&self.circuit, roots);
        self.dense.restrict(self.domain.vars());
    }

    fn renew(&mut self, target: &[Lit]) {
        self.dense.reset();
        self.enter(target);
        self.acts = 0;
    }

    /// The fewest literals of the state of `model` that force `target`, and the inputs of
    /// `model` in the cone of the target. `order(i, state)` reorders the state before the
    /// `i`-th call and says whether to go on.
    pub(crate) fn lift(
        &mut self,
        model: &impl Values,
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
        model: &impl Values,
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
                LEAF_NONE => {}
                LEAF_STATE => state.push(Lit::new(v, value)),
                at => {
                    let (input, k) = self.inputs[(at - LEAF_INPUT) as usize];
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
            let a = self.dense.activation();
            self.acts += 1;
            self.dense.add_temporary(a, &clause);
            let mut assumps = given.clone();
            assumps.extend_from_slice(&state);
            match self.dense.solve(&self.sh, &assumps, Some(a))? {
                Some(core) => state.retain(|l| core.binary_search(l).is_ok()),
                None => {
                    // The inputs and the state fix the cycle, so this cannot happen for a
                    // target that the model meets.
                    panic!("the lift of a model is satisfiable: the target does not hold");
                }
            }
            if state.len() == olen {
                break;
            }
        }
        Ok((state, inputs))
    }
}
