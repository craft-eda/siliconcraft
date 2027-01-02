//! The transition system as the engine reads it: the cone of one property, with solver
//! literals.
//!
//! Source: `src/transys/ctx.rs` (`TranSysCtx`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`),
//! built from `fc_ts::Ts`. A solver variable is a node of the system (node 0 is the constant
//! false). The literal of a node is positive when it is true.

use fc_ts::{Cone, Init, NodeKind, Roots, Ts, TsBuilder};
use sc_sat::{Lit, SatSolver, Var, gates};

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
    /// The variables in the cone of the assumptions, through the gates, sorted.
    assume_cone: Vec<Var>,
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
            next,
            init,
            reg_of,
            gate_of: Vec::new(),
            level: Vec::new(),
            gates,
            assumptions,
            bad,
            has_lit_init,
            assume_cone: Vec::new(),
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
        ctx.assume_cone = ctx.cone_of(ctx.assumptions.iter().map(|l| l.var()));
        Some(ctx)
    }

    /// A planted mistake: every third gate reads the complement of its second operand.
    pub(crate) fn spoil_gates(&mut self) {
        for (_, _, b) in self.gates.iter_mut().step_by(3) {
            *b = !*b;
        }
    }

    /// The local index of a register variable.
    pub(crate) fn reg_index(&self, v: Var) -> Option<usize> {
        self.regs.binary_search(&v).ok()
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
        self.assume_cone = self.cone_of(self.assumptions.iter().map(|l| l.var()));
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

    /// The clauses of the gates in the cones of `roots` that `loaded` does not have yet, and
    /// marks them. A gate is marked only with the gates below it, so a marked variable has its
    /// whole cone in the solver. Returns how many gates were added. The order is that of a
    /// depth first walk from the roots in the order given.
    pub(crate) fn load_cone<S: SatSolver + ?Sized>(
        &self,
        sat: &mut S,
        loaded: &mut [bool],
        roots: impl IntoIterator<Item = Var>,
    ) -> usize {
        let mut added = 0;
        let mut stack: Vec<Var> = roots.into_iter().collect();
        stack.reverse();
        while let Some(v) = stack.pop() {
            let Some(done) = loaded.get_mut(v.0 as usize) else {
                continue;
            };
            if *done {
                continue;
            }
            *done = true;
            let g = self.gate_of[v.0 as usize];
            if g != NO_GATE {
                let (out, a, b) = self.gates[g as usize];
                gates::add_and(sat, out, a, b);
                added += 1;
                stack.push(b.var());
                stack.push(a.var());
            }
        }
        added
    }

    pub(crate) fn load_assumptions<S: SatSolver + ?Sized>(&self, sat: &mut S) {
        for &a in &self.assumptions {
            sat.add_clause(&[a]);
        }
    }

    /// The variables that an initial value reads: the literals of the registers that start at a
    /// literal.
    pub(crate) fn init_lits(&self) -> Vec<Var> {
        self.init
            .iter()
            .filter_map(|i| match i {
                InitVal::Lit(l) => Some(l.var()),
                _ => None,
            })
            .collect()
    }

    /// The initial values: units for a fixed value, equivalences for a literal.
    pub(crate) fn load_init<S: SatSolver + ?Sized>(&self, sat: &mut S) {
        for (i, &r) in self.regs.iter().enumerate() {
            match self.init[i] {
                InitVal::Zero => sat.add_clause(&[Lit::neg(r)]),
                InitVal::One => sat.add_clause(&[Lit::pos(r)]),
                InitVal::Free => {}
                InitVal::Lit(l) => {
                    sat.add_clause(&[Lit::neg(r), l]);
                    sat.add_clause(&[Lit::pos(r), !l]);
                }
            }
        }
    }

    /// The variables of the cones of `roots` through the gates (registers are leaves), with all
    /// registers and the cone of the assumptions: the variables a restricted search decides on.
    pub(crate) fn domain(&self, roots: impl IntoIterator<Item = Var>) -> Vec<Var> {
        let mut vars = self.cone_of(roots);
        vars.extend(self.regs.iter().copied());
        vars.extend(self.assume_cone.iter().copied());
        vars.sort_unstable();
        vars.dedup();
        vars
    }

    pub(crate) fn cone_of(&self, roots: impl IntoIterator<Item = Var>) -> Vec<Var> {
        let mut seen = vec![false; self.num_vars as usize];
        let mut stack: Vec<Var> = roots.into_iter().collect();
        let mut out = Vec::new();
        while let Some(v) = stack.pop() {
            let Some(s) = seen.get_mut(v.0 as usize) else {
                continue;
            };
            if *s {
                continue;
            }
            *s = true;
            out.push(v);
            let g = self.gate_of[v.0 as usize];
            if g != NO_GATE {
                let (_, a, b) = self.gates[g as usize];
                stack.push(a.var());
                stack.push(b.var());
            }
        }
        out
    }
}

fn not_a_register(l: Lit) -> ! {
    panic!(
        "literal over variable {} is not a register of the cone",
        l.var().0
    )
}
