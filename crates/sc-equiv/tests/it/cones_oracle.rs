//! A certificate of the engine `cones` as an invariant for certifaiger.
//!
//! The model is the miter from reset, with the x rail in the registers of gold. Its witness is the same
//! circuit with the property that the register map says: after the first step a gold register bit is
//! x or has the value of its entry. The first step has the initial values. certifaiger (and the own
//! checker of its obligations) decides whether that is an inductive invariant that implies the bads
//! of the miter. It knows nothing of the claims of one step, so this looks at the whole argument, from the
//! claims to the runs from reset.
//!
//! It works for a reset phase of one step at most: in a longer one a register may differ from its entry
//! in between, and what it holds then is no function of the state.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::path::Path;

use sc_equiv::aig::aig::Node;
use sc_equiv::aig::{Aig, Form, Init, Lit, Side, write};
use sc_equiv::cert::checker::check::{Options, check};
use sc_equiv::cert::checker::cones::file::{Certificate, Entry};
use sc_equiv::cones::testing::{Found, check_with};
use sc_equiv::model::miter::Miter;
use sc_equiv::model::rules::Rules;
use sc_equiv::model::step::{Step, one_step};
use sc_equiv::testing::EngineSolver;

use crate::cones_random::{Case, Count, Starts, draw, draw_states};

/// The witness of `cert` for `m`: the bads of the miter, and one for each gold register bit whose entry
/// `found` holds, each flop with an entry and each fact that a claim reads, and each initial value.
fn witness(m: &Miter, step: &Step, cert: &Certificate, found: &Found) -> Aig {
    let (held, read) = (&found.held, &found.flops_held);
    let first = m.first.unwrap();
    let mut b = Aig::builder();
    let mut ids = Vec::new();
    let names: Vec<&str> = m.model.inputs().map(|i| i.0).collect();
    for var in 1..=m.model.num_vars() {
        match m.model.node(var).unwrap() {
            Node::Input(k) => _ = b.input(names[k]),
            Node::Latch(id) => {
                let l = &m.model.latches()[id.index()];
                ids.push(b.latch(l.name.clone(), l.init));
            }
            Node::And(x, y) => _ = b.and(x, y),
        }
    }
    for (id, l) in ids.iter().zip(m.model.latches()) {
        b.set_next(*id, l.next);
    }
    for (n, l) in m.model.bads() {
        b.bad(n.clone(), *l);
    }
    for l in m.model.latches() {
        let q = Lit::new(l.var, false);
        let wrong = match l.init {
            Init::Zero => q,
            Init::One => !q,
            Init::Free => continue,
        };
        if q != first {
            let bad = b.and(first, wrong);
            b.bad(format!("start of {}", l.name), bad);
        }
    }
    let latch = |side, bit| *m.reg_bits.iter().find(|e| *e.1 == (side, bit)).unwrap().0;
    for ((g, e), _) in step.gold.iter().zip(&cert.map).zip(held).filter(|x| *x.1) {
        let v = latch(Side::Gold, g.bit);
        let to = match e.unwrap() {
            Entry::Constant(one) => Lit::new(0, one),
            Entry::Latch(l, inverted) => {
                let q = latch(Side::Impl, step.imp_bits[l as usize - step.gold.len()]);
                if inverted { !q } else { q }
            }
        };
        let (p, q) = (b.and(v, !to), b.and(!v, to));
        let differ = !b.and(!p, !q);
        // The latch of the x rail follows that of the value. (`Miter::rails` can give the rail of
        // another signal with the same value.)
        let at = m.model.latches().iter().position(|l| l.var == v.var());
        let [value, rail] = [0, 1].map(|k| m.model.latches().get(at.unwrap() + k));
        let name = format!("{}.x", value.unwrap().name);
        let rail = rail.filter(|l| l.name == name);
        let known = rail.map_or(Lit::TRUE, |l| !Lit::new(l.var, false));
        let bad = b.and(known, differ);
        let bad = b.and(!first, bad);
        b.bad(format!("entry of {}", g.latch.var()), bad);
    }
    // The entries of the flops that a claim reads.
    let flop = |l: u32| latch(Side::Impl, step.imp_bits[l as usize - step.gold.len()]);
    for (l, e) in cert.flops.iter().filter(|f| read.contains(&f.0)) {
        let to = match *e {
            Entry::Constant(one) => Lit::new(0, one),
            Entry::Latch(l, inverted) => Lit::new(flop(l).var(), inverted),
        };
        let v = flop(*l);
        let (p, q) = (b.and(v, !to), b.and(!v, to));
        let bad = !b.and(!p, !q);
        let bad = b.and(!first, bad);
        b.bad(format!("entry of flop {l}"), bad);
    }
    for k in &found.facts_held {
        let f = &cert.facts[*k];
        let mut none = Lit::TRUE;
        for v in &f.values {
            let mut all = Lit::TRUE;
            for (l, one) in f.flops.iter().zip(v) {
                let q = flop(*l);
                match one {
                    Some(true) => all = b.and(all, q),
                    Some(false) => all = b.and(all, !q),
                    None => {}
                }
            }
            none = b.and(none, !all);
        }
        let bad = b.and(!first, none);
        b.bad(format!("fact {k}"), bad);
    }
    b.finish().unwrap()
}

fn bytes(aig: &Aig) -> Vec<u8> {
    let mut out = Vec::new();
    write(aig, &mut out, Form::Binary).unwrap();
    out
}

/// The model and the witness of the case of `seed` when every compared bit of it is proved, some
/// register bit is mapped to a flop and the reset phase is short; with `other`, the entry of the first
/// such bit is the complement.
fn pair(seed: u64, other: bool) -> Option<[Vec<u8>; 2]> {
    of_case(draw(seed, &mut Count::default())?, seed, other).map(|x| x.0)
}

/// The same for a case, and the number of facts in the witness, at its end.
fn of_case(case: Case, seed: u64, other: bool) -> Option<([Vec<u8>; 2], usize)> {
    let Case {
        gold,
        imp,
        spec,
        faults,
        facts,
        ..
    } = case;
    if spec.reset_steps > 1 {
        return None;
    }
    let rules = Rules::exact();
    let with = (&faults[..], None, &facts);
    let found: Found = check_with((&gold, &imp), &spec, &rules, seed, with).unwrap();
    let all = vec![true; found.proved.len()];
    let mut cert = found.files.certificate.clone();
    found.files.check(&cert, &all).ok()?;
    let flop = |k: &usize| found.held[*k] && matches!(cert.map[*k], Some(Entry::Latch(..)));
    let k = (0..found.held.len()).find(flop)?;
    let step = one_step(
        &gold,
        &imp,
        &spec,
        &rules,
        &std::collections::BTreeSet::new(),
    )
    .unwrap();
    let m = Starts::of(&cert, &step).miter(&gold, &imp, &spec, rules);
    if other && let Some(Entry::Latch(_, inverted)) = &mut cert.map[k] {
        *inverted ^= true;
        // For a register that is always x the complement is as good.
        if found.files.check(&cert, &all).is_ok() {
            return None;
        }
    }
    let w = witness(&m, &step, &cert, &found);
    Some(([bytes(&m.model), bytes(&w)], found.facts_held.len()))
}

/// Every certificate that the checker of the claims accepts is an inductive invariant of the miter.
#[test]
fn an_accepted_certificate_is_an_invariant_of_the_miter() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 300));
    let (mut accepted, mut refused) = (0, 0);
    for seed in from..from + runs {
        for other in [false, true] {
            let Some(files) = pair(seed, other) else {
                continue;
            };
            let [m, w] = files.map(|f| sc_equiv::cert::checker::aiger::read(&f[..]).unwrap());
            let r = check(&m, &w, &EngineSolver, &Options::default()).unwrap();
            assert!(other || r.accepted(), "seed {seed}: {:?}", r.failed);
            // An entry that the claims refuse can still be an invariant of the miter: the claims
            // are stricter.
            accepted += u32::from(!other);
            refused += u32::from(!r.accepted());
        }
    }
    println!("{accepted} accepted, {refused} refused");
    let least = u32::try_from(runs / 20).unwrap();
    assert!(
        accepted >= least && refused >= least / 2,
        "{accepted} {refused}"
    );
}

/// The same for claims that rest on facts: the entries and the facts together are inductive. Without the
/// facts most are not.
#[test]
fn facts_are_a_part_of_the_invariant() {
    let env = |name: &str, d: u64| std::env::var(name).map_or(d, |v| v.parse().unwrap());
    let (from, runs) = (env("SC_CONES_SEED", 1), env("SC_CONES_RUNS", 100));
    let (mut accepted, mut needed) = (0, 0);
    for seed in from..from + runs {
        let Some(case) = draw_states(seed, &mut Count::default()) else {
            continue;
        };
        let Some((files, facts @ 1..)) = of_case(case, seed, false) else {
            continue;
        };
        let [m, w] = files.map(|f| sc_equiv::cert::checker::aiger::read(&f[..]).unwrap());
        let r = check(&m, &w, &EngineSolver, &Options::default()).unwrap();
        assert!(r.accepted(), "seed {seed}: {:?}", r.failed);
        accepted += 1;
        let mut without = w.clone();
        without.props.truncate(without.props.len() - facts);
        let r = check(&m, &without, &EngineSolver, &Options::default()).unwrap();
        needed += u32::from(!r.accepted());
    }
    println!("{accepted} accepted, {needed} of them not without the facts");
    assert!(accepted >= 4 && needed >= 2, "{accepted} {needed}");
}

/// Some of these pairs are fixtures of `sc-equiv-cert`, where certifaiger itself decides them
/// (`agree.rs`). With `SC_UPDATE_FIXTURES=1` the test rewrites them.
#[test]
fn cone_map_fixtures_are_current() {
    let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
    let dir = Path::new(crate::manifest_dir()).join("../sc-equiv-cert/tests/fixtures");
    for (name, other) in [("ok", false), ("wrong", true)] {
        let files = (1..).filter_map(|seed| pair(seed, other)).take(6);
        for (k, [m, w]) in files.enumerate() {
            for (kind, now) in [("model", m), ("witness", w)] {
                let path = dir.join(format!("cone-map-{name}{k}.{kind}.aig"));
                if update {
                    std::fs::write(&path, &now).unwrap();
                }
                let held =
                    std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
                assert!(held == now, "{} is another file", path.display());
            }
        }
    }
}
