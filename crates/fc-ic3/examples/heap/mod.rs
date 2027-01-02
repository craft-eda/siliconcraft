//! The counting allocator of the examples and the table of where the memory of an engine is.
//! Not an example of its own: `examples/memory.rs` and `examples/solve_aiger.rs` include it.

#![allow(
    dead_code,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "a tool for hand use"
)]

use fc_ic3::HeapParts;
use sc_alloc_probe::Live;
use sc_sat::{BatSolver, SatSolver};

#[global_allocator]
pub(crate) static ALLOC: Live = Live::new();

pub(crate) fn live() -> isize {
    ALLOC.live()
}

/// The unit costs of a solver, in bytes, measured on solvers of 2^16 variables after one call.
pub(crate) struct Unit {
    /// A variable with no clause.
    pub(crate) var: f64,
    /// A solver with three variables and one clause after one call: what a solver costs before
    /// it has variables.
    pub(crate) base: f64,
    /// The three clauses of a gate, with the growth of the lists of watchers that they cause.
    pub(crate) gate: f64,
}

pub(crate) fn unit() -> Unit {
    let n = 1usize << 16;
    let solve = |s: &mut BatSolver| {
        s.solve(&[], sc_sat::Budget::UNLIMITED, &sc_kernel::Job::default())
            .expect("a call");
    };
    let before = live();
    let mut s = BatSolver::new();
    let v: Vec<_> = (0..3).map(|_| s.new_var()).collect();
    s.add_clause(&[
        sc_sat::Lit::pos(v[0]),
        sc_sat::Lit::neg(v[1]),
        sc_sat::Lit::pos(v[2]),
    ]);
    solve(&mut s);
    let base = (live() - before) as f64;
    drop(s);
    let before = live();
    let mut s = BatSolver::new();
    for _ in 0..n {
        s.new_var();
    }
    solve(&mut s);
    let var = ((live() - before) as f64 - base) / n as f64;
    drop(s);
    // A circuit of `n` gates over `n` leaves, each gate over two random earlier nodes.
    let before = live();
    let mut s = BatSolver::new();
    let mut seed = 1u64;
    let mut pick = |m: usize| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((seed >> 33) as usize) % m
    };
    let vars: Vec<_> = (0..2 * n).map(|_| s.new_var()).collect();
    for g in n..2 * n {
        let (a, b) = (pick(g), pick(g));
        sc_sat::gates::add_and(
            &mut s,
            sc_sat::Lit::pos(vars[g]),
            sc_sat::Lit::pos(vars[a]),
            sc_sat::Lit::neg(vars[b]),
        );
    }
    solve(&mut s);
    let total = (live() - before) as f64;
    drop(s);
    Unit {
        base,
        var,
        gate: (total - base - 2.0 * n as f64 * var) / n as f64,
    }
}

/// Words of eight bytes.
fn words(bytes: f64) -> u64 {
    (bytes / 8.0).round() as u64
}

/// The table: one row for each part, in words of eight bytes, with the share of the total.
pub(crate) fn table(h: &HeapParts, u: &Unit) {
    let per_var = u.var;
    let c = |k: &str| *h.counts.get(k).unwrap_or(&0) as f64;
    let b = |k: &str| *h.bytes.get(k).unwrap_or(&0) as f64;
    let vars = c("solver variables");
    let gate_vars = c("variables of loaded gates");
    let acts = c("activation variables");
    let sat = b("sat solver");
    let mut rows: Vec<(String, f64)> = vec![
        ("sat: variables of gates".into(), gate_vars * per_var),
        (
            "sat: variables without gates".into(),
            (vars - gate_vars - acts).max(0.0) * per_var,
        ),
        ("sat: activation variables".into(), acts * per_var),
        ("sat: clauses of gates".into(), gate_vars * u.gate),
        ("sat: base of a solver".into(), c("frame solvers") * u.base),
        (
            "sat: clauses of lemmas, learnt clauses, the rest".into(),
            sat - vars * per_var - gate_vars * u.gate - c("frame solvers") * u.base,
        ),
    ];
    let rest = [
        "lemma clauses kept for renewal",
        "model, core, assumptions",
        "domain",
        "loaded marks",
        "node numbering",
        "lifter sat solver",
        "lifter tables",
        "other engines",
        "lemmas of the frames",
        "obligations",
        "lemma clauses of the infinite frame",
        "activity",
        "copy of the system",
        "cone of the property",
    ];
    for k in rest {
        if h.bytes.contains_key(k) {
            rows.push((k.into(), b(k)));
        }
    }
    let total: f64 = rows.iter().map(|r| r.1).sum();
    println!(
        "solvers {} | variables {} (gates {}, activation {}) | nodes of the system {} | lemma clauses in solvers {}",
        c("frame solvers"),
        vars,
        gate_vars,
        acts,
        c("nodes of the system") / c("frame solvers").max(1.0),
        c("lemma clauses"),
    );
    println!(
        "unit costs: base of a solver {:.0} words, variable {:.1} words, the clauses of a gate {:.1} words",
        u.base / 8.0,
        per_var / 8.0,
        u.gate / 8.0
    );
    println!("{:<44} {:>12} {:>6}", "part", "words", "share");
    for (name, bytes) in &rows {
        println!(
            "{:<44} {:>12} {:>5.1}%",
            name,
            words(*bytes),
            100.0 * bytes / total
        );
    }
    println!("{:<44} {:>12}", "total", words(total));
}
