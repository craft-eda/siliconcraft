//! The decomposed proof of the outputs: a register correspondence that is proved by induction,
//! then one combinational check per group of outputs.
//!
//! The whole-model run of rIC3 has to find an inductive strengthening of the miter of both
//! designs at once, which fails on a design of the size of a core. The state pairs of the miter
//! (equalities between a register of the RTL and the register of the netlist that carries its
//! name) give that strengthening, but only when the checker finds them to be invariants itself.
//! This module proves them one cone at a time, with the method of signal correspondence by
//! induction (van Eijk, "Sequential equivalence checking based on structural similarities", 2000),
//! the greatest fixed point of a set of candidate invariants that loses every candidate which is
//! not inductive (the Houdini scheme of Flanagan and Leino, FME 2001), and the cut into small
//! checks of Mishchenko et al., "Scalable and scalably-verifiable sequential synthesis", ICCAD
//! 2008:
//!
//! 1. Let `S` be the set of candidate pairs (the bad-state properties of the model that are state
//!    pairs). Random simulation has already dropped the pairs that are false in a run.
//! 2. **Base.** Every property (pairs and outputs) is checked in the first two steps from the
//!    initial states of the model (the frames 0 and 1, free initial values and all inputs free).
//!    A pair that fails there is dropped. An output that fails there is not decided here.
//! 3. **Step.** For a group of pairs, a combinational model has the registers of frame 0 as free
//!    inputs, assumes the pairs of `S` that read a register of the cone of the group, lets the
//!    registers take their next-state value (frame 1), and asks for a state where a pair of the
//!    group is violated. If there is none, the group holds. A group that has one is split until
//!    the pair that fails is alone, and that pair is dropped. The step is run again with the
//!    smaller `S` until a run drops nothing: `S` is then inductive, since every pair of `S`
//!    holds in frame 1 when all pairs of `S` hold in frame 0 (the greatest fixed point of the
//!    correspondence).
//! 4. **Outputs.** An output holds when its bad-state property is unreachable in a state where
//!    the pairs of `S` that its cone reads hold, and it holds in the frames 0 and 1 from the
//!    initial states (the base).
//!
//! The argument: the base shows that every property holds in the frames 0 and 1 of every run
//! from an initial state. The step shows, for every state and input in which `S` holds, that
//! `S` holds in the next state and every output holds in this one. By induction from frame 1,
//! `S` and the outputs hold in every frame. A latch whose next-state function is a constant
//! (the first-step flag that `$initstate` becomes) has that constant in every frame from 1 on,
//! so the step may fix it there; it is a claim about frames from 1 on only, which is why the base
//! covers the frames 0 and 1. Assuming only the pairs that touch the cone (a subset of `S`) is a
//! weaker hypothesis and cannot make a step proof wrong. A pair that is dropped because a check
//! timed out or failed costs coverage, never soundness, and an output that is not decided here
//! stays with the whole-model run. Registers that are in no pair stay free inputs of the step
//! model: an output or a pair that depends on one of them fails the step and is not decided here.
//!
//! The decision of every check is made by an external engine on a model with no latch and one
//! bad-state property; this module only builds the models. The step checks of the pairs and of
//! the outputs are decided by ABC (`proc::abc_sat`: `strash; sat` on the miter, `[sec] cone_engine`);
//! the base checks, the whole-model run and the runs for single outputs are decided by rIC3
//! (`proc::ric3_engine`, the `kind` engine for the base).

#![allow(
    clippy::many_single_char_names,
    reason = "literals of gates are a, b, x, y in the formulas of the module"
)]

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use super::sim::Aig;
use super::verdict::Ric3;
use super::{Clock, Model, par_map, proc};

/// Set when ABC could not be started, so that the message is printed once.
static ABC_FAILED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// A check that takes longer than this keeps its model in the work folder.
const SLOW: Duration = Duration::from_secs(10);

const FALSE: u32 = 0;
const TRUE: u32 = 1;

/// An AND graph that merges equal gates. Variable `v` (literal `2v`) is `nodes[v - 1]`: `None`
/// is an input, `Some((a, b))` the AND of two literals.
#[derive(Default)]
struct Builder {
    nodes: Vec<Option<(u32, u32)>>,
    hash: HashMap<(u32, u32), u32>,
}

impl Builder {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a model has fewer than 2^31 nodes"
    )]
    fn input(&mut self) -> u32 {
        self.nodes.push(None);
        2 * self.nodes.len() as u32
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "a model has fewer than 2^31 nodes"
    )]
    fn and(&mut self, a: u32, b: u32) -> u32 {
        if a == FALSE || b == FALSE || a == b ^ 1 {
            return FALSE;
        }
        if a == TRUE || a == b {
            return b;
        }
        if b == TRUE {
            return a;
        }
        let key = (a.max(b), a.min(b));
        if let Some(&l) = self.hash.get(&key) {
            return l;
        }
        self.nodes.push(Some(key));
        let l = 2 * self.nodes.len() as u32;
        self.hash.insert(key, l);
        l
    }

    fn or(&mut self, a: u32, b: u32) -> u32 {
        self.and(a ^ 1, b ^ 1) ^ 1
    }

    /// The value of `lit` when the input variables of `inputs` (in the order of the model that
    /// `write` made) have the values `values`; an input that is not in the list is false.
    fn eval(&self, lit: u32, inputs: &[u32], values: &[bool]) -> bool {
        let given: HashMap<u32, bool> =
            inputs.iter().copied().zip(values.iter().copied()).collect();
        let mut memo: HashMap<u32, bool> = HashMap::new();
        let mut stack = vec![lit >> 1];
        while let Some(&v) = stack.last() {
            if v == 0 || memo.contains_key(&v) {
                stack.pop();
                continue;
            }
            match self.nodes[v as usize - 1] {
                None => {
                    memo.insert(v, given.get(&v).copied().unwrap_or(false));
                    stack.pop();
                }
                Some((a, b)) => {
                    let get = |m: &HashMap<u32, bool>, l: u32| {
                        if l < 2 {
                            Some(l == TRUE)
                        } else {
                            m.get(&(l >> 1)).map(|x| x ^ (l & 1 == 1))
                        }
                    };
                    match (get(&memo, a), get(&memo, b)) {
                        (Some(x), Some(y)) => {
                            memo.insert(v, x & y);
                            stack.pop();
                        }
                        (x, y) => {
                            if x.is_none() {
                                stack.push(a >> 1);
                            }
                            if y.is_none() {
                                stack.push(b >> 1);
                            }
                        }
                    }
                }
            }
        }
        if lit < 2 {
            lit == TRUE
        } else {
            memo[&(lit >> 1)] ^ (lit & 1 == 1)
        }
    }

    /// The binary AIGER model with the one bad-state property `bad`: only the gates `bad`
    /// reads, inputs first, and the input variables in the order of the model.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a model has fewer than 2^31 nodes"
    )]
    fn write(&self, bad: u32) -> (Vec<u8>, Vec<u32>) {
        let mut used = vec![false; self.nodes.len() + 1];
        let mut stack = vec![bad >> 1];
        while let Some(v) = stack.pop() {
            if v == 0 || used[v as usize] {
                continue;
            }
            used[v as usize] = true;
            if let Some((a, b)) = self.nodes[v as usize - 1] {
                stack.push(a >> 1);
                stack.push(b >> 1);
            }
        }
        let mut new = vec![0u32; self.nodes.len() + 1];
        let (mut n_in, mut n_and) = (0u32, 0u32);
        let mut input_vars = Vec::new();
        for v in 1..=self.nodes.len() {
            if used[v] && self.nodes[v - 1].is_none() {
                n_in += 1;
                new[v] = n_in;
                input_vars.push(v as u32);
            }
        }
        for v in 1..=self.nodes.len() {
            if used[v] && self.nodes[v - 1].is_some() {
                n_and += 1;
                new[v] = n_in + n_and;
            }
        }
        let lit = |l: u32| 2 * new[(l >> 1) as usize] + (l & 1);
        let mut out =
            format!("aig {} {n_in} 0 0 {n_and} 1\n{}\n", n_in + n_and, lit(bad)).into_bytes();
        for v in 1..=self.nodes.len() {
            let Some((a, b)) = self.nodes[v - 1].filter(|_| used[v]) else {
                continue;
            };
            let lhs = 2 * new[v];
            let (hi, lo) = (lit(a).max(lit(b)), lit(a).min(lit(b)));
            for mut d in [lhs - hi, hi - lo] {
                while d >= 0x80 {
                    out.push((d & 0x7f) as u8 | 0x80);
                    d >>= 7;
                }
                out.push(d as u8);
            }
        }
        (out, input_vars)
    }
}

/// Where frame 0 of an unrolled model starts.
enum Start<'a> {
    /// The initial states of the model: a latch has its initial value, or a free input.
    Init,
    /// Any state in which the latches of the map have their constant: a latch is a free input.
    Step(&'a BTreeMap<usize, bool>),
}

/// The model `aig` unrolled over two frames into a `Builder`. Frame 0 starts at `start`, the
/// latches of frame 1 are the next-state functions of frame 0, and every input of every frame is
/// a free input of the builder.
struct Unroll<'a> {
    aig: &'a Aig,
    b: Builder,
    start: Start<'a>,
    memo: [HashMap<u32, u32>; 2],
    inputs: HashMap<(usize, u32), u32>,
    free: HashMap<usize, u32>,
    /// The latches of frame 0 that were read, with their input.
    touched: BTreeSet<usize>,
}

impl<'a> Unroll<'a> {
    fn new(aig: &'a Aig, start: Start<'a>) -> Self {
        Unroll {
            aig,
            b: Builder::default(),
            start,
            memo: [HashMap::new(), HashMap::new()],
            inputs: HashMap::new(),
            free: HashMap::new(),
            touched: BTreeSet::new(),
        }
    }

    fn lit(&mut self, frame: usize, l: u32) -> u32 {
        if l < 2 {
            return l;
        }
        self.var(frame, l >> 1) ^ (l & 1)
    }

    fn latch(&mut self, frame: usize, j: usize) -> u32 {
        if frame > 0 {
            let next = self.aig.latches[j].0;
            return self.lit(frame - 1, next);
        }
        self.touched.insert(j);
        match &self.start {
            Start::Init => {
                if let Some(v) = self.aig.latches[j].1 {
                    return u32::from(v);
                }
            }
            Start::Step(flags) => {
                if let Some(&c) = flags.get(&j) {
                    return u32::from(c);
                }
            }
        }
        if let Some(&l) = self.free.get(&j) {
            return l;
        }
        let l = self.b.input();
        self.free.insert(j, l);
        l
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "a model has fewer than 2^31 nodes"
    )]
    fn var(&mut self, frame: usize, v: u32) -> u32 {
        if let Some(&x) = self.memo[frame].get(&v) {
            return x;
        }
        let n_in = self.aig.inputs as u32;
        let and_base = n_in + 1 + self.aig.latches.len() as u32;
        let mut stack = vec![v];
        while let Some(&t) = stack.last() {
            if self.memo[frame].contains_key(&t) {
                stack.pop();
                continue;
            }
            let x = if t <= n_in {
                if let Some(&l) = self.inputs.get(&(frame, t)) {
                    l
                } else {
                    let l = self.b.input();
                    self.inputs.insert((frame, t), l);
                    l
                }
            } else if t < and_base {
                self.latch(frame, (t - n_in - 1) as usize)
            } else {
                let (a, b) = self.aig.ands[(t - and_base) as usize];
                let get = |m: &HashMap<u32, u32>, l: u32| {
                    if l < 2 {
                        Some(l)
                    } else {
                        m.get(&(l >> 1)).map(|x| x ^ (l & 1))
                    }
                };
                match (get(&self.memo[frame], a), get(&self.memo[frame], b)) {
                    (Some(x), Some(y)) => self.b.and(x, y),
                    (x, y) => {
                        if x.is_none() {
                            stack.push(a >> 1);
                        }
                        if y.is_none() {
                            stack.push(b >> 1);
                        }
                        continue;
                    }
                }
            };
            self.memo[frame].insert(t, x);
            stack.pop();
        }
        self.memo[frame][&v]
    }

    /// `bad` of the property `p` in `frame`.
    fn bad(&mut self, frame: usize, p: usize) -> u32 {
        let l = self.aig.bad[p];
        self.lit(frame, l)
    }
}

/// A check for the checker.
enum Job {
    /// Decided without a solver: `true` when the bad-state property can be reached.
    Constant(bool),
    /// The model and its input variables.
    File(Vec<u8>, Vec<u32>),
}

impl Job {
    fn new(b: &Builder, bad: u32) -> Job {
        match bad {
            FALSE => Job::Constant(false),
            TRUE => Job::Constant(true),
            _ => {
                let (bytes, inputs) = b.write(bad);
                Job::File(bytes, inputs)
            }
        }
    }
}

/// The result of a check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Res {
    Holds,
    /// A state or run violates the property.
    Fails,
    /// No result: the limit passed or the checker did not answer.
    Unknown,
}

/// The latches whose next-state function is a constant: they have it in every frame from 1 on.
fn constant_latches(aig: &Aig) -> BTreeMap<usize, bool> {
    aig.latches
        .iter()
        .enumerate()
        .filter(|(_, (next, _))| *next < 2)
        .map(|(j, (next, _))| (j, *next == TRUE))
        .collect()
}

/// The latches that the property literal `lit` reads (not through the next-state functions).
#[allow(
    clippy::cast_possible_truncation,
    reason = "a model has fewer than 2^31 nodes"
)]
fn latch_support(aig: &Aig, lit: u32) -> BTreeSet<usize> {
    let n_in = aig.inputs as u32;
    let and_base = n_in + 1 + aig.latches.len() as u32;
    let mut seen: HashSet<u32> = HashSet::new();
    let mut out = BTreeSet::new();
    let mut stack = vec![lit >> 1];
    while let Some(v) = stack.pop() {
        if v == 0 || v <= n_in || !seen.insert(v) {
            continue;
        }
        if v < and_base {
            out.insert((v - n_in - 1) as usize);
        } else {
            let (a, b) = aig.ands[(v - and_base) as usize];
            stack.push(a >> 1);
            stack.push(b >> 1);
        }
    }
    out
}

/// A check of a group of goals: the result and the goals that its counterexample violates.
type Check<'a> = dyn Fn(&[usize]) -> (Res, Vec<usize>) + Sync + 'a;

/// A step check that held: its goals, its frame and the pairs it assumed.
type Held = (Vec<usize>, usize, Vec<usize>);

/// Decides `goals` with `f`, which names the goals that a failing check shows to fail. A group
/// that holds is done. A group that fails loses the goals that its counterexample violates, and
/// is checked again; a group that fails without a counterexample, or has no result, is split.
/// Returns the goals that hold and the goals that do not (a goal alone that fails or has no result).
fn peel(goals: &[usize], f: &Check<'_>) -> (Vec<usize>, Vec<usize>) {
    let (mut holds, mut fails) = (Vec::new(), Vec::new());
    let mut todo = vec![goals.to_vec()];
    while let Some(mut g) = todo.pop() {
        while !g.is_empty() {
            let (res, violated) = f(&g);
            if res == Res::Holds {
                holds.extend(g);
                break;
            }
            let violated: Vec<usize> = violated.into_iter().filter(|v| g.contains(v)).collect();
            if !violated.is_empty() {
                g.retain(|x| !violated.contains(x));
                fails.extend(violated);
            } else if g.len() == 1 {
                fails.extend(g);
                break;
            } else {
                let m = g.len() / 2;
                todo.push(g[m..].to_vec());
                g.truncate(m);
            }
        }
    }
    holds.sort_unstable();
    fails.sort_unstable();
    (holds, fails)
}

/// What the checks cost and found.
#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub latches: usize,
    pub pairs: usize,
    pub pairs_base_dropped: usize,
    pub pairs_closure_dropped: usize,
    pub pairs_step_dropped: usize,
    pub pairs_kept: usize,
    pub rounds: usize,
    pub outputs: usize,
    pub outputs_base_failed: usize,
    pub outputs_uncovered: usize,
    pub outputs_step_failed: usize,
    pub checks: usize,
    pub cached: usize,
    pub unknown: usize,
    /// The registers (latch indices) that the cones of the goals left out without a check read and
    /// that no pair of `S` covers, with the number of such goals, most often first.
    pub uncovered: Vec<(usize, usize)>,
}

/// The values of the inputs of the model in its order, when the model is satisfiable.
pub type Witness = Option<Vec<bool>>;

pub type Solver<'a> = dyn Fn(&[u8], &str) -> (Res, Witness) + Sync + 'a;

/// The input values of the first frame of the witness in the text of rIC3: the line before the
/// final `.` of the lines after `SAT`.
fn witness_inputs(stdout: &str) -> Witness {
    let mut lines = stdout.lines().map(str::trim);
    lines.find(|l| *l == "SAT")?;
    let rest: Vec<&str> = lines.take_while(|l| *l != ".").collect();
    let line = rest.last()?;
    line.chars()
        .map(|c| match c {
            '0' => Some(false),
            '1' => Some(true),
            _ => None,
        })
        .collect()
}

/// The rIC3 solver: writes the model into `dir`, runs the engine and removes the model.
pub fn ric3_solver(
    ric3: &Path,
    dir: PathBuf,
    limit: Duration,
    clock: Clock,
) -> impl Fn(&[u8], &str) -> (Res, Witness) + Sync + '_ {
    move |bytes, tag| {
        let left = limit.min(clock.remaining());
        if left.is_zero() {
            return (Res::Unknown, None);
        }
        let file = dir.join(format!("cone-{tag}.aig"));
        if std::fs::write(&file, bytes).is_err() {
            return (Res::Unknown, None);
        }
        #[allow(
            clippy::disallowed_methods,
            reason = "wall time only decides which model to keep"
        )]
        let begin = std::time::Instant::now();
        let r = proc::ric3_engine(ric3, &dir, &file, tag, left);
        let slow = begin.elapsed() > SLOW;
        let (res, witness) = match r {
            Ok(Some((Ric3::Unsat, _))) => (Res::Holds, None),
            Ok(Some((Ric3::Sat(_), out))) => (Res::Fails, witness_inputs(&out)),
            _ => (Res::Unknown, None),
        };
        // The model of a check without a result, and of a slow one, stays for a look.
        if res != Res::Unknown && !slow {
            let _ = std::fs::remove_file(&file);
        }
        (res, witness)
    }
}

/// The model of a check with its one bad-state property as the one output of a combinational
/// network, the form ABC reads (`aig M I 0 1 A`).
fn as_output_form(bytes: &[u8]) -> Vec<u8> {
    let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
        return bytes.to_vec();
    };
    let head = String::from_utf8_lossy(&bytes[..end]);
    let f: Vec<&str> = head.split_whitespace().collect();
    if f.len() < 7 {
        return bytes.to_vec();
    }
    let mut out = format!("aig {} {} {} 1 {}", f[1], f[2], f[3], f[5]).into_bytes();
    out.extend_from_slice(&bytes[end..]);
    out
}

/// The ABC solver: writes the model as a network with one output, runs `strash; sat` and reads the
/// counterexample (`write_cex`: one character per input).
pub fn abc_solver(
    abc: &Path,
    dir: PathBuf,
    limit: Duration,
    clock: Clock,
) -> impl Fn(&[u8], &str) -> (Res, Witness) + Sync + '_ {
    move |bytes, tag| {
        let left = limit.min(clock.remaining());
        if left.is_zero() {
            return (Res::Unknown, None);
        }
        let file = dir.join(format!("cone-{tag}.aig"));
        if std::fs::write(&file, as_output_form(bytes)).is_err() {
            return (Res::Unknown, None);
        }
        let r = proc::abc_sat(abc, &dir, &file, tag, left);
        if let Err(e) = &r
            && !ABC_FAILED.swap(true, Ordering::SeqCst)
        {
            eprintln!("  the engine of the cone checks cannot run: {e:#}");
        }
        let (res, witness) = match r {
            Ok(Some(proc::Abc::Unsat)) => (Res::Holds, None),
            Ok(Some(proc::Abc::Sat(cex))) => (
                Res::Fails,
                cex.and_then(|c| {
                    c.chars()
                        .map(|ch| match ch {
                            '0' => Some(false),
                            '1' => Some(true),
                            _ => None,
                        })
                        .collect()
                }),
            ),
            _ => (Res::Unknown, None),
        };
        if res != Res::Unknown {
            let _ = std::fs::remove_file(&file);
        }
        (res, witness)
    }
}

/// The outputs proved by the decomposition (indices of output bits) and what it did.
#[derive(Debug, Clone)]
pub struct Decomposed {
    pub proved: BTreeSet<usize>,
    pub stats: Stats,
}

/// The settings of the decomposition.
#[derive(Clone, Copy)]
pub struct Settings<'a> {
    pub jobs: usize,
    /// The goals of one check.
    pub group: usize,
    /// Whether the time of the decomposition is over: no model is built then and every check
    /// has no result.
    pub expired: &'a (dyn Fn() -> bool + Sync),
}

struct Ctx<'a> {
    aig: &'a Aig,
    expired: &'a (dyn Fn() -> bool + Sync),
    flags: BTreeMap<usize, bool>,
    /// Decides the base checks.
    solve: &'a Solver<'a>,
    /// Decides the step checks of the pairs and of the outputs.
    cone: &'a Solver<'a>,
    count: AtomicUsize,
    cached: AtomicUsize,
    unknown: AtomicUsize,
    /// Step checks that held: (goals, frame, assumed pairs).
    held: Mutex<HashSet<Held>>,
}

impl Ctx<'_> {
    /// The answer of a check that is not made because the time is over.
    fn no_result(&self) -> (Res, Vec<usize>) {
        self.unknown.fetch_add(1, Ordering::SeqCst);
        (Res::Unknown, Vec::new())
    }

    /// Runs a check. A failing one names the goals of `goals` (builder literals with their
    /// property) that its counterexample violates.
    fn run(
        &self,
        solver: &Solver<'_>,
        job: &Job,
        b: &Builder,
        goals: &[(usize, u32)],
    ) -> (Res, Vec<usize>) {
        match job {
            Job::Constant(true) => (Res::Fails, Vec::new()),
            Job::Constant(false) => (Res::Holds, Vec::new()),
            Job::File(bytes, inputs) => {
                let n = self.count.fetch_add(1, Ordering::SeqCst);
                let (r, witness) = solver(bytes, &format!("{n}"));
                if r == Res::Unknown {
                    self.unknown.fetch_add(1, Ordering::SeqCst);
                }
                let violated = match witness {
                    Some(w) if w.len() == inputs.len() => goals
                        .iter()
                        .filter(|(_, l)| b.eval(*l, inputs, &w))
                        .map(|(p, _)| *p)
                        .collect(),
                    _ => Vec::new(),
                };
                (r, violated)
            }
        }
    }

    /// Frames 0 and 1 from the initial states: do the properties `goals` hold?
    fn base(&self, goals: &[usize]) -> (Res, Vec<usize>) {
        if (self.expired)() {
            return self.no_result();
        }
        let mut u = Unroll::new(self.aig, Start::Init);
        let mut bad = FALSE;
        let mut lits = Vec::new();
        for &p in goals {
            let mut g = FALSE;
            for frame in 0..2 {
                let l = u.bad(frame, p);
                g = u.b.or(g, l);
            }
            lits.push((p, g));
            bad = u.b.or(bad, g);
        }
        self.run(self.solve, &Job::new(&u.b, bad), &u.b, &lits)
    }

    /// The step: with the pairs of `s` that touch the cone as the hypothesis in frame 0, do the
    /// properties `goals` hold in `frame` (1 for pairs, 0 for outputs)?
    fn step(
        &self,
        goals: &[usize],
        frame: usize,
        s: &BTreeSet<usize>,
        by_latch: &HashMap<usize, Vec<usize>>,
    ) -> (Res, Vec<usize>) {
        if (self.expired)() {
            return self.no_result();
        }
        let mut u = Unroll::new(self.aig, Start::Step(&self.flags));
        let mut goal = FALSE;
        let mut lits = Vec::new();
        for &p in goals {
            let l = u.bad(frame, p);
            lits.push((p, l));
            goal = u.b.or(goal, l);
        }
        let mut assumed: Vec<usize> = u
            .touched
            .iter()
            .filter_map(|j| by_latch.get(j))
            .flatten()
            .copied()
            .filter(|q| s.contains(q))
            .collect();
        assumed.sort_unstable();
        assumed.dedup();
        let key = (goals.to_vec(), frame, assumed.clone());
        if self.held.lock().is_ok_and(|h| h.contains(&key)) {
            self.cached.fetch_add(1, Ordering::SeqCst);
            return (Res::Holds, Vec::new());
        }
        let mut hyp = TRUE;
        for &q in &assumed {
            let l = u.bad(0, q);
            hyp = u.b.and(hyp, l ^ 1);
        }
        let bad = u.b.and(hyp, goal);
        let r = self.run(self.cone, &Job::new(&u.b, bad), &u.b, &lits);
        if r.0 == Res::Holds
            && let Ok(mut h) = self.held.lock()
        {
            h.insert(key);
        }
        r
    }
}

/// Splits `items` into chunks of at most `n`.
fn chunks(items: &[usize], n: usize) -> Vec<Vec<usize>> {
    items.chunks(n.max(1)).map(<[usize]>::to_vec).collect()
}

/// Proves outputs of `model` (a model of the outputs and the state pairs, no definedness
/// assertion) by the induction over the pairs `pairs` that are still candidates.
///
/// `aig` is the parsed `model`. The result names output bits that are proved; every other
/// output is left to the whole-model run.
#[allow(
    clippy::too_many_lines,
    reason = "one sequence of stages that share their state"
)]
pub fn decompose(
    model: &Model,
    aig: &Aig,
    pairs: &[usize],
    (solve, cone): (&Solver<'_>, &Solver<'_>),
    settings: Settings,
) -> Decomposed {
    let outs: Vec<usize> = (0..model.prop_output.len())
        .filter(|&p| model.prop_output[p] < model.n_outputs)
        .collect();
    let ctx = Ctx {
        aig,
        expired: settings.expired,
        flags: constant_latches(aig),
        solve,
        cone,
        count: AtomicUsize::new(0),
        cached: AtomicUsize::new(0),
        unknown: AtomicUsize::new(0),
        held: Mutex::new(HashSet::new()),
    };
    let mut stats = Stats {
        latches: aig.latches.len(),
        pairs: pairs.len(),
        outputs: outs.len(),
        ..Stats::default()
    };
    let group = settings.group;
    let mut proved = BTreeSet::new();
    // The work of this function that is not a check (the supports of the cones, the closure) is
    // bounded by the time too: when it is over, what is proved so far is the result.
    macro_rules! finish {
        () => {{
            stats.checks = ctx.count.load(Ordering::SeqCst);
            stats.cached = ctx.cached.load(Ordering::SeqCst);
            stats.unknown = ctx.unknown.load(Ordering::SeqCst);
            return Decomposed { proved, stats };
        }};
    }
    // The base, for pairs and outputs together.
    let mut all: Vec<usize> = pairs.iter().chain(&outs).copied().collect();
    all.sort_unstable();
    let results = par_map(&chunks(&all, group), settings.jobs, |c| {
        peel(c, &|g| ctx.base(g))
    });
    let mut base_ok: BTreeSet<usize> = BTreeSet::new();
    for (holds, _) in results {
        base_ok.extend(holds);
    }
    if (settings.expired)() {
        finish!();
    }
    let outs_checked: Vec<usize>;
    let mut s: BTreeSet<usize> = pairs
        .iter()
        .copied()
        .filter(|p| base_ok.contains(p))
        .collect();
    stats.pairs_base_dropped = pairs.len() - s.len();
    let outs_base: Vec<usize> = outs
        .iter()
        .copied()
        .filter(|p| base_ok.contains(p))
        .collect();
    stats.outputs_base_failed = outs.len() - outs_base.len();
    // Pairs by the latches they read.
    let pair_sup: HashMap<usize, BTreeSet<usize>> = pairs
        .iter()
        .map(|&q| (q, latch_support(aig, aig.bad[q])))
        .collect();
    let mut by_latch: HashMap<usize, Vec<usize>> = HashMap::new();
    for (&q, sup) in &pair_sup {
        for &j in sup {
            by_latch.entry(j).or_default().push(q);
        }
    }
    // The outputs that read no register (only inputs and the constant latches) need no pair, so
    // they are checked first: they do not wait for the correspondence.
    let (comb, outs_seq): (Vec<usize>, Vec<usize>) = outs_base.iter().copied().partition(|&p| {
        latch_support(aig, aig.bad[p])
            .iter()
            .all(|j| ctx.flags.contains_key(j))
    });
    let none = BTreeSet::new();
    for (holds, _) in par_map(&chunks(&comb, group), settings.jobs, |c| {
        peel(c, &|g| ctx.step(g, 0, &none, &by_latch))
    }) {
        proved.extend(holds.into_iter().map(|p| model.prop_output[p]));
    }
    if (settings.expired)() {
        finish!();
    }
    // The cone closure: a pair is checked only when every register that its next-state cone
    // reads is read by a pair of `S`, and an output only when every register of its cone is. A
    // cone with a register that no pair covers has that register as a free input in the step,
    // so the check would fail or take its time for nothing. Leaving a goal out costs coverage
    // only. The pairs of `S` that lose their cone are left out again until none does.
    let mut next_sup: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    let mut deps: HashMap<usize, BTreeSet<usize>> = HashMap::new();
    for &q in &s {
        if (settings.expired)() {
            finish!();
        }
        let mut d = BTreeSet::new();
        for &j in &pair_sup[&q] {
            let n = next_sup
                .entry(j)
                .or_insert_with(|| latch_support(aig, aig.latches[j].0));
            d.extend(n.iter().copied());
        }
        deps.insert(q, d);
    }
    let mut left_out: BTreeMap<usize, usize> = BTreeMap::new();
    loop {
        if (settings.expired)() {
            finish!();
        }
        let covered: HashSet<usize> = s.iter().flat_map(|q| pair_sup[q].iter().copied()).collect();
        let open = |d: &BTreeSet<usize>| -> Vec<usize> {
            d.iter()
                .copied()
                .filter(|j| !covered.contains(j) && !ctx.flags.contains_key(j))
                .collect()
        };
        let drop: Vec<(usize, Vec<usize>)> = s
            .iter()
            .map(|&q| (q, open(&deps[&q])))
            .filter(|(_, o)| !o.is_empty())
            .collect();
        if drop.is_empty() {
            let (ok, bad): (Vec<usize>, Vec<(usize, Vec<usize>)>) = {
                let mut ok = Vec::new();
                let mut bad = Vec::new();
                for &p in &outs_seq {
                    let o = open(&latch_support(aig, aig.bad[p]));
                    if o.is_empty() {
                        ok.push(p);
                    } else {
                        bad.push((p, o));
                    }
                }
                (ok, bad)
            };
            stats.outputs_uncovered = bad.len();
            for (_, o) in &bad {
                for j in o {
                    *left_out.entry(*j).or_default() += 1;
                }
            }
            outs_checked = ok;
            break;
        }
        stats.pairs_closure_dropped += drop.len();
        for (q, o) in drop {
            s.remove(&q);
            for j in o {
                *left_out.entry(j).or_default() += 1;
            }
        }
    }
    let mut v: Vec<(usize, usize)> = left_out.into_iter().collect();
    v.sort_by_key(|&(j, n)| (std::cmp::Reverse(n), j));
    v.truncate(40);
    stats.uncovered = v;
    // The step, until the correspondence is inductive.
    let all_pairs: Vec<usize> = s.iter().copied().collect();
    let groups = chunks(&all_pairs, group);
    loop {
        if (settings.expired)() {
            finish!();
        }
        stats.rounds += 1;
        let snapshot = s.clone();
        let results = par_map(&groups, settings.jobs, |c| {
            let live: Vec<usize> = c.iter().copied().filter(|p| snapshot.contains(p)).collect();
            peel(&live, &|g| ctx.step(g, 1, &snapshot, &by_latch)).1
        });
        let dropped: Vec<usize> = results.into_iter().flatten().collect();
        println!(
            "  step round {}: {} pairs checked, {} dropped, {} checks so far, {} without result",
            stats.rounds,
            snapshot.len(),
            dropped.len(),
            ctx.count.load(Ordering::SeqCst),
            ctx.unknown.load(Ordering::SeqCst)
        );
        if dropped.is_empty() {
            break;
        }
        stats.pairs_step_dropped += dropped.len();
        for p in dropped {
            s.remove(&p);
        }
    }
    stats.pairs_kept = s.len();
    // The outputs, under the correspondence.
    let results = par_map(&chunks(&outs_checked, group), settings.jobs, |c| {
        peel(c, &|g| ctx.step(g, 0, &s, &by_latch))
    });
    for (holds, _) in results {
        proved.extend(holds.into_iter().map(|p| model.prop_output[p]));
    }
    stats.outputs_step_failed = comb.len() + outs_checked.len() - proved.len();
    finish!();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sec::OutputBit;

    /// A model: `inputs` inputs, latches `(next, init)`, gates and bad-state literals.
    fn aig(
        inputs: usize,
        latches: &[(u32, Option<bool>)],
        ands: &[(u32, u32)],
        bad: &[u32],
    ) -> Aig {
        Aig {
            inputs,
            latches: latches.to_vec(),
            bad: bad.to_vec(),
            constraints: Vec::new(),
            ands: ands.to_vec(),
        }
    }

    /// Decides a combinational model by trying every input.
    fn brute(bytes: &[u8], _tag: &str) -> (Res, Witness) {
        let a = crate::sec::sim::parse(bytes).unwrap();
        assert!(a.latches.is_empty(), "a check has no latch");
        assert!(a.inputs <= 20);
        for bits in 0..1u32 << a.inputs {
            let inputs: Vec<bool> = (0..a.inputs).map(|i| bits >> i & 1 == 1).collect();
            if a.eval_comb(&inputs)[0] {
                return (Res::Fails, Some(inputs));
            }
        }
        (Res::Holds, None)
    }

    fn model_of(a: &Aig, n_outputs: usize) -> Model {
        let n = a.bad.len();
        Model {
            aig: PathBuf::new(),
            bits: (0..n)
                .map(|bit| OutputBit {
                    port: "q".to_owned(),
                    bit,
                })
                .collect(),
            n_outputs,
            shared: BTreeSet::new(),
            n_proof: n,
            prop_output: (0..n).collect(),
        }
    }

    const SET: Settings<'static> = Settings {
        jobs: 2,
        group: 4,
        expired: &|| false,
    };

    /// Variables: inputs i = 1 and j = 2, latch g = 3, latch t = 4, then the gates from 5. Literals are 2 * var.
    /// `xor(a, b)` is `(a & !b) | (!a & b)` = `!(!(a & !b) & !(!a & b))`.
    fn xor_gates(base_var: u32, a: u32, b: u32) -> ([(u32, u32); 3], u32) {
        let (x, y, z) = (base_var, base_var + 1, base_var + 2);
        ([(a, b ^ 1), (a ^ 1, b), (2 * x + 1, 2 * y + 1)], 2 * z + 1)
    }

    /// Two registers that follow the same input: `g' = g ^ i`, `t' = t ^ i`, both start at 0.
    /// Property 0 is the output `g != t`, property 1 the pair `g != t` (as another gate).
    fn lockstep(gate_next_extra: bool) -> Aig {
        // j (lit 4) is only read when the gate differs.
        // g' = g ^ i: gates 5, 6, 7; t' = t ^ i (^ j): gates 8, 9, 10 (and 11, 12, 13).
        let (gg, gn) = xor_gates(5, 6, 2);
        let (tg, tn) = xor_gates(8, 8, 2);
        let mut ands = Vec::new();
        ands.extend(gg);
        ands.extend(tg);
        let mut t_next = tn;
        if gate_next_extra {
            let (eg, en) = xor_gates(11, tn, 4);
            ands.extend(eg);
            t_next = en;
        }
        let diff_base = 5 + u32::try_from(ands.len()).unwrap();
        let (dg, dn) = xor_gates(diff_base, 6, 8);
        ands.extend(dg);
        let (pg, pn) = xor_gates(diff_base + 3, 6, 8);
        ands.extend(pg);
        aig(
            2,
            &[(gn, Some(false)), (t_next, Some(false))],
            &ands,
            &[dn, pn],
        )
    }

    #[test]
    fn registers_that_follow_the_same_input_are_proved_by_their_pair() {
        let a = lockstep(false);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1], (&brute, &brute), SET);
        assert_eq!(d.proved, BTreeSet::from([0]));
        assert_eq!(d.stats.pairs_kept, 1);
    }

    #[test]
    fn a_pair_that_does_not_hold_is_dropped_and_the_output_is_not_proved() {
        let a = lockstep(true);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1], (&brute, &brute), SET);
        assert!(d.proved.is_empty(), "{d:?}");
        assert_eq!(d.stats.pairs_kept, 0);
        assert_eq!(d.stats.pairs_step_dropped + d.stats.pairs_base_dropped, 1);
    }

    #[test]
    fn without_the_pair_the_output_is_not_proved() {
        let a = lockstep(false);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[], (&brute, &brute), SET);
        assert!(d.proved.is_empty());
        // The output reads two registers that no pair covers: no step check is made for it (the base
        // is decided without a solver).
        assert_eq!((d.stats.outputs_uncovered, d.stats.checks), (1, 0));
    }

    #[test]
    fn a_difference_that_needs_two_steps_is_not_proved() {
        // g' = g ^ i, t' = t ^ i ^ (t & i): the pair holds in frames 0 and 1 and fails in 2.
        let (gg, gn) = xor_gates(5, 6, 2);
        let mut ands = Vec::new();
        ands.extend(gg);
        // var 8 = t & i; var 9.. = (t ^ i) ^ var 8
        ands.push((8, 2));
        let (tg, tn) = xor_gates(9, 8, 2);
        ands.extend(tg);
        let (eg, en) = xor_gates(12, tn, 16);
        ands.extend(eg);
        let base = 5 + u32::try_from(ands.len()).unwrap();
        let (dg, dn) = xor_gates(base, 6, 8);
        ands.extend(dg);
        let (pg, pn) = xor_gates(base + 3, 6, 8);
        ands.extend(pg);
        let a = aig(2, &[(gn, Some(false)), (en, Some(false))], &ands, &[dn, pn]);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1], (&brute, &brute), SET);
        assert!(d.proved.is_empty(), "{d:?}");
    }

    #[test]
    fn a_pair_that_fails_at_the_start_is_dropped_and_its_output_fails_the_base() {
        let mut a = lockstep(false);
        a.latches[1].1 = Some(true);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1], (&brute, &brute), SET);
        assert!(d.proved.is_empty());
        assert_eq!(d.stats.pairs_base_dropped, 1);
        assert_eq!(d.stats.outputs_base_failed, 1);
    }

    #[test]
    fn a_constant_next_state_latch_is_fixed_in_the_step() {
        let a = aig(0, &[(1, Some(false)), (2, None)], &[], &[2]);
        let f = constant_latches(&a);
        assert_eq!(f.get(&0), Some(&true));
        assert_eq!(f.get(&1), None);
    }

    #[test]
    fn a_free_start_value_is_an_input_of_the_base() {
        // One latch with a free initial value that holds its value; the property is the latch.
        let a = aig(0, &[(2, None)], &[], &[2]);
        let mut u = Unroll::new(&a, Start::Init);
        let l = u.bad(0, 0);
        assert!(matches!(Job::new(&u.b, l), Job::File(..)));
        let a = aig(0, &[(2, Some(false))], &[], &[2]);
        let mut u = Unroll::new(&a, Start::Init);
        let l = u.bad(1, 0);
        assert!(matches!(Job::new(&u.b, l), Job::Constant(false)));
    }

    #[test]
    fn a_model_is_written_as_a_network_with_one_output_for_abc() {
        let mut b = Builder::default();
        let (x, y) = (b.input(), b.input());
        let g = b.and(x, y ^ 1);
        let (bytes, _) = b.write(g);
        let out = as_output_form(&bytes);
        assert_eq!(
            &bytes[..bytes.iter().position(|&c| c == b'\n').unwrap()],
            b"aig 3 2 0 0 1 1"
        );
        assert_eq!(
            &out[..out.iter().position(|&c| c == b'\n').unwrap()],
            b"aig 3 2 0 1 1"
        );
        // The rest of the file is the same.
        assert_eq!(
            out[out.iter().position(|&c| c == b'\n').unwrap()..],
            bytes[bytes.iter().position(|&c| c == b'\n').unwrap()..]
        );
    }

    /// Variables: inputs i = 1 and j = 2, latches a = 3, a2 = 4, b = 5, b2 = 6, gates from 7.
    /// Pair p0: `a == a2` with `a' = i`, `a2' = i ^ (a2 & j)`: it holds in the steps 0 and 1 and
    /// fails in the step 2. Pair p1: `b == b2` with `b' = a`, `b2' = a2`. The output `b != b2`
    /// fails in the step 3. p1 is inductive only while p0 is assumed.
    fn chain() -> Aig {
        let mut ands = vec![(8, 4)]; // var 7 = a2 & j
        let (g, a2_next) = xor_gates(8, 2, 14);
        ands.extend(g); // vars 8..10
        let (g, p0) = xor_gates(11, 6, 8);
        ands.extend(g); // vars 11..13
        let (g, p1) = xor_gates(14, 10, 12);
        ands.extend(g); // vars 14..16
        aig(
            2,
            &[
                (2, Some(false)),
                (a2_next, Some(false)),
                (6, Some(false)),
                (8, Some(false)),
            ],
            &ands,
            &[p1, p0, p1],
        )
    }

    #[test]
    fn a_pair_that_is_inductive_only_under_a_dropped_pair_is_dropped_too() {
        let a = chain();
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1, 2], (&brute, &brute), SET);
        // Round 1 keeps p1 (assumed with p0), round 2 drops it, round 3 drops nothing.
        assert!(d.proved.is_empty(), "{d:?}");
        assert_eq!(d.stats.pairs_step_dropped, 2, "{d:?}");
        assert_eq!(d.stats.pairs_kept, 0);
        assert!(d.stats.rounds >= 3, "{d:?}");
    }

    #[test]
    fn a_first_step_flag_makes_the_base_two_steps_deep() {
        // f: init 0, next 1. r: init 0, next !f. The property `r` holds in the step 0, fails in
        // the step 1 (r = !f0 = 1) and holds from the step 2 on. The pair is the same
        // property: the base of the step 0 alone would keep the pair and prove the output.
        let a = aig(0, &[(1, Some(false)), (3, Some(false))], &[], &[4, 4]);
        let m = model_of(&a, 1);
        let d = decompose(&m, &a, &[1], (&brute, &brute), SET);
        assert!(d.proved.is_empty(), "{d:?}");
        assert_eq!(d.stats.pairs_base_dropped, 1);
        assert_eq!(d.stats.outputs_base_failed, 1);
    }

    #[test]
    fn nothing_is_built_or_proved_when_the_time_is_over() {
        let a = lockstep(false);
        let m = model_of(&a, 1);
        let over = Settings {
            expired: &|| true,
            ..SET
        };
        let calls = AtomicUsize::new(0);
        let count = |b: &[u8], t: &str| {
            calls.fetch_add(1, Ordering::SeqCst);
            brute(b, t)
        };
        let d = decompose(&m, &a, &[1], (&count, &count), over);
        assert!(d.proved.is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(d.stats.checks, 0);
    }

    #[test]
    fn a_decomposition_stopped_midway_proves_only_what_it_finished() {
        // The time is over after k calls of the check of the time, for every k: nothing that is
        // proved may be unsound (here the chain model has no proof at all) and nothing panics.
        let a = chain();
        let m = model_of(&a, 1);
        for k in 0..60 {
            let calls = AtomicUsize::new(0);
            let expired = || calls.fetch_add(1, Ordering::SeqCst) >= k;
            let set = Settings {
                expired: &expired,
                ..SET
            };
            let d = decompose(&m, &a, &[1, 2], (&brute, &brute), set);
            assert!(d.proved.is_empty(), "k = {k}: {d:?}");
        }
    }

    #[test]
    fn peeling_names_the_goals_that_fail() {
        // Goal 3 fails alone, goal 5 fails only with a counterexample that names it.
        let (h, f) = peel(&[1, 2, 3, 4, 5], &|g| {
            if g.contains(&3) {
                (Res::Fails, vec![3])
            } else if g.contains(&5) {
                (Res::Fails, Vec::new())
            } else {
                (Res::Holds, Vec::new())
            }
        });
        assert_eq!((h, f), (vec![1, 2, 4], vec![3, 5]));
    }

    #[test]
    fn a_counterexample_names_every_goal_it_violates() {
        let mut b = Builder::default();
        let (x, y) = (b.input(), b.input());
        let both = b.and(x, y);
        let (_, inputs) = b.write(both);
        assert_eq!(inputs.len(), 2);
        assert!(b.eval(both, &inputs, &[true, true]));
        assert!(!b.eval(both, &inputs, &[true, false]));
        assert!(b.eval(x ^ 1, &inputs, &[false, true]));
    }

    #[test]
    fn the_witness_of_the_checker_is_read_from_its_text() {
        let text = "[INFO] x\nSAT\n1\nb0\n\n101\n.\n";
        assert_eq!(witness_inputs(text), Some(vec![true, false, true]));
        assert_eq!(witness_inputs("UNSAT\n"), None);
        assert_eq!(witness_inputs("SAT\n1\nb0\n\n1x\n.\n"), None);
    }
}
