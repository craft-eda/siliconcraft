//! By hand, not in CI: the engine on one property of an AIGER file, with the counts of the run
//! and, on request, a recording of every call that the engine makes to its solvers.
//!
//! `cargo run --release -p fc-ic3 --example solve_aiger -- run <file> [options]`
//!
//! - `--property <n>`, `--seed <n>`, `--frames <n>`, `--renew <n>`: see `Config` and `Limits`.
//! - `--solver bat|gip`: the solver of the frames (`Config::solver`); the default is `bat`. With
//!   `gip` the recording has the calls of the check of the invariant only.
//! - `--inn`, `--pred-prop`, `--abs-trans`, `--abs-cst`, `--ctp`, `--dynamic`, `--self-check`.
//! - `--cpu <s>`: stop after that much processor time. The verdict is then `stopped`, with the
//!   counts up to there. The clock is read here and only ends the run; the engine has none.
//! - `--record <file>`: write the calls.
//! - `--time-check`: after the run, check the invariant once more and give its time (`check=`),
//!   which is in `run=` and `us_per_call=` is without it.
//! - `--parts`: after the run, the table of where the memory of the engine is (words of eight
//!   bytes) and the memory that the check of the invariant needs on top of the engine.
//!
//! `cargo run --release -p fc-ic3 --example solve_aiger -- import <file> [--solver bat|gip]` gives
//! the cost of `Ic3::import_lemma`: the clauses of the invariant of a run are imported one by one
//! into a run that stopped at frame 1.
//!
//! `cargo run --release -p fc-ic3 --example solve_aiger -- replay <recording>` makes the calls of
//! a recording again and gives the time of the solver alone. A verdict that differs from the
//! recorded one, or a core that is not over the assumptions, is an error; conflicts may differ
//! between engines.
//!
//! # The recording
//!
//! Text, one call for each line, in the order of the calls. A literal is a number as in DIMACS:
//! variable `v` (from 0) is `v + 1`, negative for the complement. Lists end with `0`.
//!
//! | line | call |
//! |---|---|
//! | `p ic3calls 1` | the header |
//! | `n <id>` | a new solver, which is the current one from here |
//! | `@ <id>` | the current solver changes |
//! | `k <id>` | the solver is dropped |
//! | `v <n>` | `n` new variables |
//! | `c <literals> 0` | `add_clause` |
//! | `d <variables> 0` | `restrict_decisions` (each variable as its number plus 1) |
//! | `l` | `lift_decisions` |
//! | `r` | `reset` |
//! | `b <n>` | the next call has a budget of `n` conflicts |
//! | `q <assumptions> 0` | `solve` |
//! | `a s <conflicts>` | the answer of it: satisfiable |
//! | `a u <conflicts> <core> 0` | unsatisfiable, with the core |
//! | `a x <conflicts>` | no answer within the budget |
//!
//! Models are not in the recording: two engines may give different ones, and the calls after a
//! model are the calls that fit the engine of the recording.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::disallowed_methods,
    reason = "a tool for hand use: a failure ends it, and the clock measures or ends a run"
)]

mod heap;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::rc::Rc;
use std::time::{Duration, Instant};

use fc_ic3::{Config, Ic3, Ic3Error, SolverKind, check_invariant};
use fc_ts::{Outcome, Ts};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{Budget, Lit, SatResult, SatSolver, SatStats, Var};

/// The solver of the runs and of the replay: the one place that names it.
fn factory() -> impl SatSolver {
    sc_sat::BatSolver::new()
}

/// What all solvers of a run share.
#[derive(Default)]
struct Tally {
    propagations: Cell<u64>,
    decisions: Cell<u64>,
    sat: Cell<u64>,
    /// Decision variables of the calls, added up, and the variables of the solvers.
    eligible: Cell<u64>,
    vars: Cell<u64>,
    solving: Cell<Duration>,
    ids: Cell<u32>,
    out: Option<RefCell<Out>>,
}

struct Out {
    to: BufWriter<std::fs::File>,
    current: u32,
    /// New variables of the current solver that are not written yet.
    fresh: u32,
}

impl Out {
    fn flush_vars(&mut self) {
        if self.fresh > 0 {
            writeln!(self.to, "v {}", self.fresh).expect("write");
            self.fresh = 0;
        }
    }

    fn at(&mut self, id: u32) {
        if self.current != id {
            self.flush_vars();
            writeln!(self.to, "@ {id}").expect("write");
            self.current = id;
        }
    }

    fn line(&mut self, id: u32, head: &str, list: impl Iterator<Item = i64>) {
        self.at(id);
        self.flush_vars();
        write!(self.to, "{head}").expect("write");
        for l in list {
            write!(self.to, " {l}").expect("write");
        }
        writeln!(self.to, " 0").expect("write");
    }

    fn word(&mut self, id: u32, text: &str) {
        self.at(id);
        self.flush_vars();
        writeln!(self.to, "{text}").expect("write");
    }
}

fn number(l: Lit) -> i64 {
    let v = i64::from(l.var().0) + 1;
    if l.is_neg() { -v } else { v }
}

/// A solver that counts, and writes its calls when the run records.
struct Counted<S: SatSolver> {
    inner: S,
    id: u32,
    tally: Rc<Tally>,
}

impl<S: SatSolver> Counted<S> {
    fn new(inner: S, tally: &Rc<Tally>) -> Self {
        let id = tally.ids.get();
        tally.ids.set(id + 1);
        if let Some(o) = &tally.out {
            let mut o = o.borrow_mut();
            o.flush_vars();
            writeln!(o.to, "n {id}").expect("write");
            o.current = id;
        }
        Self {
            inner,
            id,
            tally: tally.clone(),
        }
    }

    fn write(&self, f: impl FnOnce(&mut Out, u32)) {
        if let Some(o) = &self.tally.out {
            f(&mut o.borrow_mut(), self.id);
        }
    }
}

impl<S: SatSolver> Drop for Counted<S> {
    fn drop(&mut self) {
        self.write(|o, id| {
            o.flush_vars();
            writeln!(o.to, "k {id}").expect("write");
        });
    }
}

impl<S: SatSolver> SatSolver for Counted<S> {
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    fn new_var(&mut self) -> Var {
        self.write(|o, id| {
            o.at(id);
            o.fresh += 1;
        });
        self.inner.new_var()
    }

    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }

    fn add_clause(&mut self, lits: &[Lit]) {
        self.write(|o, id| o.line(id, "c", lits.iter().copied().map(number)));
        self.inner.add_clause(lits);
    }

    fn solve(
        &mut self,
        assumptions: &[Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        self.write(|o, id| {
            if let Some(n) = budget.conflicts {
                o.word(id, &format!("b {n}"));
            }
            o.line(id, "q", assumptions.iter().copied().map(number));
        });
        let t = &self.tally;
        t.eligible
            .set(t.eligible.get() + u64::from(self.inner.decision_vars()));
        t.vars.set(t.vars.get() + u64::from(self.inner.num_vars()));
        let before = self.inner.stats();
        let start = Instant::now();
        let res = self.inner.solve(assumptions, budget, job);
        t.solving.set(t.solving.get() + start.elapsed());
        let after = self.inner.stats();
        t.propagations
            .set(t.propagations.get() + after.propagations - before.propagations);
        t.decisions
            .set(t.decisions.get() + after.decisions - before.decisions);
        if matches!(res, Ok(SatResult::Sat(_))) {
            t.sat.set(t.sat.get() + 1);
        }
        let conflicts = after.conflicts - before.conflicts;
        self.write(|o, id| match &res {
            Ok(SatResult::Sat(_)) => o.word(id, &format!("a s {conflicts}")),
            Ok(SatResult::Unsat(core)) => {
                o.line(
                    id,
                    &format!("a u {conflicts}"),
                    core.iter().copied().map(number),
                );
            }
            // A call that the job stopped is written as one without an answer.
            Ok(SatResult::Exhausted) | Err(_) => o.word(id, &format!("a x {conflicts}")),
        });
        res
    }

    fn reset(&mut self) {
        self.write(|o, id| o.word(id, "r"));
        self.inner.reset();
    }

    fn restrict_decisions(&mut self, vars: &[Var]) {
        self.write(|o, id| o.line(id, "d", vars.iter().map(|v| i64::from(v.0) + 1)));
        self.inner.restrict_decisions(vars);
    }

    fn lift_decisions(&mut self) {
        self.write(|o, id| o.word(id, "l"));
        self.inner.lift_decisions();
    }

    fn decision_vars(&self) -> u32 {
        self.inner.decision_vars()
    }

    fn stats(&self) -> SatStats {
        self.inner.stats()
    }
}

/// The table of the memory of the engine, and the memory of the check of the invariant on top
/// of it.
fn parts_report(
    ic3: Ic3<Counted<impl SatSolver + 'static>>,
    ts: &Ts,
    cfg: &Config,
    proof: Option<&fc_ts::Proof>,
    job: &Job,
) {
    let unit = heap::unit();
    println!("allocator peak of the run {} words", heap::ALLOC.peak() / 8);
    if let Some(fc_ts::Proof::Invariant(inv)) = proof {
        let before = heap::live();
        heap::ALLOC.reset_peak();
        let make = || factory();
        check_invariant(ts, cfg.property, inv, &make, job).expect("the invariant");
        println!(
            "check of the invariant: {} words on top of the engine",
            (heap::ALLOC.peak() - before) / 8
        );
    }
    heap::table(&ic3.into_heap_parts(&heap::live), &unit);
}

/// Processor time of the process.
fn cpu() -> f64 {
    let text = std::fs::read_to_string("/proc/self/stat").expect("the times of the process");
    let (_, rest) = text.rsplit_once(')').expect("the name of the process");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: f64 = f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap();
    ticks / 100.0
}

#[allow(
    clippy::too_many_lines,
    reason = "options, run and report in one place"
)]
fn run(args: &[String]) {
    let file = args.first().expect("a file");
    let mut cfg = Config::default();
    let (mut limit, mut record) = (None, None);
    let (mut parts, mut time_check) = (false, false);
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().expect("a value").as_str();
        match a.as_str() {
            "--property" => cfg.property = value().parse().unwrap(),
            "--seed" => cfg.seed = value().parse().unwrap(),
            "--frames" => cfg.limits.max_frames = Some(value().parse().unwrap()),
            "--renew" => cfg.limits.renew_after = value().parse().unwrap(),
            "--cpu" => limit = Some(value().parse::<f64>().unwrap()),
            "--record" => record = Some(value().to_owned()),
            "--inn" => cfg.inn = true,
            "--pred-prop" => cfg.pred_prop = true,
            "--abs-trans" => cfg.abs_trans = true,
            "--abs-cst" => cfg.abs_cst = true,
            "--ctp" => cfg.ctp = true,
            "--self-check" => cfg.self_check = true,
            "--solver" => {
                cfg.solver = match value() {
                    "bat" => SolverKind::Bat,
                    "gip" => SolverKind::Gip,
                    o => panic!("unknown solver {o}"),
                };
            }
            "--parts" => parts = true,
            "--time-check" => time_check = true,
            "--dynamic" => (cfg.dynamic, cfg.drop_po) = (true, false),
            o => panic!("unknown option {o}"),
        }
    }
    let data = std::fs::read(file).expect("read the file");
    let aig = sc_aiger::read(&data, file).expect("an AIGER file");
    let (ts, _) = Ts::from_aig(&aig).expect("a system");
    let job = Job::default();
    if let Some(limit) = limit {
        let job = job.clone();
        std::thread::spawn(move || {
            while cpu() < limit {
                std::thread::sleep(Duration::from_millis(50));
            }
            job.cancel();
        });
    }
    let tally = Rc::new(Tally {
        out: record.map(|r| {
            let mut to = BufWriter::new(std::fs::File::create(r).expect("create the recording"));
            writeln!(to, "p ic3calls 1").expect("write");
            RefCell::new(Out {
                to,
                current: u32::MAX,
                fresh: 0,
            })
        }),
        ..Tally::default()
    });
    let shared = tally.clone();
    let make = move || Counted::new(factory(), &shared);
    if parts {
        heap::ALLOC.start();
    }
    let started = cpu();
    let mut ic3 = Ic3::new(&ts, &cfg, make, &job).expect("the engine");
    let mut proof = None;
    let verdict = match ic3.check() {
        Ok(Outcome::Holds(p)) => {
            proof = Some(p);
            "holds"
        }
        Ok(Outcome::Fails(_)) => "fails",
        Ok(_) => "unknown",
        Err(Ic3Error::Job(_)) => "stopped",
        Err(e) => panic!("{e}"),
    };
    let ran = cpu() - started;
    // The check of an invariant on the solver of the caller, again: its time is taken off.
    let checked = match &proof {
        Some(fc_ts::Proof::Invariant(inv)) if time_check => {
            let t = cpu();
            let make = || factory();
            check_invariant(&ts, cfg.property, inv, &make, &Job::default()).expect("the invariant");
            cpu() - t
        }
        _ => 0.0,
    };
    let r = ic3.report();
    let work = ic3.solver_stats();
    if parts {
        parts_report(ic3, &ts, &cfg, proof.as_ref(), &job);
    } else {
        drop(ic3);
    }
    if let Some(o) = &tally.out {
        o.borrow_mut().to.flush().expect("write");
    }
    println!(
        "verdict={verdict} frames={} queries={} sat={} conflicts={} propagations={} decisions={} \
         lifts={} mics={} downs={} renews={} decidable={:.4} cpu={:.2} solving={:.2} run={:.2} \
         check={:.2} us_per_call={:.1}",
        r.frames,
        r.queries,
        tally.sat.get(),
        r.conflicts,
        work.propagations,
        work.decisions,
        r.statistic.num_lift,
        r.statistic.num_mic,
        r.statistic.num_down,
        r.statistic.num_renew,
        tally.eligible.get() as f64 / tally.vars.get().max(1) as f64,
        cpu(),
        tally.solving.get().as_secs_f64(),
        ran,
        checked,
        1e6 * (ran - checked).max(0.0) / r.queries.max(1) as f64,
    );
}

fn literal(n: i64) -> Lit {
    let v = Var(u32::try_from(n.unsigned_abs() - 1).unwrap());
    Lit::new(v, n > 0)
}

/// The counts and times of a replay.
#[derive(Default)]
struct Replayed {
    solve: Duration,
    clauses: Duration,
    domains: Duration,
    calls: u64,
    conflicts: u64,
    recorded: u64,
    propagations: u64,
    decisions: u64,
}

fn replay(file: &str) {
    let input = BufReader::new(std::fs::File::open(file).expect("open the recording"));
    let job = Job::default();
    let mut solvers = BTreeMap::new();
    let mut id = 0;
    let mut budget = Budget::UNLIMITED;
    let mut asked: Option<(Vec<Lit>, SatResult)> = None;
    let mut done = Replayed::default();
    for line in input.lines() {
        let line = line.expect("read");
        let (op, rest) = line.split_once(' ').unwrap_or((&line, ""));
        let list = || {
            rest.split(' ')
                .map(|w| w.parse::<i64>().expect("a number"))
                .take_while(|&n| n != 0)
        };
        let first = || -> u32 { rest.parse().expect("a number") };
        match op {
            "p" => assert_eq!(rest, "ic3calls 1", "the header"),
            "n" => {
                id = first();
                solvers.insert(id, factory());
            }
            "@" => id = first(),
            "k" => {
                solvers.remove(&first());
            }
            "b" => budget = Budget::conflicts(rest.parse().unwrap()),
            "a" => check_answer(rest, asked.take().expect("a call"), &mut done),
            _ => {
                let s = solvers.get_mut(&id).expect("a solver");
                match op {
                    "v" => {
                        let n = first();
                        let t = Instant::now();
                        for _ in 0..n {
                            s.new_var();
                        }
                        done.clauses += t.elapsed();
                    }
                    "c" => {
                        let c: Vec<Lit> = list().map(literal).collect();
                        let t = Instant::now();
                        s.add_clause(&c);
                        done.clauses += t.elapsed();
                    }
                    "r" => s.reset(),
                    "l" => {
                        let t = Instant::now();
                        s.lift_decisions();
                        done.domains += t.elapsed();
                    }
                    "d" => {
                        let d: Vec<Var> = list().map(|n| literal(n).var()).collect();
                        let t = Instant::now();
                        s.restrict_decisions(&d);
                        done.domains += t.elapsed();
                    }
                    "q" => {
                        let a: Vec<Lit> = list().map(literal).collect();
                        let before = s.stats();
                        let t = Instant::now();
                        let res = s.solve(&a, budget, &job).expect("no limit of the job");
                        done.solve += t.elapsed();
                        let after = s.stats();
                        done.calls += 1;
                        done.conflicts += after.conflicts - before.conflicts;
                        done.propagations += after.propagations - before.propagations;
                        done.decisions += after.decisions - before.decisions;
                        budget = Budget::UNLIMITED;
                        asked = Some((a, res));
                    }
                    o => panic!("unknown line {o}"),
                }
            }
        }
    }
    println!(
        "calls={} conflicts={} recorded_conflicts={} propagations={} decisions={} solve={:.3} \
         clauses={:.3} domains={:.3}",
        done.calls,
        done.conflicts,
        done.recorded,
        done.propagations,
        done.decisions,
        done.solve.as_secs_f64(),
        done.clauses.as_secs_f64(),
        done.domains.as_secs_f64(),
    );
}

/// The verdict must be the recorded one, and a core must be over the assumptions.
fn check_answer(recorded: &str, (assumptions, got): (Vec<Lit>, SatResult), r: &mut Replayed) {
    let mut words = recorded.split(' ');
    let kind = words.next().expect("an answer");
    r.recorded += words
        .next()
        .and_then(|c| c.parse::<u64>().ok())
        .expect("the conflicts");
    match (kind, &got) {
        // Without an answer on one side there is nothing to compare.
        ("s", SatResult::Sat(_)) | ("x", _) | (_, SatResult::Exhausted) => {}
        ("u", SatResult::Unsat(core)) => assert!(
            core.iter().all(|l| assumptions.contains(l)),
            "call {}: the core is not over the assumptions",
            r.calls
        ),
        _ => panic!("call {}: recorded {kind}, got another answer", r.calls),
    }
}

/// The cost of `import_lemma`: the clauses of the invariant of one run are imported into a second
/// run that stopped at frame 1, one after the other.
fn import(args: &[String]) {
    let file = args.first().expect("a file");
    let mut cfg = Config::default();
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--solver" => {
                cfg.solver = match it.next().expect("a solver").as_str() {
                    "gip" => SolverKind::Gip,
                    _ => SolverKind::Bat,
                };
            }
            o => panic!("unknown option {o}"),
        }
    }
    let data = std::fs::read(file).expect("read the file");
    let aig = sc_aiger::read(&data, file).expect("an AIGER file");
    let (ts, _) = Ts::from_aig(&aig).expect("a system");
    let job = Job::default();
    let mut first = Ic3::new(&ts, &cfg, factory, &job).expect("the engine");
    let Ok(Outcome::Holds(fc_ts::Proof::Invariant(inv))) = first.check() else {
        panic!("the property must hold");
    };
    let mut second = Ic3::new(
        &ts,
        &Config {
            limits: fc_ic3::Limits {
                max_frames: Some(1),
                ..cfg.limits
            },
            ..cfg.clone()
        },
        factory,
        &job,
    )
    .expect("the engine");
    assert!(matches!(second.check(), Ok(Outcome::Unknown { .. })));
    let (q0, t0) = (second.report().queries, cpu());
    let mut taken = 0;
    for c in &inv.clauses {
        taken += u32::from(second.import_lemma(c).expect("the import"));
    }
    let (q1, t1) = (second.report().queries, cpu());
    let n = inv.clauses.len().max(1) as f64;
    println!(
        "clauses={} taken={taken} queries={} queries_per_import={:.2} us_per_import={:.1}",
        inv.clauses.len(),
        q1 - q0,
        (q1 - q0) as f64 / n,
        1e6 * (t1 - t0) / n
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("run") => run(&args[1..]),
        Some("replay") => replay(args.get(1).expect("a recording")),
        Some("import") => import(&args[1..]),
        _ => {
            eprintln!("usage: solve_aiger run <file> [options] | replay <recording>");
            std::process::exit(2);
        }
    }
}
