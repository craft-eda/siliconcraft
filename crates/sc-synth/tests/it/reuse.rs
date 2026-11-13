//! The result cache of `synth.logic_opt` windows: one worker run for equal windows, the same
//! netlist with reuse on and off and at any thread count, collisions that do not splice the
//! stored answer, and a work budget that passes or fails alike.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, c are signals"
)]

use std::sync::Arc;

use sc_bit::aiger::{JobSpec, export_job};
use sc_bit::{BModuleId, BitIr};
use sc_core::id::DpRegionId;
use sc_kernel::{Job, determinism_check};
use sc_synth::logic_opt::cache::{Canon, Claim, Context, Key, Parts, ResultCache, canonical};
use sc_synth::logic_opt::{JobStatus, LogicOptOpts, OptReport, logic_opt, selfcheck_seed};
use sc_synth::{logic_opt_cached, logic_opt_planned};

use super::logic_opt::{Rig, equal, match_lib, opts};

/// One region per slice, so one job per slice. Kind 0 is `(a & b) & c` built twice (two
/// outputs), kind 1 is `a & b` built twice. Slices of one kind are equal windows.
fn slices(kinds: &[u8]) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    for (i, &k) in kinds.iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        let r = Some(DpRegionId::new(i));
        let a = ir.add_input(m, "a", i).unwrap();
        let b = ir.add_input(m, "b", i).unwrap();
        let c = ir.add_input(m, "c", i).unwrap();
        let x1 = ir.and(m, a, b, r).unwrap();
        let x2 = ir.and(m, a, b, r).unwrap();
        let (y1, y2) = if k == 0 {
            (ir.and(m, x1, c, r).unwrap(), ir.and(m, x2, c, r).unwrap())
        } else {
            (x1, x2)
        };
        ir.add_output(m, "y1", i, y1).unwrap();
        ir.add_output(m, "y2", i, y2).unwrap();
    }
    (ir, m)
}

fn with_reuse(reuse: bool) -> LogicOptOpts {
    LogicOptOpts { reuse, ..opts() }
}

fn run(ir0: &BitIr, o: &LogicOptOpts) -> (BitIr, OptReport) {
    let rig = Rig::new("strash");
    let mut ir = ir0.clone();
    let r = logic_opt(&mut ir, &rig.env(), match_lib(), o).unwrap();
    (ir, r)
}

#[test]
fn equal_windows_run_the_worker_once() {
    let (ir0, _) = slices(&[0, 0, 0, 0]);
    let (_, on) = run(&ir0, &with_reuse(true));
    assert_eq!(on.jobs.len(), 4);
    assert_eq!(on.count(JobStatus::Accepted), 4);
    assert_eq!(on.reuse.windows, 4);
    assert_eq!(on.reuse.keys, 1);
    assert_eq!(on.reuse.runs, 1);
    assert_eq!(on.reuse.hits, 3);
    let (_, off) = run(&ir0, &with_reuse(false));
    assert_eq!(off.reuse.runs, 4);
    assert_eq!(off.reuse.hits, 0);
    // The key is computed with reuse off too.
    assert_eq!(off.reuse.keys, 1);
}

#[test]
fn the_netlist_is_the_same_with_reuse_on_and_off() {
    let (ir0, _) = slices(&[0, 1, 0, 1, 0, 0]);
    let (on, ron) = run(&ir0, &with_reuse(true));
    let (off, roff) = run(&ir0, &with_reuse(false));
    assert!(on.content_eq(&off));
    assert!(!on.content_eq(&ir0));
    assert_eq!(ron.reuse.keys, 2);
    assert_eq!(ron.reuse.runs, 2);
    assert_eq!(roff.reuse.runs, 6);
    assert_eq!(ron.jobs, roff.jobs);
    assert_eq!(ron.splice, roff.splice);
}

#[test]
fn the_netlist_is_the_same_at_any_thread_count() {
    #[derive(Debug)]
    struct Snap(BitIr, OptReport);
    impl PartialEq for Snap {
        fn eq(&self, o: &Snap) -> bool {
            self.0.content_eq(&o.0) && self.1 == o.1
        }
    }
    let (ir0, _) = slices(&[0, 1, 0, 1, 0, 0, 1, 0]);
    let rig = Rig::new("strash");
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt(&mut ir, &rig.env(), match_lib(), &with_reuse(true)).unwrap();
        Snap(ir, r)
    });
    assert_eq!(snap.1.reuse.runs, 2);
}

#[test]
fn a_diagnostic_of_a_key_is_reported_once_with_the_windows_that_share_it() {
    let (ir0, _) = slices(&[0, 0, 0]);
    let o = LogicOptOpts {
        accept_gain: 0.9,
        ..with_reuse(true)
    };
    let (_, on) = run(&ir0, &o);
    assert_eq!(on.diags.len(), 1, "{:?}", on.diags);
    assert_eq!(on.diags[0].code().as_str(), "SYN0202");
    assert!(
        on.diags[0].message.contains("`top/dp0`"),
        "{}",
        on.diags[0].message
    );
    assert!(
        on.diags[0].message.contains("3 windows"),
        "{}",
        on.diags[0].message
    );
    let (_, off) = run(&ir0, &LogicOptOpts { reuse: false, ..o });
    assert_eq!(off.diags.len(), 3);
}

#[test]
fn a_forced_collision_does_not_splice_the_stored_answer() {
    // Every window gets the one key; the two kinds differ in form.
    let (ir0, _) = slices(&[0, 1, 0, 1]);
    let rig = Rig::new("strash");
    let mut ir = ir0.clone();
    let cache = ResultCache::with_key_fn(|_, _| Key([7; 16]));
    let r = logic_opt_cached(
        &mut ir,
        &rig.env(),
        match_lib(),
        &with_reuse(true),
        None,
        &|_, _| {},
        &cache,
    )
    .unwrap();
    // The other kind of the first window collides each time, whichever window ran first.
    assert_eq!(r.reuse.collisions, 2, "{:?}", r.reuse);
    assert!(
        r.diags.iter().any(|d| d.code().as_str() == "SYN0208"),
        "{:?}",
        r.diags
    );
    let (off, _) = run(&ir0, &with_reuse(false));
    assert!(ir.content_eq(&off));
    // One entry only: a collision is not memoised.
    assert_eq!(cache.len(), 1);
}

#[test]
fn windows_with_other_contexts_do_not_share_a_result() {
    let (ir, _) = slices(&[0]);
    let spec = {
        let jobs = sc_synth::jobs(&ir, ir.modules()[0], true);
        jobs[0].clone()
    };
    let (aig, _) = export_job(&ir, &spec).unwrap();
    let Canon { form, .. } = canonical(&aig);
    let plain = Arc::new(Parts {
        form: form.clone(),
        context: Context::empty(),
    });
    let tied = Arc::new(Parts {
        form: form.clone(),
        context: Context::new(vec![(0, true)], vec![], vec![]),
    });
    let apart = Arc::new(Parts {
        form: form.clone(),
        context: Context::new(vec![(0, false)], vec![], vec![]),
    });
    let eq = Arc::new(Parts {
        form,
        context: Context::new(vec![], vec![(0, 1, false)], vec![]),
    });
    let cache = ResultCache::new();
    let keys: Vec<Key> = [&plain, &tied, &apart, &eq]
        .iter()
        .map(|p| cache.key(p))
        .collect();
    for (i, a) in keys.iter().enumerate() {
        for b in &keys[i + 1..] {
            assert_ne!(a, b);
        }
        assert_eq!(
            cache.claim(*a, &[&plain, &tied, &apart, &eq][i].clone()),
            Claim::Vacant
        );
    }
    assert_eq!(cache.claim(keys[0], &plain), Claim::Hit);
    // The same key with another context is caught by the full comparison.
    let forced = ResultCache::with_key_fn(|_, _| Key([1; 16]));
    let k = forced.key(&plain);
    assert_eq!(forced.claim(k, &plain), Claim::Vacant);
    assert_eq!(forced.claim(k, &tied), Claim::Collision);
    assert_eq!(forced.claim(k, &plain), Claim::Hit);
}

/// The same window run with another number of recipes is another key, and a forced key
/// collision is caught by the full comparison.
#[test]
fn a_window_run_with_another_recipe_is_a_cache_miss() {
    let (ir, _) = slices(&[0]);
    let spec = {
        let jobs = sc_synth::jobs(&ir, ir.modules()[0], true);
        jobs[0].clone()
    };
    let (aig, _) = export_job(&ir, &spec).unwrap();
    let Canon { form, .. } = canonical(&aig);
    let one = Arc::new(Parts {
        form: form.clone(),
        context: Context::empty().with_recipes(1),
    });
    let two = Arc::new(Parts {
        form,
        context: Context::empty().with_recipes(2),
    });
    let cache = ResultCache::new();
    let (k1, k2) = (cache.key(&one), cache.key(&two));
    assert_ne!(k1, k2);
    assert_eq!(cache.claim(k1, &one), Claim::Vacant);
    assert_eq!(cache.claim(k2, &two), Claim::Vacant);
    assert_eq!(cache.claim(k1, &one), Claim::Hit);
    let forced = ResultCache::with_key_fn(|_, _| Key([1; 16]));
    let k = forced.key(&one);
    assert_eq!(forced.claim(k, &one), Claim::Vacant);
    assert_eq!(forced.claim(k, &two), Claim::Collision);
}

/// A window built in another order of inputs and gates has the same form.
#[test]
fn the_form_does_not_depend_on_the_order_of_the_nodes() {
    let build = |swap: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("t");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let (p, q) = if swap { (c, a) } else { (a, c) };
        let x = ir.and(m, p, b, None).unwrap();
        let y = ir.and(m, x.not(), q, None).unwrap();
        ir.add_output(m, "o", 0, y).unwrap();
        let spec = JobSpec {
            module: m,
            region: None,
            inputs: vec![a, b, c],
            outputs: vec![y],
        };
        let (aig, _) = export_job(&ir, &spec).unwrap();
        canonical(&aig)
    };
    let one = build(false);
    let two = build(true);
    // `(a & b) & c` and `(c & b) & a` with the complement on the inner gate: the same shape
    // with the outer leaf and the inner leaf exchanged.
    assert_eq!(one.form, two.form);
    assert_ne!(one.in_perm, two.in_perm);
    let other = {
        let mut ir = BitIr::new();
        let m = ir.add_module("t");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let x = ir.and(m, a, b, None).unwrap();
        let y = ir.and(m, x, c, None).unwrap();
        ir.add_output(m, "o", 0, y).unwrap();
        let spec = JobSpec {
            module: m,
            region: None,
            inputs: vec![a, b, c],
            outputs: vec![y],
        };
        canonical(&export_job(&ir, &spec).unwrap().0)
    };
    // No complement on the inner gate: a different function, a different form.
    assert_ne!(one.form, other.form);
}

#[test]
fn the_work_budget_passes_and_fails_alike_with_reuse_on_and_off() {
    let (ir0, _) = slices(&[0, 0, 0, 0, 1, 1]);
    let rig = Rig::new("strash");
    let outcome = |reuse: bool, budget: u64| {
        let job = Job::new(Some(budget));
        let mut env = rig.env();
        env.job = &job;
        let mut ir = ir0.clone();
        logic_opt_planned(
            &mut ir,
            &env,
            match_lib(),
            &with_reuse(reuse),
            None,
            &|_, _| {},
        )
        .map(|_| ir)
        .map_err(|d| d[0].code().as_str().to_owned())
    };
    // The total charge: `1 + before + after` per window, counted from an unlimited run.
    let (_, r) = run(&ir0, &with_reuse(true));
    let total: u64 = r
        .jobs
        .iter()
        .map(|j| 1 + u64::from(j.before.ands) + u64::from(j.after.ands))
        .sum();
    for budget in [total, total - 1, total / 2, 3] {
        let on = outcome(true, budget);
        let off = outcome(false, budget);
        assert_eq!(on.is_ok(), off.is_ok(), "budget {budget}");
        if let (Ok(a), Ok(b)) = (&on, &off) {
            assert!(a.content_eq(b));
        }
        if let (Err(a), Err(b)) = (&on, &off) {
            assert_eq!(a, b);
        }
    }
    assert!(outcome(true, total).is_ok());
    assert!(outcome(true, total - 1).is_err());
    assert!(outcome(false, total - 1).is_err());
}

#[test]
fn collisions_and_diagnostics_do_not_depend_on_which_window_runs_first() {
    #[derive(Debug)]
    struct Snap(BitIr, OptReport);
    impl PartialEq for Snap {
        fn eq(&self, o: &Snap) -> bool {
            let key = |r: &OptReport| {
                (
                    r.reuse.collisions,
                    r.reuse.windows,
                    r.diags
                        .iter()
                        .map(|d| d.message.clone())
                        .collect::<Vec<_>>(),
                )
            };
            self.0.content_eq(&o.0) && key(&self.1) == key(&o.1)
        }
    }
    // Three equal windows and one other, all on one key: the first window in order decides
    // which one collides, not the thread that gets there first.
    let (ir0, _) = slices(&[0, 0, 0, 1]);
    let rig = Rig::new("strash");
    let o = LogicOptOpts {
        accept_gain: 0.9,
        ..with_reuse(true)
    };
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let cache = ResultCache::with_key_fn(|_, _| Key([3; 16]));
        let r = logic_opt_cached(
            &mut ir,
            &rig.env(),
            match_lib(),
            &o,
            None,
            &|_, _| {},
            &cache,
        )
        .unwrap();
        Snap(ir, r)
    });
    assert_eq!(snap.1.reuse.collisions, 1);
    let shared: Vec<&str> = snap
        .1
        .diags
        .iter()
        .filter(|d| d.message.contains("3 windows"))
        .map(|d| d.code().as_str())
        .collect();
    assert_eq!(shared, ["SYN0202"], "{:?}", snap.1.diags);
}

/// Windows that are equal up to the order of their inputs and outputs share a result, and the
/// answer is put back in each window's own order.
#[test]
fn a_hit_is_spliced_in_the_order_of_the_member() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    // Slice 0: inputs a, b, c in this order. Slice 1: the same logic with the inputs created
    // as c, b, a, the operands of the gates swapped and the outputs added the other way round.
    {
        let r = Some(DpRegionId::new(0));
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let x1 = ir.and(m, a, b, r).unwrap();
        let x2 = ir.and(m, a, b, r).unwrap();
        let y1 = ir.and(m, x1, c, r).unwrap();
        let y2 = ir.and(m, x2, c, r).unwrap();
        ir.add_output(m, "y1", 0, y1).unwrap();
        ir.add_output(m, "y2", 0, y2).unwrap();
    }
    {
        let r = Some(DpRegionId::new(1));
        let c = ir.add_input(m, "c", 1).unwrap();
        let b = ir.add_input(m, "b", 1).unwrap();
        let a = ir.add_input(m, "a", 1).unwrap();
        let x1 = ir.and(m, b, a, r).unwrap();
        let x2 = ir.and(m, b, a, r).unwrap();
        let y1 = ir.and(m, c, x1, r).unwrap();
        let y2 = ir.and(m, c, x2, r).unwrap();
        ir.add_output(m, "y2", 1, y2).unwrap();
        ir.add_output(m, "y1", 1, y1).unwrap();
    }
    let (out, r) = run(&ir, &with_reuse(true));
    assert_eq!(r.reuse.keys, 1, "{:?}", r.reuse);
    assert_eq!(r.reuse.runs, 1);
    assert_eq!(r.count(JobStatus::Accepted), 2);
    assert!(equal(&ir, &out, m));
    let (off, _) = run(&ir, &with_reuse(false));
    assert!(out.content_eq(&off));
}

#[test]
fn the_selfcheck_seed_follows_the_run_seed_and_the_key_only() {
    let (k1, k2) = (Key([1; 16]), Key([2; 16]));
    assert_eq!(selfcheck_seed(7, k1), selfcheck_seed(7, k1));
    assert_ne!(selfcheck_seed(7, k1), selfcheck_seed(7, k2));
    assert_ne!(selfcheck_seed(7, k1), selfcheck_seed(8, k1));
}

/// `s ? a : b` as `!(!(s & a) & !(!s & b))` in region `r`.
fn region_mux2(
    ir: &mut BitIr,
    m: BModuleId,
    r: Option<DpRegionId>,
    s: sc_bit::Lit,
    a: sc_bit::Lit,
    b: sc_bit::Lit,
) -> sc_bit::Lit {
    let x = ir.and(m, s, a, r).unwrap();
    let y = ir.and(m, s.not(), b, r).unwrap();
    ir.and(m, x.not(), y.not(), r).unwrap().not()
}

#[test]
fn frozen_shapes_stay_out_of_the_windows_the_cache_shares() {
    // Three equal slices, each a four-way multiplexer beside doubled logic. The windows hold
    // the doubled logic only (the shape is not exported), so the key is the one of that logic:
    // the three windows are equal and run once, and the gates of every shape stay.
    let mut ir0 = BitIr::new();
    let m = ir0.add_module("top");
    let mut shapes = Vec::new();
    for i in 0..3u32 {
        let r = Some(DpRegionId::new(i));
        let s0 = ir0.add_input(m, "s0", i).unwrap();
        let s1 = ir0.add_input(m, "s1", i).unwrap();
        let d: Vec<_> = (0..4u32)
            .map(|k| ir0.add_input(m, &format!("d{k}"), i).unwrap())
            .collect();
        let first = ir0.nodes_of(m).len();
        let lo = region_mux2(&mut ir0, m, r, s0, d[1], d[0]);
        let hi = region_mux2(&mut ir0, m, r, s0, d[3], d[2]);
        let root = region_mux2(&mut ir0, m, r, s1, hi, lo);
        shapes.extend(ir0.nodes_of(m)[first..].to_vec());
        ir0.add_output(m, "o", i, root).unwrap();
        let a = ir0.add_input(m, "a", i).unwrap();
        let b = ir0.add_input(m, "b", i).unwrap();
        let c = ir0.add_input(m, "c", i).unwrap();
        let x1 = ir0.and(m, a, b, r).unwrap();
        let x2 = ir0.and(m, a, b, r).unwrap();
        let y1 = ir0.and(m, x1, c, r).unwrap();
        let y2 = ir0.and(m, x2, c, r).unwrap();
        ir0.add_output(m, "y1", i, y1).unwrap();
        ir0.add_output(m, "y2", i, y2).unwrap();
    }
    let on = LogicOptOpts {
        keep_mux: true,
        ..with_reuse(true)
    };
    let (ir, r) = run(&ir0, &on);
    assert!(equal(&ir0, &ir, m));
    assert!(
        shapes.iter().all(|&n| ir.is_alive(n)),
        "the shapes were left out of the jobs"
    );
    assert_eq!(r.reuse.windows, 3);
    assert_eq!(r.reuse.runs, 1);
    assert_eq!(r.reuse.hits, 2);
    // Without the freeze the shapes are in the windows and are rebuilt.
    let off = LogicOptOpts {
        keep_mux: false,
        ..with_reuse(true)
    };
    let (ir_off, _) = run(&ir0, &off);
    assert!(shapes.iter().any(|&n| !ir_off.is_alive(n)));
}
