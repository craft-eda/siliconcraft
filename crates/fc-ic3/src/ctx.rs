//! The transition system as the engine reads it: the cone of one property, with solver
//! literals.
//!
//! Source: `src/transys/ctx.rs` (`TranSysCtx`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`),
//! built from `fc_ts::Ts`. A solver variable is a node of the system (node 0 is the constant
//! false). The literal of a node is positive when it is true.

use std::cell::OnceCell;
use std::rc::Rc;

use fc_ts::{Cone, Init, NodeKind, Roots, Ts, TsBuilder};
use sc_sat::gates::Clauses;
use sc_sat::{Lit, SatSolver, Var, gates};

use crate::domain::Gates;
use crate::gipsat::GipModel;

/// The solver literal of a literal of the system.
pub(crate) fn sat_lit(l: fc_ts::Lit) -> Lit {
    Lit::new(Var(l.node()), !l.is_compl())
}

/// The literal of the system for a solver literal.
pub(crate) fn ts_lit(l: Lit) -> fc_ts::Lit {
    fc_ts::Lit::new(l.var().0, l.is_neg())
}

/// A planted mistake: the system as a cone that leaves out the gate of the bad literal of
/// `property` would read it. The gate is a free input (the last one), so every reader of the
/// system, the replay too, sees a system in which the gate is not computed. `None` when the
/// bad literal is not an AND.
pub(crate) fn without_bad_gate(ts: &Ts, property: u32) -> Option<Ts> {
    let victim = ts.safety().get(property as usize)?.node();
    ts.and_fanins(victim)?;
    let mut b = TsBuilder::new(ts.num_inputs() + 1, ts.num_regs());
    let mut map = vec![fc_ts::Lit::FALSE; ts.num_nodes() as usize];
    let lit = |map: &[fc_ts::Lit], l: fc_ts::Lit| {
        let m = map[l.node() as usize];
        if l.is_compl() { !m } else { m }
    };
    for n in 1..ts.num_nodes() {
        map[n as usize] = if n == victim {
            b.input(ts.num_inputs())
        } else {
            match ts.kind(n)? {
                NodeKind::Input(i) => b.input(i),
                NodeKind::Reg(r) => b.reg(r),
                NodeKind::Const => return None,
                NodeKind::And => {
                    let [x, y] = ts.and_fanins(n)?;
                    b.and(lit(&map, x), lit(&map, y))
                }
            }
        };
    }
    for (r, &next) in ts.reg_nexts().iter().enumerate() {
        b.set_next(r as u32, lit(&map, next));
        b.set_init(
            r as u32,
            match ts.reg_inits()[r] {
                Init::Lit(l) => Init::Lit(lit(&map, l)),
                i => i,
            },
        );
    }
    for &a in ts.assumptions() {
        b.assume(lit(&map, a));
    }
    for &s in ts.safety() {
        b.safety(lit(&map, s));
    }
    b.build().ok()
}

/// `reg_of` of a state variable that is not a register of the system.
pub(crate) const NOT_A_REGISTER: u32 = u32::MAX;
/// `gate_of` of a variable that is not the output of a gate.
pub(crate) const NO_GATE: u32 = u32::MAX;

/// The initial value of a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InitVal {
    Zero,
    One,
    Free,
    Lit(Lit),
}

/// The cone of the property: what the solvers load.
#[derive(Clone)]
pub(crate) struct Ctx {
    /// The registers of the cone (nodes), sorted.
    pub(crate) regs: Vec<Var>,
    /// The index in `regs` of each variable, or `NOT_A_REGISTER`.
    reg_at: Vec<u32>,
    /// The next-state literal of each register of `regs`.
    pub(crate) next: Vec<Lit>,
    pub(crate) init: Vec<InitVal>,
    /// The register index of each register of `regs` in the system (`NOT_A_REGISTER` for an
    /// internal signal).
    pub(crate) reg_of: Vec<u32>,
    /// The AND gates of the cone in topological order (copies of internal signals at the end).
    pub(crate) gates: Vec<(Lit, Lit, Lit)>,
    /// The index in `gates` of the gate with this output, or `NO_GATE`.
    pub(crate) gate_of: Vec<u32>,
    /// The level of each variable of the system (0 for a leaf), for the order of the literals
    /// of a lifted cube when the state has internal signals. Empty without them.
    pub(crate) level: Vec<u32>,
    pub(crate) inputs: Vec<Var>,
    pub(crate) assumptions: Vec<Lit>,
    pub(crate) bad: Lit,
    pub(crate) num_vars: u32,
    /// Whether an initial value is a literal or the state has internal signals: the cube test
    /// for the initial states is then not a syntactic one.
    pub(crate) has_lit_init: bool,
    /// The circuit in the numbers and the form of GipSAT, made when a solver of it asks.
    gip: OnceCell<Rc<GipModel>>,
    /// The planted mistake `Fault::NodesShareVariable` for the solver of GipSAT.
    gip_shares_variables: bool,
}

impl Ctx {
    pub(crate) fn new(ts: &Ts, property: u32) -> Option<Self> {
        let cone = Cone::of(
            ts,
            &Roots {
                safety: vec![property],
                justice: vec![],
            },
        )
        .ok()?;
        let mut regs = Vec::new();
        let mut next = Vec::new();
        let mut init = Vec::new();
        let mut reg_of = Vec::new();
        let mut has_lit_init = false;
        for &n in cone.reg_nodes() {
            let Some(NodeKind::Reg(r)) = ts.kind(n) else {
                return None;
            };
            regs.push(Var(n));
            reg_of.push(r);
            next.push(sat_lit(ts.reg_nexts()[r as usize]));
            init.push(match ts.reg_inits()[r as usize] {
                Init::Zero => InitVal::Zero,
                Init::One => InitVal::One,
                Init::Free => InitVal::Free,
                Init::Lit(l) => {
                    has_lit_init = true;
                    InitVal::Lit(sat_lit(l))
                }
            });
        }
        let mut gates = Vec::new();
        for &n in cone.and_nodes() {
            let [a, b] = ts.and_fanins(n)?;
            gates.push((Lit::pos(Var(n)), sat_lit(a), sat_lit(b)));
        }
        let assumptions: Vec<Lit> = ts.assumptions().iter().map(|&l| sat_lit(l)).collect();
        let bad = sat_lit(*ts.safety().get(property as usize)?);
        let mut ctx = Self {
            inputs: cone.input_nodes().iter().map(|&n| Var(n)).collect(),
            num_vars: cone.nodes().last().map_or(1, |&n| n + 1),
            regs,
            reg_at: Vec::new(),
            next,
            init,
            reg_of,
            gate_of: Vec::new(),
            level: Vec::new(),
            gates,
            assumptions,
            bad,
            has_lit_init,
            gip: OnceCell::new(),
            gip_shares_variables: false,
        };
        ctx.num_vars = ctx.num_vars.max(ctx.bad.var().0 + 1).max(
            ctx.assumptions
                .iter()
                .map(|l| l.var().0 + 1)
                .max()
                .unwrap_or(1),
        );
        ctx.gate_of = vec![NO_GATE; ctx.num_vars as usize];
        for (i, &(out, _, _)) in ctx.gates.iter().enumerate() {
            ctx.gate_of[out.var().0 as usize] = i as u32;
        }
        ctx.index_regs();
        Some(ctx)
    }

    /// Makes `reg_index` follow `regs`.
    pub(crate) fn index_regs(&mut self) {
        self.reg_at = vec![NOT_A_REGISTER; self.num_vars as usize];
        for (i, &r) in self.regs.iter().enumerate() {
            self.reg_at[r.0 as usize] = i as u32;
        }
    }

    /// The circuit for GipSAT.
    pub(crate) fn gip(&self) -> &Rc<GipModel> {
        self.gip.get_or_init(|| Rc::new(GipModel::of(self)))
    }

    /// A planted mistake: two nodes have one variable in the solvers of GipSAT.
    pub(crate) fn share_gip_variables(&mut self) {
        self.gip_shares_variables = true;
        self.forget_gip();
    }

    /// Whether the planted mistake `share_gip_variables` is on.
    pub(crate) fn gip_shares_variables(&self) -> bool {
        self.gip_shares_variables
    }

    /// The gates or the nodes of the cone changed: the circuit for GipSAT is made again.
    pub(crate) fn forget_gip(&mut self) {
        self.gip = OnceCell::new();
    }

    /// A planted mistake: every third gate reads the complement of its second operand.
    pub(crate) fn spoil_gates(&mut self) {
        self.forget_gip();
        for (_, _, b) in self.gates.iter_mut().step_by(3) {
            *b = !*b;
        }
    }

    /// The local index of a register variable.
    pub(crate) fn reg_index(&self, v: Var) -> Option<usize> {
        let i = *self.reg_at.get(v.0 as usize)?;
        (i != NOT_A_REGISTER).then_some(i as usize)
    }

    /// The register of the system (its index in the system) of a register variable.
    pub(crate) fn system_reg(&self, v: Var) -> Option<u32> {
        self.reg_index(v)
            .map(|i| self.reg_of[i])
            .filter(|&r| r != NOT_A_REGISTER)
    }

    /// The number of internal signals in the state.
    pub(crate) fn num_internal(&self) -> usize {
        self.reg_of.iter().filter(|&&r| r == NOT_A_REGISTER).count()
    }

    /// Whether `v` is an internal signal of the state.
    pub(crate) fn is_internal(&self, v: Var) -> bool {
        self.reg_index(v)
            .is_some_and(|i| self.reg_of[i] == NOT_A_REGISTER)
    }

    pub(crate) fn num_regs(&self) -> usize {
        self.regs.len()
    }

    /// The next-state literal of a literal over a register.
    pub(crate) fn next(&self, l: Lit) -> Lit {
        let i = self.reg_index(l.var()).unwrap_or_else(|| not_a_register(l));
        let n = self.next[i];
        if l.is_neg() { !n } else { n }
    }

    pub(crate) fn lits_next(&self, lits: &[Lit]) -> Vec<Lit> {
        lits.iter().map(|&l| self.next(l)).collect()
    }

    pub(crate) fn init_of(&self, v: Var) -> Option<InitVal> {
        self.reg_index(v).map(|i| self.init[i])
    }

    /// True when `cube` has no literal that differs from a fixed initial value. With an
    /// initial value that is a literal the answer is an upper bound: see `Ic3::intersects_init`.
    pub(crate) fn cube_subsume_init(&self, cube: &[Lit]) -> bool {
        cube.iter().all(|l| match self.init_of(l.var()) {
            Some(InitVal::Zero) => l.is_neg(),
            Some(InitVal::One) => !l.is_neg(),
            _ => true,
        })
    }

    /// The literal of `cube` that differs from a fixed initial value, if any.
    pub(crate) fn init_conflict(&self, cube: &[Lit]) -> Option<Lit> {
        cube.iter().copied().find(|l| match self.init_of(l.var()) {
            Some(InitVal::Zero) => !l.is_neg(),
            Some(InitVal::One) => l.is_neg(),
            _ => false,
        })
    }

    /// The unit cubes that are false in the initial states: a register with a fixed value `v`
    /// gives the cube of the value `!v`.
    pub(crate) fn init_cubes(&self) -> Vec<Lit> {
        let mut out = Vec::new();
        for (i, &r) in self.regs.iter().enumerate() {
            match self.init[i] {
                InitVal::Zero => out.push(Lit::pos(r)),
                InitVal::One => out.push(Lit::neg(r)),
                _ => {}
            }
        }
        out
    }

    /// Adds an assumption.
    pub(crate) fn assume(&mut self, l: Lit) {
        self.assumptions.push(l);
    }

    /// The variables and the constant.
    pub(crate) fn load_vars<S: SatSolver + ?Sized>(&self, sat: &mut S) {
        while sat.num_vars() < self.num_vars {
            sat.new_var();
        }
        sat.add_clause(&[Lit::neg(Var(0))]);
    }

    /// The clauses of the gates and the constant.
    pub(crate) fn load_trans<S: SatSolver + ?Sized>(&self, sat: &mut S) {
        self.load_vars(sat);
        for &(out, a, b) in &self.gates {
            gates::add_and(sat, out, a, b);
        }
    }

    pub(crate) fn load_assumptions<C: Clauses + ?Sized>(&self, sat: &mut C) {
        for &a in &self.assumptions {
            sat.clause(&[a]);
        }
    }

    /// The variables of the clauses of the initial values that a domain must have: a register that
    /// starts at a literal with that literal, and an internal signal with a fixed value, whose
    /// gate the value constrains. The fixed value of a register is a unit that no gate drives:
    /// the search has nothing to decide there.
    pub(crate) fn init_roots(&self) -> Vec<Var> {
        let mut out = Vec::new();
        for (i, &r) in self.regs.iter().enumerate() {
            match self.init[i] {
                InitVal::Lit(l) => out.extend([r, l.var()]),
                InitVal::Zero | InitVal::One if self.gate_of[r.0 as usize] != NO_GATE => {
                    out.push(r);
                }
                _ => {}
            }
        }
        out
    }

    /// The initial values: units for a fixed value, equivalences for a literal.
    pub(crate) fn load_init<C: Clauses + ?Sized>(&self, sat: &mut C) {
        for (i, &r) in self.regs.iter().enumerate() {
            match self.init[i] {
                InitVal::Zero => sat.clause(&[Lit::neg(r)]),
                InitVal::One => sat.clause(&[Lit::pos(r)]),
                InitVal::Free => {}
                InitVal::Lit(l) => {
                    sat.clause(&[Lit::neg(r), l]);
                    sat.clause(&[Lit::pos(r), !l]);
                }
            }
        }
    }
}

impl Gates for Ctx {
    fn gate(&self, v: Var) -> Option<(Lit, Lit, Lit)> {
        let g = *self.gate_of.get(v.0 as usize)?;
        (g != NO_GATE).then(|| self.gates[g as usize])
    }
}

fn not_a_register(l: Lit) -> ! {
    panic!(
        "literal over variable {} is not a register of the cone",
        l.var().0
    )
}
