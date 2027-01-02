//! Group 3: gate sizing against a closed form and against brute force, graded on `size_by_gain`.
//!
//! The delay of a gate is the fitted plane of its sky130 arcs at a fixed input slew of 20 ps (the
//! worst of the arcs and of both edges), at the gain `load / input capacitance`. Every net has a
//! register sink or a gate sink, so every path ends at a timed endpoint and starts at a primary
//! input driven by a fixed `inv_2`.
//!
//! - `chain-*`: `nand2 -> inv -> n x inv_4`. The best is the least path delay over the discrete
//!   sizes of the two gates (exhaustive). The closed form (equal effort per stage, the stage
//!   count fixed at three with the input driver) is a lower bound of every discrete size and is
//!   asserted to hold.
//! - `dag-*`: six gates (inverters and two-input nands, three sizes each) from a fixed seed,
//!   7 primary inputs, a register on every output; 729 assignments by brute force.
//!
//! Mutation: the target gain of `size_by_gain` is 2 instead of 4 (`TARGET`); every row moves.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_core::id::InstId;
use craft_db::{Db, LibSet, MasterRef, Txn};
use sc_opt::rewrite::fixtures::{chain, sky130};
use sc_opt::rewrite::{RoundView, size_by_gain};
use sc_synth::net_region::NetView;

use super::limits::{Dir, grade};
use super::model::Rng;
use super::nets::par_map;

const TARGET: f64 = 4.0;
const SLEW_PS: f64 = 20.0;
const PI_DRIVER: &str = "inv_2";

fn full(n: &str) -> String {
    format!("sky130_fd_sc_hd__{n}")
}

/// The input capacitance of pin `pin` of a cell in fF.
fn cap(libs: &LibSet, cell: &str, pin: &str) -> f64 {
    let m = libs.master(libs.cell(&full(cell)).unwrap());
    m.pins.iter().find(|p| p.name == pin).unwrap().cap_ff
}

/// The delay of a cell at a load in ps: the worst arc and edge of the fitted plane.
fn delay(libs: &LibSet, cell: &str, load: f64) -> f64 {
    let m = libs.master(libs.cell(&full(cell)).unwrap());
    let cin = cap(libs, cell, "A");
    let mut d = f64::NEG_INFINITY;
    for a in &m.arcs {
        if let Some(f) = &a.fit {
            for e in [&f.rise, &f.fall].into_iter().flatten() {
                d = d.max(e.delay_ps(load / cin, SLEW_PS));
            }
        }
    }
    assert!(d.is_finite(), "{cell} has no fitted arc");
    d
}

/// The closed form for the stages `cells` (names) behind a driver `0` with the input capacitance
/// `cin0` and the load `load`: with `h_i` the gain of stage `i`, the delay `sum a_i + b_i h_i`
/// at the product `prod h_i = load / cin0` is least when every `b_i h_i` is equal, `n` times
/// `(F prod b_i)^(1/n)` plus the sum of the `a_i`. The value is the larger of the two edges'.
fn closed_form(libs: &LibSet, stages: &[&str], load: f64, cin0: f64) -> f64 {
    let mut worst = f64::NEG_INFINITY;
    for edge in 0..2 {
        let (mut sum_a, mut prod_b) = (0.0, 1.0);
        for s in stages {
            let m = libs.master(libs.cell(&full(s)).unwrap());
            let f = m.arcs.iter().find_map(|a| a.fit.clone()).unwrap();
            let e = [&f.rise, &f.fall][edge].clone().unwrap();
            sum_a += e.at_slew(SLEW_PS).p_ps;
            prod_b *= e.b_ps;
        }
        let n = stages.len() as f64;
        worst = worst.max(n * (load / cin0 * prod_b).powf(1.0 / n) + sum_a);
    }
    worst
}

fn master_name(t: &Txn<'_>, libs: &LibSet, i: InstId) -> String {
    let MasterRef::LibCell(c) = *t.design().insts.master.get(i.raw()) else {
        unreachable!()
    };
    libs.master(c)
        .name
        .strip_prefix("sky130_fd_sc_hd__")
        .unwrap()
        .to_owned()
}

fn sized(
    db: &mut Db,
    libs: &LibSet,
    created: &[InstId],
    target: f64,
    excluded: impl Fn(&str) -> bool,
) -> Vec<String> {
    let snap = db.snapshot();
    let view = NetView::new(&snap.design);
    let sizes = sc_buffer::Sizes::new(libs, excluded);
    let rv = RoundView {
        nets: &view,
        port_load: &|_| Ok(0.0),
    };
    let mut t = db.begin();
    size_by_gain(&mut t, &rv, &sizes, created, &[], target).unwrap();
    created.iter().map(|&i| master_name(&t, libs, i)).collect()
}

const NAND2: [&str; 4] = ["nand2_1", "nand2_2", "nand2_4", "nand2_8"];
const INV: [&str; 7] = [
    "inv_1", "inv_2", "inv_4", "inv_6", "inv_8", "inv_12", "inv_16",
];

fn chain_delay(libs: &LibSet, nand: &str, inv: &str, load: f64) -> f64 {
    delay(libs, PI_DRIVER, cap(libs, nand, "A"))
        + delay(libs, nand, cap(libs, inv, "A"))
        + delay(libs, inv, load)
}

#[test]
fn a_gate_chain_against_the_discrete_best_and_the_closed_form() {
    let libs = sky130();
    let fanouts = [2usize, 4, 8, 16, 32, 64];
    let got = par_map(&fanouts, &|&n: &usize| {
        let (mut db, u1, u2) = chain(n);
        let load = n as f64 * cap(libs, "inv_4", "A");
        let names = sized(&mut db, libs, &[u1, u2], TARGET, |n| {
            // Only the sizes of the search are targets (the sink `inv_4` is not resized).
            let k = n.strip_prefix("sky130_fd_sc_hd__").unwrap_or(n);
            !NAND2.contains(&k) && !INV.contains(&k)
        });
        let today = chain_delay(libs, &names[0], &names[1], load);
        let mut best = f64::INFINITY;
        for a in NAND2 {
            for b in INV {
                best = best.min(chain_delay(libs, a, b, load));
            }
        }
        let bound = closed_form(
            libs,
            &["inv_2", "nand2_1", "inv_1"],
            load,
            cap(libs, PI_DRIVER, "A"),
        );
        assert!(
            bound <= best + 1e-9,
            "closed form {bound} above discrete {best}"
        );
        (today, best)
    });
    for (n, (today, best)) in fanouts.iter().zip(&got) {
        grade(
            &format!("chain-{n:02}-sinks-delay"),
            *today,
            *best,
            "exhaustive over the discrete sizes, closed form checked as a lower bound",
            Dir::Lower,
        );
    }
}

/// A gate of the DAG: `inv` or `nand2`, with its inputs: a primary input or an earlier gate.
#[derive(Clone, Debug, PartialEq)]
struct Gate {
    nand: bool,
    ins: Vec<Src>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Src {
    Pi(usize),
    Gate(usize),
}

const PIS: usize = 7;
const GATES: usize = 6;

fn random_dag(seed: u64) -> Vec<Gate> {
    let mut r = Rng(seed);
    (0..GATES)
        .map(|g| {
            let nand = r.below(3) > 0;
            let pick = |r: &mut Rng| {
                // Mostly a recent gate, else a primary input.
                if g > 0 && r.below(3) > 0 {
                    Src::Gate(r.below(g as u64) as usize)
                } else {
                    Src::Pi(r.below(PIS as u64) as usize)
                }
            };
            let a = pick(&mut r);
            let ins = if nand { vec![a, pick(&mut r)] } else { vec![a] };
            Gate { nand, ins }
        })
        .collect()
}

fn kind(g: &Gate, size: usize) -> String {
    let (k, sizes) = if g.nand {
        ("nand2", [1, 2, 4])
    } else {
        ("inv", [1, 2, 4])
    };
    format!("{k}_{}", sizes[size])
}

const FLOP: &str = "dfxtp_1";

/// The worst arrival over the outputs for the sizes `size[g]` (index 0 to 2).
fn worst_arrival(libs: &LibSet, dag: &[Gate], size: &[usize]) -> f64 {
    let pin_names = ["A", "B"];
    let mut load = vec![0.0; dag.len()];
    let mut pi_load = [0.0; PIS];
    let mut fanout = vec![0usize; dag.len()];
    for (g, gate) in dag.iter().enumerate() {
        let name = kind(gate, size[g]);
        for (k, s) in gate.ins.iter().enumerate() {
            let c = cap(libs, &name, pin_names[k]);
            match *s {
                Src::Pi(p) => pi_load[p] += c,
                Src::Gate(j) => {
                    load[j] += c;
                    fanout[j] += 1;
                }
            }
        }
    }
    let mut arr = vec![0.0; dag.len()];
    let mut worst = f64::NEG_INFINITY;
    for (g, gate) in dag.iter().enumerate() {
        if fanout[g] == 0 {
            load[g] += cap(libs, FLOP, "D");
        }
        let at_in = gate
            .ins
            .iter()
            .map(|s| match *s {
                Src::Pi(p) => delay(libs, PI_DRIVER, pi_load[p]),
                Src::Gate(j) => arr[j],
            })
            .fold(f64::NEG_INFINITY, f64::max);
        arr[g] = at_in + delay(libs, &kind(gate, size[g]), load[g]);
        if fanout[g] == 0 {
            worst = worst.max(arr[g]);
        }
    }
    worst
}

/// The design of a DAG with every gate at size 1 and a register on every output; the gates.
fn dag_design(libs: &LibSet, dag: &[Gate]) -> (Db, Vec<InstId>) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let cell = |n: &str| libs.cell(&full(n)).unwrap();
    let put = |t: &mut Txn<'_>, name: &str, c: &str, pins: &[(&str, craft_core::id::NetId)]| {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(cell(c)))
            .unwrap();
        for &(p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        i
    };
    let pi: Vec<_> = (0..PIS)
        .map(|p| {
            let src = t
                .add_net(craft_db::ROOT_SCOPE, &format!("pi_in{p}"), top)
                .unwrap();
            let n = t
                .add_net(craft_db::ROOT_SCOPE, &format!("pi{p}"), top)
                .unwrap();
            put(&mut t, &format!("d{p}"), PI_DRIVER, &[("A", src), ("Y", n)]);
            n
        })
        .collect();
    let outs: Vec<_> = (0..dag.len())
        .map(|g| {
            t.add_net(craft_db::ROOT_SCOPE, &format!("n{g}"), top)
                .unwrap()
        })
        .collect();
    let mut used = vec![false; dag.len()];
    let mut gates = Vec::new();
    for (g, gate) in dag.iter().enumerate() {
        let pins = ["A", "B"];
        let mut conn: Vec<(&str, craft_core::id::NetId)> = Vec::new();
        for (k, s) in gate.ins.iter().enumerate() {
            let n = match *s {
                Src::Pi(p) => pi[p],
                Src::Gate(j) => {
                    used[j] = true;
                    outs[j]
                }
            };
            conn.push((pins[k], n));
        }
        conn.push(("Y", outs[g]));
        gates.push(put(&mut t, &format!("g{g}"), &kind(gate, 0), &conn));
    }
    for g in 0..dag.len() {
        if !used[g] {
            let q = t
                .add_net(craft_db::ROOT_SCOPE, &format!("q{g}"), top)
                .unwrap();
            put(&mut t, &format!("r{g}"), FLOP, &[("D", outs[g]), ("Q", q)]);
        }
    }
    let _ = t.commit("dag");
    (db, gates)
}

#[test]
fn random_six_gate_dags_against_brute_force() {
    let libs = sky130();
    let seeds: Vec<u64> = (0..8).map(|i| 0x6A7E + i).collect();
    let got = par_map(&seeds, &|&seed: &u64| {
        let dag = random_dag(seed);
        let (mut db, gates) = dag_design(libs, &dag);
        // Every output ends at a register: the endpoints are timed.
        assert!(db.snapshot().design.insts.len() as usize > PIS + GATES);
        let names = sized(&mut db, libs, &gates, TARGET, |n| {
            // Only the three sizes of the search are targets.
            let k = n.strip_prefix("sky130_fd_sc_hd__").unwrap_or(n);
            !["inv_1", "inv_2", "inv_4", "nand2_1", "nand2_2", "nand2_4"].contains(&k)
        });
        let size: Vec<usize> = names
            .iter()
            .map(|n| {
                let k: usize = n.rsplit('_').next().unwrap().parse().unwrap();
                match k {
                    1 => 0,
                    2 => 1,
                    _ => 2,
                }
            })
            .collect();
        // A size outside the three of the search is a pick of the engine the oracle does not
        // model: count it as the largest of the three and keep the case honest by asserting none.
        assert!(
            names.iter().all(|n| {
                let k: usize = n.rsplit('_').next().unwrap().parse().unwrap();
                [1, 2, 4].contains(&k)
            }),
            "{names:?}"
        );
        let today = worst_arrival(libs, &dag, &size);
        let mut best = f64::INFINITY;
        for code in 0..3usize.pow(GATES as u32) {
            let mut c = code;
            let s: Vec<usize> = (0..GATES)
                .map(|_| {
                    let v = c % 3;
                    c /= 3;
                    v
                })
                .collect();
            best = best.min(worst_arrival(libs, &dag, &s));
        }
        (today, best)
    });
    grade(
        "dag-6gates-delay",
        got.iter().map(|g| g.0).sum(),
        got.iter().map(|g| g.1).sum(),
        "brute force over the 729 assignments of three sizes, summed over 8 DAGs",
        Dir::Lower,
    );
}
