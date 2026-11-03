//! The own split certificate checker.
//!
//! It decides the obligations of the reference checker certifaiger \[@certifaiger-repo\]
//! \[@yu-cav21\] for a model and a witness without constraint, justice and fairness sections,
//! split per claim. The witness maps to the model by the default mapping of the reference
//! checker: its first inputs and latches are the model's, in order (a witness with another
//! mapping is refused). With `K` the shared latches and both circuits evaluated at the shared
//! inputs and latches:
//!
//! | Obligation | Claim | How |
//! |---|---|---|
//! | `Reset` | per shared latch `j`: a witness reset value is the model's | constants, no SAT |
//! | `Transition` | per shared latch `j`: the witness next state equals the model's | SAT, or the structural shortcut |
//! | `Safety` | per model property `i`: the witness properties imply it | SAT with a cut hypothesis |
//! | `Base` | per witness property `j`: it holds in every reset state | SAT |
//! | `Inductive` | per witness property `j`: it holds after one step from a state where all hold | SAT with a cut hypothesis |
//!
//! A property is a bad-state literal (or an output of a file without bad states) that must
//! be 0. Each obligation of the reference checker is an implication with a fixed antecedent
//! and a conjunction as consequent, so it holds exactly when every claim of it holds.
//!
//! Extensions (trusted, owner decision 22; their soundness proof is #617's):
//!
//! - Hypothesis cut: `Safety` and `Inductive` claims assume only the witness properties
//!   whose support (inputs and latches at the first step) lies in the support of the claim.
//!   A smaller hypothesis can only make a claim fail. A claim that fails with the cut is
//!   checked again with every property connected to it through shared support (the closure);
//!   only a failure there rejects the certificate.
//! - Chunking: up to `chunk` claims of one obligation in one CNF, as the disjunction of their
//!   violations. A satisfiable chunk is checked again claim by claim.
//! - Structural shortcut: a `Transition` claim whose two next-state cones are the same gates
//!   over the same shared variables holds without SAT.
//!
//! New obligation kinds (the block obligations of the datapath hints, #828) are a new
//! [`Kind`] with a planner in [`check`] that yields claims and an encoder arm in
//! `Ctx::solve`; the pool, the chunking and the report take them as they are.
#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "w and m are the witness and the model throughout, as in the reference checker"
)]

use std::collections::{HashMap, HashSet};
use std::hash::BuildHasherDefault;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use rustc_hash::FxHasher;

use crate::aiger::{Aig, Lit, Node, ReadError};
use crate::solver::{Answer, Cnf, SolveError, Solver};

type FxMap<K, V> = HashMap<K, V, BuildHasherDefault<FxHasher>>;
type FxSet<K> = HashSet<K, BuildHasherDefault<FxHasher>>;

/// An obligation of the reference checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// The witness starts where the model starts.
    Reset,
    /// The witness follows the transition of the model.
    Transition,
    /// The witness properties imply the model properties.
    Safety,
    /// The witness properties hold in the reset states.
    Base,
    /// The witness properties are inductive.
    Inductive,
}

impl Kind {
    /// The name the reference checker prints.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Reset => "Reset",
            Self::Transition => "Transition",
            Self::Safety => "Safety",
            Self::Base => "Base",
            Self::Inductive => "Inductive",
        }
    }
}

/// One claim: an obligation and the latch or property it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Claim {
    /// The obligation.
    pub kind: Kind,
    /// The shared latch (`Reset`, `Transition`), model property (`Safety`) or witness
    /// property (`Base`, `Inductive`).
    pub index: u32,
}

/// Options of a check.
#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    /// Worker threads (at least one).
    pub threads: usize,
    /// Claims per CNF (at least one).
    pub chunk: usize,
    /// Use the structural shortcut for `Transition`.
    pub structural: bool,
    /// Set by the caller to stop the check.
    pub cancel: Option<&'a AtomicBool>,
}

impl Default for Options<'_> {
    fn default() -> Self {
        Self {
            threads: 1,
            chunk: 64,
            structural: true,
            cancel: None,
        }
    }
}

/// Counts of a check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    /// Claims per obligation, in the order of [`Kind`].
    pub claims: [u64; 5],
    /// `Transition` claims discharged by the structural shortcut.
    pub structural: u64,
    /// SAT calls (each with a checked proof when unsatisfiable).
    pub sat_calls: u64,
    /// Claims checked again with the closure hypothesis.
    pub closure_calls: u64,
    /// Bytes held by the two circuits and the support index.
    pub model_bytes: u64,
}

/// The result of a check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    /// The claims that fail, in obligation and index order. Empty: the certificate is
    /// accepted.
    pub failed: Vec<Claim>,
    /// Counts.
    pub stats: Stats,
}

impl Report {
    /// The certificate is accepted.
    #[must_use]
    pub fn accepted(&self) -> bool {
        self.failed.is_empty()
    }

    /// The obligations that fail, each once, in order.
    #[must_use]
    pub fn failed_kinds(&self) -> Vec<Kind> {
        let mut k: Vec<Kind> = self.failed.iter().map(|c| c.kind).collect();
        k.dedup();
        k
    }
}

/// Why a check did not decide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckError {
    /// The model is not read.
    Model(ReadError),
    /// The witness is not read.
    Witness(ReadError),
    /// The witness names a mapping other than the default one.
    Mapping,
    /// A SAT call gave no answer.
    Solve(SolveError),
    /// The caller cancelled the check.
    Cancelled,
}

impl std::fmt::Display for CheckError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Model(e) => write!(f, "model: {e}"),
            Self::Witness(e) => write!(f, "witness: {e}"),
            Self::Mapping => write!(
                f,
                "witness: a mapping other than the default one (a `=` symbol or a MAPPING comment)"
            ),
            Self::Solve(e) => write!(f, "{e}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

fn read_file(p: &Path) -> Result<Aig, ReadError> {
    let f = std::fs::File::open(p).map_err(|e| ReadError::Io(e.to_string()))?;
    crate::aiger::read(std::io::BufReader::with_capacity(1 << 16, f))
}

/// Checks the certificate `witness` of `model` from files.
///
/// # Errors
///
/// [`CheckError`] when a file is not read, the mapping is not the default one, a SAT call
/// gives no answer, or the check is cancelled.
pub fn check_files(
    model: &Path,
    witness: &Path,
    solver: &dyn Solver,
    opts: &Options<'_>,
) -> Result<Report, CheckError> {
    let m = read_file(model).map_err(CheckError::Model)?;
    let w = read_file(witness).map_err(CheckError::Witness)?;
    check(&m, &w, solver, opts)
}

/// The two circuits and the shared part.
struct Pair<'a> {
    w: &'a Aig,
    m: &'a Aig,
    shared_inputs: u32,
    shared_latches: u32,
}

const W: u8 = 0;
const M: u8 = 1;

impl Pair<'_> {
    fn aig(&self, c: u8) -> &Aig {
        if c == W { self.w } else { self.m }
    }

    /// The canonical variable of a model variable: a shared input or latch is the witness's.
    fn canon(&self, c: u8, v: u32) -> (u8, u32) {
        if c == M {
            match self.m.kind(v) {
                Node::Input(i) if i < self.shared_inputs => return (W, 1 + i),
                Node::Latch(j) if j < self.shared_latches => return (W, self.w.first_latch() + j),
                _ => {}
            }
        }
        (c, v)
    }
}

/// The support of every witness property, and an index of them.
struct Supports {
    off: Vec<u32>,
    vars: Vec<u32>,
    /// Properties with an empty support (constants): always in the hypothesis.
    empty: Vec<u32>,
    /// For each witness leaf variable, the properties whose support holds it (CSR).
    by_var_off: Vec<u32>,
    by_var: Vec<u32>,
}

impl Supports {
    fn of(&self, k: u32) -> &[u32] {
        let a = self.off[k as usize] as usize;
        let b = self.off[k as usize + 1] as usize;
        &self.vars[a..b]
    }

    fn holding(&self, v: u32) -> &[u32] {
        let a = self.by_var_off[v as usize] as usize;
        let b = self.by_var_off[v as usize + 1] as usize;
        &self.by_var[a..b]
    }

    fn build(w: &Aig) -> Self {
        let mut off = vec![0u32];
        let mut vars = Vec::new();
        let mut empty = Vec::new();
        let mut seen: FxSet<u32> = FxSet::default();
        let mut stack = Vec::new();
        let leaves = w.first_and();
        for (k, &p) in w.props.iter().enumerate() {
            seen.clear();
            let start = vars.len();
            stack.push(p >> 1);
            while let Some(v) = stack.pop() {
                if v == 0 || !seen.insert(v) {
                    continue;
                }
                if let Node::And(a) = w.kind(v) {
                    let [x, y] = w.ands[a as usize];
                    stack.push(x >> 1);
                    stack.push(y >> 1);
                } else {
                    vars.push(v);
                }
            }
            vars[start..].sort_unstable();
            if vars.len() == start {
                empty.push(u32::try_from(k).unwrap_or(u32::MAX));
            }
            off.push(u32::try_from(vars.len()).unwrap_or(u32::MAX));
        }
        // The inverted index, sized by the leaves of the witness.
        let mut count = vec![0u32; leaves as usize + 1];
        for &v in &vars {
            count[v as usize + 1] += 1;
        }
        for i in 1..count.len() {
            count[i] += count[i - 1];
        }
        let by_var_off = count.clone();
        let mut by_var = vec![0u32; vars.len()];
        for k in 0..w.props.len() {
            for &v in &vars[off[k] as usize..off[k + 1] as usize] {
                let at = &mut count[v as usize];
                by_var[*at as usize] = u32::try_from(k).unwrap_or(u32::MAX);
                *at += 1;
            }
        }
        Self {
            off,
            vars,
            empty,
            by_var_off,
            by_var,
        }
    }

    fn bytes(&self) -> usize {
        4 * (self.off.capacity()
            + self.vars.capacity()
            + self.empty.capacity()
            + self.by_var_off.capacity()
            + self.by_var.capacity())
    }

    /// The cut: properties whose support lies in `t`.
    fn cut(&self, t: &FxSet<u32>) -> Vec<u32> {
        let mut h: Vec<u32> = self.empty.clone();
        for &v in t {
            for &k in self.holding(v) {
                if self.of(k).first() == Some(&v) && self.of(k).iter().all(|x| t.contains(x)) {
                    h.push(k);
                }
            }
        }
        h.sort_unstable();
        h.dedup();
        h
    }

    /// The closure: properties connected to `t` through shared support.
    fn closure(&self, t: &FxSet<u32>) -> Vec<u32> {
        let mut seen_v: FxSet<u32> = t.clone();
        let mut todo: Vec<u32> = t.iter().copied().collect();
        let mut h: FxSet<u32> = self.empty.iter().copied().collect();
        while let Some(v) = todo.pop() {
            for &k in self.holding(v) {
                if h.insert(k) {
                    for &x in self.of(k) {
                        if seen_v.insert(x) {
                            todo.push(x);
                        }
                    }
                }
            }
        }
        let mut h: Vec<u32> = h.into_iter().collect();
        h.sort_unstable();
        h
    }
}

/// How the hypothesis of a claim is chosen.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hyp {
    Cut,
    Closure,
}

/// The CNF of one unit of work.
struct Enc<'a> {
    p: &'a Pair<'a>,
    /// Witness latches at the first step take their reset values (`Base`).
    reset: bool,
    map: FxMap<u64, i32>,
    cnf: Cnf,
    /// Witness leaf variables at the first step met so far.
    leaves: FxSet<u32>,
    track: bool,
}

const TRUE: i32 = 1;

fn key(c: u8, frame: u8, v: u32) -> u64 {
    (u64::from(c) << 40) | (u64::from(frame) << 32) | u64::from(v)
}

impl<'a> Enc<'a> {
    fn new(p: &'a Pair<'a>, reset: bool) -> Self {
        let mut cnf = Cnf {
            vars: 1,
            ..Cnf::default()
        };
        cnf.clause(&[TRUE]);
        Self {
            p,
            reset,
            map: FxMap::default(),
            cnf,
            leaves: FxSet::default(),
            track: true,
        }
    }

    fn fresh(&mut self) -> i32 {
        self.cnf.vars += 1;
        i32::try_from(self.cnf.vars).unwrap_or(i32::MAX)
    }

    fn and(&mut self, a: i32, b: i32) -> i32 {
        if a == -TRUE || b == -TRUE || a == -b {
            return -TRUE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if b == TRUE {
            return a;
        }
        let x = self.fresh();
        self.cnf.clause(&[-x, a]);
        self.cnf.clause(&[-x, b]);
        self.cnf.clause(&[x, -a, -b]);
        x
    }

    fn xor(&mut self, a: i32, b: i32) -> i32 {
        if a == b {
            return -TRUE;
        }
        if a == -b {
            return TRUE;
        }
        if a.abs() == TRUE {
            return if a == TRUE { -b } else { b };
        }
        if b.abs() == TRUE {
            return if b == TRUE { -a } else { a };
        }
        let x = self.fresh();
        self.cnf.clause(&[-x, a, b]);
        self.cnf.clause(&[-x, -a, -b]);
        self.cnf.clause(&[x, -a, b]);
        self.cnf.clause(&[x, a, -b]);
        x
    }

    /// The CNF literal of AIGER literal `l` of circuit `c` at step `frame`.
    fn lit(&mut self, c: u8, frame: u8, l: Lit) -> i32 {
        let v = self.var(c, frame, l >> 1);
        if l & 1 == 1 { -v } else { v }
    }

    /// The leaf value of a variable that has no operands at this step, if any.
    fn leaf(&mut self, c: u8, frame: u8, v: u32) -> Option<i32> {
        let p = self.p;
        match p.aig(c).kind(v) {
            Node::Const => Some(-TRUE),
            Node::Input(_) => Some(self.fresh_leaf(c, frame, v)),
            Node::Latch(j) if frame == 0 => {
                if c == W && self.reset {
                    let r = p.w.latches[j as usize].reset;
                    if r < 2 {
                        return Some(if r == 1 { TRUE } else { -TRUE });
                    }
                }
                Some(self.fresh_leaf(c, frame, v))
            }
            _ => None,
        }
    }

    fn fresh_leaf(&mut self, c: u8, frame: u8, v: u32) -> i32 {
        if self.track && c == W && frame == 0 {
            self.leaves.insert(v);
        }
        self.fresh()
    }

    /// The operands of a non-leaf: gate operands at the same step, or the next state at the
    /// step before for a latch at step 1.
    fn operands(&self, c: u8, frame: u8, v: u32) -> (u8, [Lit; 2], usize) {
        let a = self.p.aig(c);
        match a.kind(v) {
            Node::And(k) => (frame, a.ands[k as usize], 2),
            Node::Latch(j) => (frame - 1, [a.latches[j as usize].next, 0], 1),
            _ => (frame, [0, 0], 0),
        }
    }

    fn var(&mut self, c0: u8, f0: u8, v0: u32) -> i32 {
        let (c0, v0) = self.p.canon(c0, v0);
        if let Some(&x) = self.map.get(&key(c0, f0, v0)) {
            return x;
        }
        let mut stack = vec![(c0, f0, v0)];
        while let Some(&(c, f, v)) = stack.last() {
            let k = key(c, f, v);
            if self.map.contains_key(&k) {
                stack.pop();
                continue;
            }
            if let Some(x) = self.leaf(c, f, v) {
                self.map.insert(k, x);
                stack.pop();
                continue;
            }
            let (fo, ops, n) = self.operands(c, f, v);
            let mut vals = [0i32; 2];
            let mut ready = true;
            for (i, &o) in ops.iter().take(n).enumerate() {
                let (oc, ov) = self.p.canon(c, o >> 1);
                if let Some(&x) = self.map.get(&key(oc, fo, ov)) {
                    vals[i] = if o & 1 == 1 { -x } else { x };
                } else {
                    ready = false;
                    stack.push((oc, fo, ov));
                }
            }
            if ready {
                let x = if n == 2 {
                    self.and(vals[0], vals[1])
                } else {
                    vals[0]
                };
                self.map.insert(k, x);
                stack.pop();
            }
        }
        self.map[&key(c0, f0, v0)]
    }
}

/// Whether the cones of witness literal `lw` and model literal `lm` are the same gates over
/// the same shared variables (the structural shortcut).
fn same_structure(p: &Pair<'_>, lw: Lit, lm: Lit) -> bool {
    if lw & 1 != lm & 1 {
        return false;
    }
    let mut memo: FxSet<(u32, u32)> = FxSet::default();
    let mut stack = vec![(lw >> 1, lm >> 1)];
    while let Some((vw, vm)) = stack.pop() {
        if !memo.insert((vw, vm)) {
            continue;
        }
        match (p.w.kind(vw), p.m.kind(vm)) {
            (Node::Const, Node::Const) => {}
            (Node::And(a), Node::And(b)) => {
                let [a0, a1] = p.w.ands[a as usize];
                let [b0, b1] = p.m.ands[b as usize];
                if a0 & 1 != b0 & 1 || a1 & 1 != b1 & 1 {
                    return false;
                }
                stack.push((a0 >> 1, b0 >> 1));
                stack.push((a1 >> 1, b1 >> 1));
            }
            (Node::Input(_) | Node::Latch(_), Node::Input(_) | Node::Latch(_)) => {
                if p.canon(M, vm) != (W, vw) {
                    return false;
                }
            }
            _ => return false,
        }
    }
    true
}

/// A chunk of claims of one obligation.
struct Unit {
    kind: Kind,
    claims: Vec<u32>,
}

struct Ctx<'a> {
    p: Pair<'a>,
    sup: Supports,
    solver: &'a dyn Solver,
}

impl Ctx<'_> {
    /// Encodes and solves `claims` of `kind` with hypothesis `hyp`.
    fn solve(
        &self,
        kind: Kind,
        claims: &[u32],
        hyp: Hyp,
        slot: usize,
    ) -> Result<Answer, SolveError> {
        let p = &self.p;
        let mut e = Enc::new(p, kind == Kind::Base);
        let mut viol = Vec::with_capacity(claims.len());
        for &i in claims {
            let x = match kind {
                Kind::Transition => {
                    let j = i as usize;
                    let a = e.lit(W, 0, p.w.latches[j].next);
                    let b = e.lit(M, 0, p.m.latches[j].next);
                    e.xor(a, b)
                }
                Kind::Safety => e.lit(M, 0, p.m.props[i as usize]),
                Kind::Base => e.lit(W, 0, p.w.props[i as usize]),
                Kind::Inductive => e.lit(W, 1, p.w.props[i as usize]),
                Kind::Reset => -TRUE,
            };
            viol.push(x);
        }
        if matches!(kind, Kind::Safety | Kind::Inductive) {
            e.track = false;
            let t = std::mem::take(&mut e.leaves);
            let h = match hyp {
                Hyp::Cut => self.sup.cut(&t),
                Hyp::Closure => self.sup.closure(&t),
            };
            for k in h {
                let x = e.lit(W, 0, p.w.props[k as usize]);
                e.cnf.clause(&[-x]);
            }
        }
        viol.retain(|&x| x != -TRUE);
        if viol.is_empty() {
            return Ok(Answer::Unsat);
        }
        e.cnf.clause(&viol);
        self.solver.solve(&e.cnf, slot)
    }

    /// The failing claims of a unit.
    fn run(&self, u: &Unit, slot: usize, stats: &Mutex<Stats>) -> Result<Vec<u32>, SolveError> {
        let count = |sat: u64, clo: u64| {
            if let Ok(mut s) = stats.lock() {
                s.sat_calls += sat;
                s.closure_calls += clo;
            }
        };
        count(1, 0);
        if self.solve(u.kind, &u.claims, Hyp::Cut, slot)? == Answer::Unsat {
            return Ok(Vec::new());
        }
        let hyp_kind = matches!(u.kind, Kind::Safety | Kind::Inductive);
        let mut failed = Vec::new();
        for &c in &u.claims {
            if u.claims.len() > 1 {
                count(1, 0);
                if self.solve(u.kind, &[c], Hyp::Cut, slot)? == Answer::Unsat {
                    continue;
                }
            }
            if hyp_kind {
                count(1, 1);
                if self.solve(u.kind, &[c], Hyp::Closure, slot)? == Answer::Unsat {
                    continue;
                }
            }
            failed.push(c);
        }
        Ok(failed)
    }
}

type Slot = Mutex<Option<Result<Vec<u32>, CheckError>>>;

/// Runs the units on `opts.threads` workers; each result goes to the slot of its unit.
fn run_pool(ctx: &Ctx<'_>, units: &[Unit], opts: &Options<'_>) -> (Vec<Slot>, Stats) {
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let shared_stats = Mutex::new(Stats::default());
    let results: Vec<Slot> = (0..units.len()).map(|_| Mutex::new(None)).collect();
    let threads = opts.threads.max(1).min(units.len().max(1));
    #[allow(
        clippy::disallowed_methods,
        reason = "results go to the slot of their unit, so they do not depend on the thread \
                  count or the order in which threads finish; sc_kernel is out of reach of \
                  this closed crate"
    )]
    std::thread::scope(|s| {
        for slot in 0..threads {
            let (ctx, units, next, stop, results, st) =
                (&ctx, &units, &next, &stop, &results, &shared_stats);
            s.spawn(move || {
                loop {
                    if stop.load(Ordering::Relaxed) {
                        return;
                    }
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(u) = units.get(i) else { return };
                    let r = if opts.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                        Err(CheckError::Cancelled)
                    } else {
                        ctx.run(u, slot, st).map_err(CheckError::Solve)
                    };
                    if r.is_err() {
                        stop.store(true, Ordering::Relaxed);
                    }
                    if let Ok(mut g) = results[i].lock() {
                        *g = Some(r);
                    }
                }
            });
        }
    });
    (results, shared_stats.into_inner().unwrap_or_default())
}

/// Checks the certificate `w` of model `m`.
///
/// Work: the claims of all obligations in chunks, in parallel on `opts.threads` workers; the
/// failing claims come in obligation and index order whatever the thread count. Memory: the
/// two circuits, the support index of the witness properties (one entry per property and
/// support variable), and per worker the CNF of one chunk (bounded by the cones of its
/// claims and their hypothesis).
///
/// # Errors
///
/// [`CheckError::Mapping`] for a witness with a mapping other than the default one,
/// [`CheckError::Solve`] for a SAT call without an answer (the first in input order), and
/// [`CheckError::Cancelled`].
pub fn check(
    m: &Aig,
    w: &Aig,
    solver: &dyn Solver,
    opts: &Options<'_>,
) -> Result<Report, CheckError> {
    if w.mapping_mark {
        return Err(CheckError::Mapping);
    }
    let p = Pair {
        w,
        m,
        shared_inputs: w.inputs.min(m.inputs),
        shared_latches: w.latch_count().min(m.latch_count()),
    };
    let mut stats = Stats::default();
    let mut failed = Vec::new();

    // Reset: constants only. The model's shared latches are distinct variables, so its
    // reset is satisfiable; a witness reset constant must be forced by the model's.
    for j in 0..p.shared_latches {
        let rw = w.latches[j as usize].reset;
        let rm = m.latches[j as usize].reset;
        if rw < 2 && rm != rw {
            failed.push(Claim {
                kind: Kind::Reset,
                index: j,
            });
        }
    }
    stats.claims[0] = u64::from(p.shared_latches);

    let mut units = Vec::new();
    let chunk = opts.chunk.max(1);
    let plan = |kind: Kind, claims: Vec<u32>, units: &mut Vec<Unit>| {
        for c in claims.chunks(chunk) {
            units.push(Unit {
                kind,
                claims: c.to_vec(),
            });
        }
    };
    let mut trans = Vec::new();
    for j in 0..p.shared_latches {
        let (a, b) = (w.latches[j as usize].next, m.latches[j as usize].next);
        if opts.structural && same_structure(&p, a, b) {
            stats.structural += 1;
        } else {
            trans.push(j);
        }
    }
    stats.claims[1] = u64::from(p.shared_latches);
    plan(Kind::Transition, trans, &mut units);
    let n_mp = u32::try_from(m.props.len()).unwrap_or(u32::MAX);
    let n_wp = u32::try_from(w.props.len()).unwrap_or(u32::MAX);
    stats.claims[2] = u64::from(n_mp);
    stats.claims[3] = u64::from(n_wp);
    stats.claims[4] = u64::from(n_wp);
    plan(Kind::Safety, (0..n_mp).collect(), &mut units);
    plan(Kind::Base, (0..n_wp).collect(), &mut units);
    plan(Kind::Inductive, (0..n_wp).collect(), &mut units);

    let sup = Supports::build(w);
    stats.model_bytes = (m.heap_bytes() + w.heap_bytes() + sup.bytes()) as u64;
    let ctx = Ctx { p, sup, solver };
    let (results, run_stats) = run_pool(&ctx, &units, opts);
    let mut first_err = None;
    let mut skipped = false;
    for (u, r) in units.iter().zip(results) {
        match r.into_inner().ok().flatten() {
            Some(Ok(f)) => failed.extend(f.into_iter().map(|index| Claim {
                kind: u.kind,
                index,
            })),
            Some(Err(e)) => {
                first_err.get_or_insert(e);
            }
            // Skipped after an error or a cancellation.
            None => skipped = true,
        }
    }
    if let Some(e) = first_err {
        return Err(e);
    }
    if skipped {
        return Err(CheckError::Cancelled);
    }
    stats.sat_calls = run_stats.sat_calls;
    stats.closure_calls = run_stats.closure_calls;
    failed.sort_unstable();
    Ok(Report { failed, stats })
}
