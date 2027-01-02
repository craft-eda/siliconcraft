//! Relation queries for the clock gate pass and its self-check.
//!
//! Each query asks whether `a == b` or `a -> b` holds over the combinational cone of `a` and `b`
//! in one module of the `BitIr` with every leaf (port, register, cell output, gate output,
//! instance output) free. Cones are Tseitin-encoded with structural hashing and constant folding
//! directly into `BatSolver` (`SatCone`), either one fresh `SatCone` per query (`prove`, used by
//! the self-check and single fallbacks) or shared across a deterministic batch of queries in the
//! same module so shared cones are encoded once.
//!
//! Memory: one encoded cone (indexed by dense cone node ID) and one `BatSolver` per task in
//! flight, bounded by threads times batch cone size.

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_core::sorted::{SortedMap, SortedSet};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Circuit, Lit as SLit, Model, SatResult, SatSolver, Var};
use sc_check::CheckOpts;

use super::record::{RelKind, Relation};
use crate::codes::SYN1211;
use crate::seq_constprop::prove::loop_fault;

/// The answer to one query.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// The relation holds for every value of the free signals.
    Holds,
    /// It does not; the text says why, and `cex` gives a value to each leaf of the cone that the
    /// query reads (in deterministic walk order).
    Refuted {
        why: String,
        cex: Vec<(NodeId, bool)>,
    },
    /// The solver used its budget without an answer.
    Undecided,
    /// The cone of the relation is on a loop through logic.
    Loop,
}

/// The answer to a single-literal satisfiability probe (`l == want`).
pub(crate) enum Probe {
    /// Satisfiable with this leaf assignment over the active cone.
    Sat(Vec<(NodeId, bool)>),
    /// Unsatisfiable: `l == want` is impossible under the free-leaf semantics.
    Unsat,
    /// The conflict budget ran out.
    Exhausted,
}

/// The number of nodes in the cone of the two literals of `rel` (the leaves count), to order
/// the queries by cost. The cost is only a sort key.
pub(crate) fn cone_cost(ir: &BitIr, rel: &Relation) -> u64 {
    let mut seen: SortedSet<NodeId> = SortedSet::new();
    let mut stack = vec![rel.a.node(), rel.b.node()];
    match rel.kind {
        RelKind::Hold { q, r } => stack.extend([q.node(), r.node()]),
        RelKind::Rewrite { r, d2 } => stack.extend([d2.node(), r.node()]),
        _ => {}
    }
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            stack.extend(ir.fanins(n).map(Lit::node));
        }
    }
    seen.len() as u64
}

/// When a shared solver is dropped for a new one (`nVarsMin` and `nFlopsMin` of `cgt`).
#[derive(Copy, Clone, Debug)]
pub(crate) struct Recycle {
    /// The variables a solver holds before it can be dropped.
    pub vars: u32,
    /// The bits a solver serves before it can be dropped.
    pub bits: u32,
}

/// One `SatCone` for a run of bits, dropped for a fresh one at a bit boundary once it holds at
/// least `Recycle::vars` variables and has served at least `Recycle::bits` bits, as `cgt`
/// builds a new partition and solver (`Cgt_ClockGatingRange`) for each run of flops. A query
/// forward-propagates its assumptions through every clause of the solver that reads the
/// literals, and the cones of the bits of a task share their enables and selects, so a solver
/// that keeps every cone costs more for each query as the task goes on. The size of the solver
/// is at most `Recycle::vars` plus the cones of the bits since it passed that, whatever the
/// task. The unsatisfiable answers it learned go with it.
pub(crate) struct Recycled<'a> {
    ir: &'a BitIr,
    m: BModuleId,
    cone: SatCone<'a>,
    cap: Recycle,
    bits: u32,
    recycles: u64,
    done: u64,
}

impl<'a> Recycled<'a> {
    /// A solver for module `m`.
    pub(crate) fn new(ir: &'a BitIr, m: BModuleId, cap: Recycle) -> Recycled<'a> {
        Recycled {
            ir,
            m,
            cone: SatCone::new(ir, m),
            cap,
            bits: 0,
            recycles: 0,
            done: 0,
        }
    }

    /// Starts a bit: the solver is dropped when it is big enough and has served enough bits.
    pub(crate) fn next_bit(&mut self) {
        if self.bits >= self.cap.bits && self.cone.vars() >= self.cap.vars {
            self.done += self.cone.queries();
            self.cone = SatCone::new(self.ir, self.m);
            // A drop is a new solver: the test of the caps fails when the solver is kept.
            debug_assert_eq!(self.cone.queries(), 0);
            self.recycles += 1;
            self.bits = 0;
        }
        self.bits += 1;
    }

    /// The solver of the bit.
    pub(crate) fn cone(&mut self) -> &mut SatCone<'a> {
        &mut self.cone
    }

    /// The queries asked, over every solver.
    pub(crate) fn queries(&self) -> u64 {
        self.done + self.cone.queries()
    }

    /// How often a solver was dropped.
    pub(crate) fn recycles(&self) -> u64 {
        self.recycles
    }
}

/// Incremental Tseitin encoder with structural hashing and constant folding for one module.
///
/// Lookup tables (`id_of`, `and_hash`, `xor_hash`) are never iterated for output order; every
/// ordered list (`nodes`, `leaves`, `cone_vars`) follows deterministic DFS order.
pub(crate) struct SatCone<'a> {
    ir: &'a BitIr,
    m: BModuleId,
    c: Circuit,
    id_of: SortedMap<NodeId, u32>,
    nodes: Vec<NodeId>,
    encoded: Vec<Option<SLit>>,
    is_leaf: Vec<bool>,
    stamp: Vec<u32>,
    walk: u32,
    queries: u64,
    restricted: bool,
}

impl<'a> SatCone<'a> {
    /// Creates an empty solver for cones of module `m` in `ir`.
    pub(crate) fn new(ir: &'a BitIr, m: BModuleId) -> SatCone<'a> {
        SatCone {
            ir,
            m,
            c: Circuit::new(BatSolver::new()),
            id_of: SortedMap::new(),
            nodes: Vec::new(),
            encoded: Vec::new(),
            is_leaf: Vec::new(),
            stamp: Vec::new(),
            walk: 0,
            queries: 0,
            restricted: false,
        }
    }

    /// Number of SAT queries executed on this solver so far.
    pub(crate) fn queries(&self) -> u64 {
        self.queries
    }

    /// The variables the solver holds: the encoded nodes of every cone asked about so far.
    pub(crate) fn vars(&mut self) -> u32 {
        self.c.solver_mut().num_vars()
    }

    fn tru(&self) -> SLit {
        self.c.tru()
    }

    fn intern(&mut self, n: NodeId) -> usize {
        if let Some(&id) = self.id_of.get(&n) {
            return id as usize;
        }
        let id = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.id_of.insert(n, id);
        self.nodes.push(n);
        self.encoded.push(None);
        self.is_leaf.push(false);
        self.stamp.push(0);
        id as usize
    }

    fn encoded_lit(&self, l: Lit) -> SLit {
        let base = if l.node().raw() == 0 {
            !self.tru()
        } else {
            self.id_of
                .get(&l.node())
                .and_then(|&id| self.encoded[id as usize])
                .unwrap_or_else(|| {
                    // `lit` encodes every fanin before its node, or returns the loop error.
                    debug_assert!(false, "a fanin that is not encoded");
                    !self.tru()
                })
        };
        if l.is_compl() { !base } else { base }
    }

    /// Encodes the combinational cone of `l` into the solver and returns its solver literal.
    ///
    /// # Errors
    /// `SYN0912` on a combinational loop, `SYN1211` if a node is deleted or outside `m`.
    pub(crate) fn lit(&mut self, l: Lit) -> Result<SLit, Diagnostic> {
        let mut on_stack: SortedSet<NodeId> = SortedSet::new();
        let mut stack = vec![(l.node(), false)];
        while let Some((n, done)) = stack.pop() {
            if n.raw() == 0 {
                continue;
            }
            if done {
                on_stack.remove(&n);
                let id = self.intern(n);
                if self.encoded[id].is_some() {
                    continue;
                }
                let kind = self.ir.node_kind(n);
                let val = match kind {
                    NodeKind::And => {
                        let [fa, fb] = self.ir.fanins(n);
                        let (sa, sb) = (self.encoded_lit(fa), self.encoded_lit(fb));
                        self.c.and(sa, sb)
                    }
                    NodeKind::Xor => {
                        let [fa, fb] = self.ir.fanins(n);
                        let (sa, sb) = (self.encoded_lit(fa), self.encoded_lit(fb));
                        self.c.xor(sa, sb)
                    }
                    NodeKind::Const0 => !self.tru(),
                    _ => {
                        self.is_leaf[id] = true;
                        self.c.fresh()
                    }
                };
                self.encoded[id] = Some(val);
                continue;
            }
            if n.raw() >= self.ir.node_count() || !self.ir.is_alive(n) {
                return Err(Diagnostic::new(
                    SYN1211,
                    format!("pass clock_gate: {n} is deleted or outside the circuit"),
                ));
            }
            if self.ir.node_module(n) != Some(self.m) {
                return Err(Diagnostic::new(
                    SYN1211,
                    format!(
                        "pass clock_gate: {n} is not in module {}",
                        self.ir.module_name(self.m)
                    ),
                ));
            }
            if let Some(&id) = self.id_of.get(&n)
                && self.encoded[id as usize].is_some()
            {
                continue;
            }
            if !on_stack.insert(n) {
                return Err(loop_fault(n));
            }
            stack.push((n, true));
            if matches!(self.ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                for f in self.ir.fanins(n) {
                    stack.push((f.node(), false));
                }
            }
        }
        Ok(self.encoded_lit(l))
    }

    /// Collects the solver decision variables and (when `want_leaves`) the free leaves in the
    /// encoded cones of `roots`, in deterministic walk order.
    fn collect_cone(
        &mut self,
        roots: &[Lit],
        want_leaves: bool,
    ) -> (Vec<Var>, Vec<(NodeId, SLit)>) {
        self.walk = self.walk.wrapping_add(1);
        if self.walk == 0 {
            self.stamp.fill(0);
            self.walk = 1;
        }
        let mark = self.walk;
        let mut vars = vec![self.tru().var()];
        let mut leaves = Vec::new();
        let mut stack: Vec<NodeId> = roots.iter().map(|l| l.node()).collect();
        while let Some(n) = stack.pop() {
            if n.raw() == 0 {
                continue;
            }
            let Some(&id) = self.id_of.get(&n) else {
                continue;
            };
            let idx = id as usize;
            if self.stamp[idx] == mark {
                continue;
            }
            self.stamp[idx] = mark;
            if let Some(sl) = self.encoded[idx] {
                vars.push(sl.var());
                if want_leaves && self.is_leaf[idx] {
                    leaves.push((n, sl));
                }
            }
            if matches!(self.ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                for f in self.ir.fanins(n) {
                    stack.push(f.node());
                }
            }
        }
        (vars, leaves)
    }

    fn extract_cex(&mut self, roots: &[Lit], model: &Model) -> Vec<(NodeId, bool)> {
        let (_, leaves) = self.collect_cone(roots, true);
        leaves
            .into_iter()
            .map(|(n, sl)| (n, model.lit_value(sl)))
            .collect()
    }

    /// Checks whether `rel` holds over the encoded cones. When `restrict` is true, restricts
    /// solver decisions to the variables in `(rel.a, rel.b)`'s cones. On `Verdict::Refuted`, also
    /// returns the value of `rel.b` in the counterexample model.
    pub(crate) fn prove_relation(
        &mut self,
        rel: &Relation,
        budget: Budget,
        restrict: bool,
        job: &Job,
    ) -> Result<(Verdict, Option<bool>), Diagnostic> {
        match rel.kind {
            RelKind::Hold { q, r } => {
                return self.prove_hold(rel, (q, r, false), budget, restrict, job);
            }
            RelKind::Rewrite { r, d2 } => {
                return self.prove_hold(rel, (d2, r, true), budget, restrict, job);
            }
            _ => {}
        }
        let sa = self.lit(rel.a)?;
        let sb = self.lit(rel.b)?;
        self.queries += 1;
        match rel.kind {
            RelKind::Equal if sa == sb => return Ok((Verdict::Holds, None)),
            RelKind::Implies if sa == sb || sa == !self.tru() || sb == self.tru() => {
                return Ok((Verdict::Holds, None));
            }
            _ => {}
        }
        let (vars, leaves) = if restrict {
            self.collect_cone(&[rel.a, rel.b], true)
        } else {
            (Vec::new(), Vec::new())
        };
        if restrict {
            self.c.solver_mut().restrict_decisions(&vars);
            self.restricted = true;
        } else if self.restricted {
            self.c.solver_mut().lift_decisions();
            self.restricted = false;
        }
        let res = match rel.kind {
            RelKind::Implies => self.c.solver_mut().solve(&[sa, !sb], budget, job)?,
            RelKind::Hold { .. } | RelKind::Rewrite { .. } => {
                unreachable!("a hold or a rewrite is proved by `prove_hold`")
            }
            RelKind::Equal => {
                let q = self.c.differ(sa, sb);
                let r = self.c.solver_mut().solve(&[q], budget, job)?;
                self.c.solver_mut().add_clause(&[!q]);
                r
            }
        };
        Ok(match res {
            SatResult::Unsat(_) => (Verdict::Holds, None),
            SatResult::Exhausted => (Verdict::Undecided, None),
            SatResult::Sat(model) => {
                let b_val = model.lit_value(sb);
                let cex = if restrict {
                    leaves
                        .into_iter()
                        .map(|(n, sl)| (n, model.lit_value(sl)))
                        .collect()
                } else {
                    self.extract_cex(&[rel.a, rel.b], &model)
                };
                (
                    Verdict::Refuted {
                        why: format!("a counterexample over {} free signals", cex.len()),
                        cex,
                    },
                    Some(b_val),
                )
            }
        })
    }

    /// Checks the hold `(!g & !r) -> d == q` of `rel` (`g` is `rel.a`, `d` is `rel.b`): asks for
    /// `!g & !r & (d ^ q)` under the budget. With `on` (a rewrite `(g & !r) -> d2 == d`, the
    /// second literal is `d2`) it asks for `g & !r & (d ^ d2)`. An unsatisfiable answer keeps the clause that
    /// forbids it on the solver, as `Cgt_CheckImplication` does. On `Verdict::Refuted` the value
    /// returned with it is the value of `d` in the counterexample.
    fn prove_hold(
        &mut self,
        rel: &Relation,
        (q, r, on): (Lit, Lit, bool),
        budget: Budget,
        restrict: bool,
        job: &Job,
    ) -> Result<(Verdict, Option<bool>), Diagnostic> {
        let (sg, sd) = (self.lit(rel.a)?, self.lit(rel.b)?);
        let (sq, sr) = (self.lit(q)?, self.lit(r)?);
        self.queries += 1;
        let diff = self.c.differ(sd, sq);
        // The enable literal the query asks for: off for a hold, on for a rewrite.
        let ask = if on { sg } else { !sg };
        // The query is unsatisfiable by one literal: the enable the other way, `r` on, or
        // `d == q`.
        if ask == !self.tru() || sr == self.tru() || diff == !self.tru() {
            return Ok((Verdict::Holds, None));
        }
        let roots = [rel.a, rel.b, q, r];
        let (vars, leaves) = if restrict {
            self.collect_cone(&roots, true)
        } else {
            (Vec::new(), Vec::new())
        };
        if restrict {
            self.c.solver_mut().restrict_decisions(&vars);
            self.restricted = true;
        } else if self.restricted {
            self.c.solver_mut().lift_decisions();
            self.restricted = false;
        }
        let res = self.c.solver_mut().solve(&[ask, !sr, diff], budget, job)?;
        Ok(match res {
            SatResult::Unsat(_) => {
                self.c.solver_mut().add_clause(&[!ask, sr, !diff]);
                (Verdict::Holds, None)
            }
            SatResult::Exhausted => (Verdict::Undecided, None),
            SatResult::Sat(model) => {
                let d_val = model.lit_value(sd);
                let cex = if restrict {
                    leaves
                        .into_iter()
                        .map(|(n, sl)| (n, model.lit_value(sl)))
                        .collect()
                } else {
                    self.extract_cex(&roots, &model)
                };
                (
                    Verdict::Refuted {
                        why: format!("a counterexample over {} free signals", cex.len()),
                        cex,
                    },
                    Some(d_val),
                )
            }
        })
    }

    /// Checks the hold `(c & !r) -> d == q` for a cover `c` that is not built: the OR of the
    /// `cubes`, each the AND of its literals, encoded here only (a node of the solver, no node of
    /// the Bit IR). Asks for `c & !r & (d ^ q)` under the budget; unsatisfiable keeps the clause
    /// as [`SatCone::prove_relation`] does for a hold. A refutation has no counterexample (the
    /// cover search filters by simulation first).
    #[allow(
        clippy::many_single_char_names,
        reason = "the cover, the data, the flop and the control of one hold"
    )]
    pub(crate) fn prove_cover_hold(
        &mut self,
        cubes: &[Vec<Lit>],
        (d, q, r): (Lit, Lit, Lit),
        budget: Budget,
        job: &Job,
    ) -> Result<Verdict, Diagnostic> {
        let mut c = !self.tru();
        for cube in cubes {
            let mut t = self.tru();
            for &l in cube {
                let sl = self.lit(l)?;
                t = self.c.and(t, sl);
            }
            c = !self.c.and(!c, !t);
        }
        let (sd, sq, sr) = (self.lit(d)?, self.lit(q)?, self.lit(r)?);
        self.queries += 1;
        let diff = self.c.differ(sd, sq);
        if c == !self.tru() || sr == self.tru() || diff == !self.tru() {
            return Ok(Verdict::Holds);
        }
        if self.restricted {
            self.c.solver_mut().lift_decisions();
            self.restricted = false;
        }
        Ok(
            match self.c.solver_mut().solve(&[c, !sr, diff], budget, job)? {
                SatResult::Unsat(_) => {
                    self.c.solver_mut().add_clause(&[!c, sr, !diff]);
                    Verdict::Holds
                }
                SatResult::Exhausted => Verdict::Undecided,
                SatResult::Sat(_) => Verdict::Refuted {
                    why: "a value of the cut that the cover holds on and the flop does not"
                        .to_owned(),
                    cex: Vec::new(),
                },
            },
        )
    }

    /// Probes whether all `(lit, want)` targets can hold together inside the cone of `roots`.
    pub(crate) fn probe_lits(
        &mut self,
        targets: &[(Lit, bool)],
        budget: Budget,
        roots: [Lit; 2],
        restrict: bool,
        job: &Job,
    ) -> Result<Probe, Diagnostic> {
        let mut assumps = Vec::with_capacity(targets.len());
        for &(l, want) in targets {
            let sl = self.lit(l)?;
            let t = if want { sl } else { !sl };
            if t == !self.tru() {
                return Ok(Probe::Unsat);
            }
            if t != self.tru() {
                if assumps.contains(&!t) {
                    return Ok(Probe::Unsat);
                }
                if !assumps.contains(&t) {
                    assumps.push(t);
                }
            }
        }
        let leaves = if restrict {
            let (vars, leaves) = self.collect_cone(&roots, true);
            self.c.solver_mut().restrict_decisions(&vars);
            self.restricted = true;
            leaves
        } else {
            if self.restricted {
                self.c.solver_mut().lift_decisions();
                self.restricted = false;
            }
            Vec::new()
        };
        let res = self.c.solver_mut().solve(&assumps, budget, job)?;
        Ok(match res {
            SatResult::Sat(model) => Probe::Sat(if restrict {
                leaves
                    .into_iter()
                    .map(|(n, sl)| (n, model.lit_value(sl)))
                    .collect()
            } else {
                self.extract_cex(&roots, &model)
            }),
            SatResult::Unsat(_) => Probe::Unsat,
            SatResult::Exhausted => Probe::Exhausted,
        })
    }
}

/// Whether `rel` holds over the cone of its two literals in `ir`, registers and ports free:
/// `a & !b` (implication) or `a ^ b` (equality) against 0, with a fresh solver and the budget of
/// `opts`. The second value is 1 (the one relation query asked).
///
/// # Errors
/// `SYN0912` for a cone on a loop through logic, `SYN1211` if a cone node is deleted or outside
/// the module, and `KRN0002` / `KRN0003` from `job`.
pub(crate) fn prove(
    ir: &BitIr,
    rel: &Relation,
    opts: &CheckOpts,
    job: &Job,
) -> Result<(Verdict, u64), Diagnostic> {
    let mut cone = SatCone::new(ir, rel.m);
    let (verdict, _) = cone.prove_relation(rel, opts.budget, false, job)?;
    Ok((verdict, cone.queries()))
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, c, m"
)]
mod tests {
    use super::*;

    fn opts(conflicts: u64) -> CheckOpts {
        CheckOpts {
            sim_words: 4,
            budget: Budget::conflicts(conflicts),
            escalation: 0,
            members: 1,
            local: false,
            seed: 7,
        }
    }

    #[test]
    fn structural_hashing_and_constant_folding_prove_identities_with_no_conflicts() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let ab = ir.and(m, a, b, None).unwrap();
        // `ab & a` has the same function as `ab`, via a distinct node.
        let aba = ir.and(m, ab, a, None).unwrap();
        // `(a ^ b) ^ b` has the same function as `a`.
        let xab = ir.xor(m, a, b, None).unwrap();
        let xabb = ir.xor(m, xab, b, None).unwrap();
        // Constant folding on `a & !a` and `a ^ a`.
        let self_zero = ir.and(m, a, a.not(), None).unwrap();
        let xor_zero = ir.xor(m, a, a, None).unwrap();
        // Structural hashing on identical AND nodes across two literals.
        let ab_dup = ir.and(m, a, b, None).unwrap();

        let job = Job::default();
        let mut cone = SatCone::new(&ir, m);
        assert_eq!(cone.lit(self_zero).unwrap(), !cone.tru());
        assert_eq!(cone.lit(xor_zero).unwrap(), !cone.tru());
        assert_eq!(cone.lit(ab).unwrap(), cone.lit(ab_dup).unwrap());

        for (lhs, rhs) in [(ab, aba), (a, xabb), (ab, ab_dup)] {
            let rel = Relation {
                m,
                kind: RelKind::Equal,
                a: lhs,
                b: rhs,
            };
            let (v, _) = cone
                .prove_relation(&rel, Budget::conflicts(100), true, &job)
                .unwrap();
            assert_eq!(v, Verdict::Holds);
        }
        // `a != !a` refutes cleanly.
        let inv_rel = Relation {
            m,
            kind: RelKind::Equal,
            a,
            b: a.not(),
        };
        let (v, _) = cone
            .prove_relation(&inv_rel, Budget::conflicts(100), true, &job)
            .unwrap();
        assert!(matches!(v, Verdict::Refuted { .. }));
    }

    #[test]
    fn combinational_loop_is_syn0912() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let g1 = ir.and(m, a, Lit::TRUE, None).unwrap();
        let g2 = ir.and(m, g1, a, None).unwrap();
        ir.set_fanin(g1.node(), 0, g2).unwrap();
        let rel = Relation {
            m,
            kind: RelKind::Equal,
            a: g2,
            b: a,
        };
        let err = prove(&ir, &rel, &opts(100), &Job::default()).unwrap_err();
        assert_eq!(err.code().as_str(), "SYN0912");
    }

    #[test]
    fn deleted_or_other_module_node_is_syn1211() {
        let mut ir = BitIr::new();
        let m0 = ir.add_module("m0");
        let m1 = ir.add_module("m1");
        let a = ir.add_input(m0, "a", 0).unwrap();
        let b = ir.add_input(m1, "b", 0).unwrap();
        let foreign = Relation {
            m: m0,
            kind: RelKind::Equal,
            a,
            b,
        };
        let err = prove(&ir, &foreign, &opts(100), &Job::default()).unwrap_err();
        assert_eq!(err.code().as_str(), "SYN1211");
        assert!(
            err.message.contains("is not in module m0"),
            "{}",
            err.message
        );

        let dead = Lit::new(NodeId::new(9999), false);
        let missing = Relation {
            m: m0,
            kind: RelKind::Equal,
            a,
            b: dead,
        };
        let err = prove(&ir, &missing, &opts(100), &Job::default()).unwrap_err();
        assert_eq!(err.code().as_str(), "SYN1211");
    }

    #[test]
    fn restrict_decisions_batch_agrees_with_fresh_unrestricted_queries() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 1).unwrap();
        let c = ir.add_input(m, "c", 2).unwrap();
        let ab = ir.and(m, a, b, None).unwrap();
        let abc = ir.and(m, ab, c, None).unwrap();
        let ab_dup = ir.and(m, b, a, None).unwrap();
        // Build a second independent sub-cone of inputs so batch has mixed-size cones.
        let mut big = c;
        for i in 0..8u32 {
            let x = ir.add_input(m, "x", i).unwrap();
            big = ir.xor(m, big, x, None).unwrap();
        }
        let big_xor = ir.xor(m, big, ab, None).unwrap();
        let big_same = ir.xor(m, big_xor, ab_dup, None).unwrap();
        let rels = [
            Relation {
                m,
                kind: RelKind::Equal,
                a: ab,
                b: ab_dup,
            },
            Relation {
                m,
                kind: RelKind::Implies,
                a: abc,
                b: ab,
            },
            Relation {
                m,
                kind: RelKind::Equal,
                a: ab,
                b: abc,
            },
            Relation {
                m,
                kind: RelKind::Equal,
                a: big,
                b: big_same,
            },
        ];
        let job = Job::default();
        let mut batch = SatCone::new(&ir, m);
        for rel in &rels {
            let (vb, _) = batch
                .prove_relation(rel, Budget::conflicts(1000), true, &job)
                .unwrap();
            let (vf, _) = prove(&ir, rel, &opts(1000), &job).unwrap();
            assert_eq!(
                std::mem::discriminant(&vb),
                std::mem::discriminant(&vf),
                "{rel:?}"
            );
        }
    }

    #[test]
    fn probe_lits_covers_sat_unsat_and_exhausted() {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 1).unwrap();
        let ab = ir.and(m, a, b, None).unwrap();
        // Exhausted on parity mismatch at budget 0 when non-trivial XOR clauses cannot unit-conflict.
        let mut p1 = a;
        let mut p2 = a;
        let mut xs = Vec::new();
        for i in 0..8u32 {
            let x = ir.add_input(m, "px", i).unwrap();
            xs.push(x);
            p1 = ir.xor(m, p1, x, None).unwrap();
        }
        for &x in xs.iter().rev() {
            p2 = ir.xor(m, p2, x, None).unwrap();
        }
        let mut cone = SatCone::new(&ir, m);
        let job = Job::default();
        // Sat: `ab == 1` forces `a = 1, b = 1`.
        let Probe::Sat(cex) = cone
            .probe_lits(&[(ab, true)], Budget::conflicts(100), [ab, b], true, &job)
            .unwrap()
        else {
            panic!("expected Sat");
        };
        assert_eq!(cex, vec![(b.node(), true), (a.node(), true)]);
        // Unsat: `ab == 1` and `b == 0` cannot both hold.
        assert!(matches!(
            cone.probe_lits(
                &[(ab, true), (b, false)],
                Budget::conflicts(100),
                [ab, b],
                true,
                &job,
            )
            .unwrap(),
            Probe::Unsat
        ));
        // `p1 == 1` and `p2 == 0` is UNSAT, requiring search above 0 conflicts.
        assert!(matches!(
            cone.probe_lits(
                &[(p1, true), (p2, false)],
                Budget::conflicts(0),
                [p1, p2],
                true,
                &job,
            )
            .unwrap(),
            Probe::Exhausted
        ));
    }
}
