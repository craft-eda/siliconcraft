//! Lifting of a state found by a solver: the fewest literals of the state that still force the
//! target, by the core of one more call.
//!
//! Source: `src/transys/lift.rs` (`TsLift`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).
//! `TsLift` is the lift of rIC3: the inputs of the model, the state of the model with the
//! registers that `flip_to_none` frees left out, and the loop that asks the core of the
//! clause of the negated target under the inputs and the state (`minimal_premise`) until the
//! state stops shrinking. The solver of the lift has the gates only; the target has the
//! assumptions of the system too, so every state of the lifted cube is allowed under the
//! inputs.
//!
//! Two solvers answer `minimal_premise` (`LiftSolver`):
//!
//! - `BatLift`, on `sc_sat::SatSolver`: the temporary clause has an activation literal, and the
//!   solver gets the cone of the target when the lift asks (`Gates::load_cone`); the search
//!   decides on that cone;
//! - `GipLift`, on GipSAT as in rIC3: the domain is the cone of the target by the dependencies,
//!   and the clause is a temporary clause of the call.
//!
//! The model is partial: a register outside the cone of the target has no value that means
//! anything, and the lifted state says nothing of it. The state is a cube and never a full
//! state. Only the registers and inputs of the domain of the lift are read, so the work outside
//! the search is in proportion to the domain and not to the system (rIC3 walks every latch).
//!
//! With an unrolling (`with_unroll`) the solver has every cycle of it, the state is that of
//! cycle 0 and the inputs are those of every cycle (`complex_lift` of rIC3 with `num_unroll`
//! above 0).

use std::rc::Rc;

use sc_sat::{Lit, SatSolver, Var};

use crate::config::SolverKind;
use crate::ctx::Ctx;
use crate::dense::Dense;
use crate::domain::{Domain, Gates};
use crate::gipsat::{DagCnfSolver, GipModel, Numbering};
use crate::heap::HeapParts;
use crate::solver::{ModelSource, R, Shared};
use crate::unroll::Unroll;

/// What a variable of the solver is, when its value comes from the model: `LEAF_NONE` for a
/// gate or the constant, `LEAF_STATE` for a register, and `LEAF_INPUT + i` for the input
/// `inputs[i]` of a cycle.
const LEAF_NONE: u32 = 0;
const LEAF_STATE: u32 = 1;
const LEAF_INPUT: u32 = 2;

/// The lift, as the engine calls it.
pub(crate) trait Lifting {
    /// The fewest literals of the state of `from` that force `target`, and the inputs of
    /// `from` in the cone of the target. `order(i, state)` reorders the state before the
    /// `i`-th call and says whether to go on.
    fn lift(
        &mut self,
        from: &mut dyn ModelSource,
        target: &[Lit],
        order: &mut dyn FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        let (state, inputs) = self.lift_cycles(from, target, order)?;
        Ok((state, inputs.into_iter().next().unwrap_or_default()))
    }

    /// `lift` with the inputs of every cycle. An empty target gives an empty state and no
    /// inputs.
    fn lift_cycles(
        &mut self,
        from: &mut dyn ModelSource,
        target: &[Lit],
        order: &mut dyn FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Vec<Lit>>)>;

    /// Drops the parts one after the other and says what each held (`Ic3::into_heap_parts`).
    fn heap_parts(self: Box<Self>, live: &dyn Fn() -> isize, h: &mut HeapParts);

    /// The work of the solver of the lift so far.
    fn stats(&self) -> sc_sat::SatStats;
}

/// The solver under a lift.
pub(crate) trait LiftSolver {
    /// The domain of the next calls: the cones of `target`.
    fn enter(&mut self, target: &[Lit]);

    /// The domain is the solver's own again.
    fn leave(&mut self);

    /// The variables of the domain, in any order.
    fn domain_nodes(&self, out: &mut Vec<Var>);

    /// The literals of `states` that are in the core of the call under `given` and `states`
    /// with the clause `cls`. The call is unsatisfiable: the inputs and the state fix the cycle.
    fn minimal_premise(&mut self, given: &[Lit], states: &[Lit], cls: &[Lit]) -> R<Vec<Lit>>;

    fn stats(&self) -> sc_sat::SatStats;

    fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut HeapParts);
}

/// The lift of a system, or of its unrolling.
pub(crate) fn lifting<S: SatSolver + 'static>(
    ctx: &Rc<Ctx>,
    sh: &Rc<Shared<S>>,
) -> R<Box<dyn Lifting>> {
    build(ctx, sh, None)
}

/// A lift over every cycle of `unroll` (of the same system).
pub(crate) fn lifting_with_unroll<S: SatSolver + 'static>(
    ctx: &Rc<Ctx>,
    sh: &Rc<Shared<S>>,
    unroll: Unroll,
) -> R<Box<dyn Lifting>> {
    build(ctx, sh, Some(unroll))
}

fn build<S: SatSolver + 'static>(
    ctx: &Rc<Ctx>,
    sh: &Rc<Shared<S>>,
    unroll: Option<Unroll>,
) -> R<Box<dyn Lifting>> {
    let num_vars = unroll.as_ref().map_or(ctx.num_vars, |u| u.max_var + 1);
    let mut leaf = vec![LEAF_NONE; num_vars as usize];
    let mut inputs = Vec::new();
    for &r in &ctx.regs {
        leaf[r.0 as usize] = LEAF_STATE;
    }
    let cycles = unroll.as_ref().map_or(0, |u| u.num_unroll);
    for k in 0..=cycles {
        for &i in &ctx.inputs {
            let at = unroll.as_ref().map_or(i, |u| u.var_next(i, k));
            leaf[at.0 as usize] = LEAF_INPUT + inputs.len() as u32;
            inputs.push((i, u32::try_from(k).unwrap_or(u32::MAX)));
        }
    }
    let tables = Tables {
        leaf,
        inputs,
        cycles: cycles + 1,
    };
    Ok(match sh.kind() {
        SolverKind::Bat => {
            let circuit = unroll.map_or_else(|| Circuit::Cycle(ctx.clone()), Circuit::Cycles);
            Box::new(TsLift {
                back: BatLift {
                    dense: Dense::new(sh, num_vars)?,
                    circuit,
                    sh: sh.clone(),
                    acts: 0,
                    target: Vec::new(),
                    domain: Domain::new(num_vars),
                },
                tables,
            })
        }
        SolverKind::Gip => {
            let model = match &unroll {
                None => ctx.gip().clone(),
                Some(u) => Rc::new(unroll_model(ctx, u)),
            };
            Box::new(TsLift {
                back: GipLift {
                    dcs: DagCnfSolver::new(&model.dc),
                    model,
                    sh: sh.clone(),
                },
                tables,
            })
        }
    })
}

/// The circuit of an unrolling: the nodes of the cone, and every variable that the cycles made.
fn unroll_model(ctx: &Ctx, u: &Unroll) -> GipModel {
    let mut used = vec![false; u.max_var as usize + 1];
    for (n, slot) in used.iter_mut().enumerate().take(ctx.num_vars as usize) {
        *slot = ctx.gip().num.try_var(Var(n as u32)).is_some();
    }
    for slot in used.iter_mut().skip(ctx.num_vars as usize) {
        *slot = true;
    }
    GipModel::build(used, u, ctx.gip_shares_variables())
}

/// What the lift knows of each variable of its circuit.
struct Tables {
    /// For each variable: gate, register or the input of a cycle.
    leaf: Vec<u32>,
    /// The input of the system and the cycle, for each input variable of the circuit.
    inputs: Vec<(Var, u32)>,
    cycles: usize,
}

pub(crate) struct TsLift<B: LiftSolver> {
    back: B,
    tables: Tables,
}

impl<B: LiftSolver> Lifting for TsLift<B> {
    fn lift_cycles(
        &mut self,
        from: &mut dyn ModelSource,
        target: &[Lit],
        order: &mut dyn FnMut(usize, &mut [Lit]) -> bool,
    ) -> R<(Vec<Lit>, Vec<Vec<Lit>>)> {
        if target.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let cls: Vec<Lit> = target.iter().map(|&l| !l).collect();
        let mut in_cls: Vec<Var> = cls.iter().map(|l| l.var()).collect();
        in_cls.sort_unstable();
        self.back.enter(target);
        let mut nodes = Vec::new();
        self.back.domain_nodes(&mut nodes);
        nodes.sort_unstable();
        let mut inputs: Vec<Vec<Lit>> = vec![Vec::new(); self.tables.cycles];
        let mut given: Vec<Lit> = Vec::new();
        let mut regs: Vec<Var> = Vec::new();
        let mut ins: Vec<(u32, Var, Var)> = Vec::new();
        for &v in &nodes {
            match self
                .tables
                .leaf
                .get(v.0 as usize)
                .copied()
                .unwrap_or(LEAF_NONE)
            {
                LEAF_NONE => {}
                LEAF_STATE => regs.push(v),
                at => {
                    let (input, k) = self.tables.inputs[(at - LEAF_INPUT) as usize];
                    ins.push((k, input, v));
                }
            }
        }
        ins.sort_unstable();
        for (k, input, at) in ins {
            if let Some(value) = from.sat_value(Lit::pos(at)) {
                inputs[k as usize].push(Lit::new(input, value));
                given.push(Lit::new(at, value));
            }
        }
        let mut state: Vec<Lit> = Vec::new();
        for r in regs {
            if let Some(value) = from.sat_value(Lit::pos(r))
                && (in_cls.binary_search(&r).is_ok() || !from.flip_to_none(r))
            {
                state.push(Lit::new(r, value));
            }
        }
        for i in 0.. {
            if state.is_empty() || !order(i, &mut state) {
                break;
            }
            let olen = state.len();
            state = self.back.minimal_premise(&given, &state, &cls)?;
            if state.len() == olen {
                break;
            }
        }
        self.back.leave();
        Ok((state, inputs))
    }

    fn heap_parts(self: Box<Self>, live: &dyn Fn() -> isize, h: &mut HeapParts) {
        let Self { back, tables } = *self;
        h.drop_part("lifter tables", live, tables.leaf);
        back.heap_parts(live, h);
    }

    fn stats(&self) -> sc_sat::SatStats {
        self.back.stats()
    }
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

pub(crate) struct BatLift<S: SatSolver> {
    dense: Dense<S>,
    circuit: Circuit,
    sh: Rc<Shared<S>>,
    acts: u32,
    /// The target of the lift that is running, to build the solver again.
    target: Vec<Lit>,
    /// The cone of the target.
    domain: Domain,
}

impl<S: SatSolver> BatLift<S> {
    fn load(&mut self) {
        let roots = self.target.iter().map(|l| l.var());
        self.circuit.load_cone(&mut self.dense, roots.clone());
        self.domain.reset();
        self.domain.extend(&self.circuit, roots);
        self.dense.restrict(self.domain.vars());
    }
}

impl<S: SatSolver> LiftSolver for BatLift<S> {
    fn enter(&mut self, target: &[Lit]) {
        self.sh.lifted.set(self.sh.lifted.get() + 1);
        self.target.clear();
        self.target.extend_from_slice(target);
        self.load();
    }

    fn leave(&mut self) {}

    fn domain_nodes(&self, out: &mut Vec<Var>) {
        out.extend_from_slice(self.domain.vars());
    }

    fn minimal_premise(&mut self, given: &[Lit], states: &[Lit], cls: &[Lit]) -> R<Vec<Lit>> {
        if self.acts >= self.sh.limits.renew_after {
            self.dense.reset();
            self.load();
            self.acts = 0;
        }
        let a = self.dense.activation();
        self.acts += 1;
        self.dense.add_temporary(a, cls);
        let mut assumps = given.to_vec();
        assumps.extend_from_slice(states);
        match self.dense.solve(&self.sh, &assumps, Some(a))? {
            Some(core) => Ok(states
                .iter()
                .copied()
                .filter(|l| core.binary_search(l).is_ok())
                .collect()),
            None => {
                // The inputs and the state fix the cycle, so this cannot happen for a target
                // that the model meets.
                panic!("the lift of a model is satisfiable: the target does not hold");
            }
        }
    }

    fn stats(&self) -> sc_sat::SatStats {
        self.dense.stats()
    }

    fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut HeapParts) {
        let Self { dense, domain, .. } = self;
        let mut own = HeapParts::default();
        dense.heap_parts(live, &mut own);
        h.count(
            "lifter variables",
            own.counts.get("solver variables").copied().unwrap_or(0),
        );
        let solver = own.bytes.get("sat solver").copied().unwrap_or(0);
        h.add("lifter sat solver", solver);
        h.add("lifter tables", own.bytes.values().sum::<isize>() - solver);
        h.drop_part("lifter tables", live, domain);
    }
}

pub(crate) struct GipLift<S: SatSolver> {
    dcs: DagCnfSolver,
    model: Rc<GipModel>,
    sh: Rc<Shared<S>>,
}

impl<S: SatSolver> GipLift<S> {
    fn num(&self) -> &Numbering {
        &self.model.num
    }
}

impl<S: SatSolver> LiftSolver for GipLift<S> {
    fn enter(&mut self, target: &[Lit]) {
        self.sh.lifted.set(self.sh.lifted.get() + 1);
        let g: Vec<_> = target.iter().map(|&l| self.num().lit(l)).collect();
        // A lift that a limit stopped has not left its domain.
        self.dcs.unset_domain();
        self.dcs.set_domain(g);
    }

    fn leave(&mut self) {
        self.dcs.unset_domain();
    }

    fn domain_nodes(&self, out: &mut Vec<Var>) {
        out.extend(self.dcs.domain_vars().map(|v| self.num().node_var(v)));
    }

    fn minimal_premise(&mut self, given: &[Lit], states: &[Lit], cls: &[Lit]) -> R<Vec<Lit>> {
        let num = &self.model.num;
        let g_given: Vec<_> = given.iter().map(|&l| num.lit(l)).collect();
        let g_states: Vec<_> = states.iter().map(|&l| num.lit(l)).collect();
        let g_cls: Vec<_> = cls.iter().map(|&l| num.lit(l)).collect();
        let core = self.sh.gip_call(&mut self.dcs, |d| {
            d.minimal_premise(&g_given, &g_states, &g_cls)
        })?;
        match core {
            Some(core) => Ok(states
                .iter()
                .zip(&g_states)
                .filter(|(_, g)| core.contains(g))
                .map(|(&l, _)| l)
                .collect()),
            None if self.dcs.stopped() => Ok(states.to_vec()),
            None => {
                // The inputs and the state fix the cycle, so this cannot happen for a target
                // that the model meets.
                panic!("the lift of a model is satisfiable: the target does not hold");
            }
        }
    }

    fn stats(&self) -> sc_sat::SatStats {
        let s = self.dcs.statistic();
        sc_sat::SatStats {
            calls: s.num_solve as u64,
            conflicts: s.conflicts,
            last_conflicts: 0,
            propagations: s.propagations,
            decisions: s.decisions,
        }
    }

    fn heap_parts(self, live: &dyn Fn() -> isize, h: &mut HeapParts) {
        let Self { dcs, .. } = self;
        h.count("lifter variables", dcs.num_var() as u64);
        h.drop_part("lifter sat solver", live, dcs);
    }
}
