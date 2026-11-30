//! Why this file is Rust: the planner of the windows is a function on hand-built jobs, with costs, seams and thread counts that a text case cannot state.
//!
//! The window planner of the stage `logic_opt`: cost, windows of a job, the order of the splices,
//! rounds with moved seams, and the pass with windows at any thread count.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "tests; a, b, c are signals"
)]

use std::collections::BTreeSet;

use sc_bit::aiger::{JobSpec, export_job, splice_job};
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_kernel::determinism_check;
use sc_synth::logic_opt::cache::{Form, canonical};
use sc_synth::logic_opt::window::{PlanStats, cost, gates_within, plan_assigned, structure};
use sc_synth::logic_opt::{Cutter, Part, job_parts_with};
use sc_synth::{LogicOptOpts, OptReport, WindowSettings, logic_opt_planned};

use super::logic_opt::{Rig, equal, gates, match_lib, opts};

fn settings(window_cost: f64, round: u32) -> WindowSettings {
    WindowSettings {
        cost: window_cost,
        rounds: 2,
        round_gain: 0.001,
        round,
        seed: 7,
        whole_first: false,
        copied_only: false,
    }
}

/// A balanced tree of `leaves` leaves over fresh inputs, one output: every cut of it is a
/// subtree, so the windows of a bisection read each other in one direction only.
fn tree(leaves: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut level: Vec<Lit> = (0..leaves)
        .map(|k| ir.add_input(m, "i", u32::try_from(k).unwrap()).unwrap())
        .collect();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|c| {
                if c.len() == 2 {
                    ir.and(m, c[0], c[1], None).unwrap()
                } else {
                    c[0]
                }
            })
            .collect();
    }
    ir.add_output(m, "o", 0, level[0]).unwrap();
    (ir, m)
}

/// A circuit of `n` gates, each built twice (so that structural hashing has work), reading
/// among the last 40 nodes, with outputs on the last ones.
fn local(n: usize) -> (BitIr, BModuleId) {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = move |k: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % k as u64).unwrap()
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut lits: Vec<Lit> = (0..16).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let mut read: BTreeSet<u32> = BTreeSet::new();
    for _ in 0..n {
        let lo = lits.len().saturating_sub(40);
        let pick = |next: &mut dyn FnMut(usize) -> usize, lits: &[Lit]| {
            let l = lits[lo + next(lits.len() - lo)];
            if next(2) == 1 { l.not() } else { l }
        };
        let (x, y) = (pick(&mut next, &lits), pick(&mut next, &lits));
        read.insert(x.node().raw());
        read.insert(y.node().raw());
        let g1 = ir.and(m, x, y, None).unwrap();
        let g2 = ir.and(m, x, y, None).unwrap();
        lits.push(g1);
        lits.push(g2);
    }
    // Every gate that nothing reads is an output, so no logic is dead.
    let unread: Vec<Lit> = lits
        .iter()
        .copied()
        .skip(16)
        .filter(|l| !read.contains(&l.node().raw()))
        .collect();
    for (k, l) in unread.into_iter().enumerate() {
        ir.add_output(m, "o", u32::try_from(k).unwrap(), l).unwrap();
    }
    (ir, m)
}

fn parts(ir: &BitIr, m: BModuleId, set: &WindowSettings, seams: &[u32]) -> (Vec<Part>, PlanStats) {
    job_parts_with(ir, m, true, Cutter::Windows(set, seams)).unwrap()
}

fn seam_set(p: &[Part]) -> BTreeSet<u32> {
    p.iter()
        .flat_map(|p| p.seams.iter().map(|n| n.raw()))
        .collect()
}

#[test]
fn the_cost_function_and_its_inverse() {
    assert!((cost(1000) - 1000.0).abs() < 1e-6);
    let mut last = 0.0;
    for g in [1usize, 10, 100, 1000, 100_000] {
        assert!(cost(g) > last, "the cost grows with the gates");
        last = cost(g);
    }
    // More than linear.
    assert!(cost(20_000) > 20.0 * cost(1000));
    for w in [10.0, 500.0, 20_000.0, 1.0e6] {
        let g = gates_within(w);
        assert!(cost(g) <= w, "{w}");
        assert!(cost(g + 1) > w, "{w}");
    }
}

#[test]
fn windows_cover_the_gates_once_fit_their_cost_and_come_consumers_first() {
    let (ir, m) = local(900);
    let set = settings(cost(250), 0);
    let (p, stats) = parts(&ir, m, &set, &[]);
    assert!(p.len() > 3, "{} windows", p.len());
    assert_eq!(stats.windows as usize, p.len());
    assert!(stats.cut_nets > 0);
    let limit = gates_within(2.0 * cost(250));
    let total: usize = p.iter().map(|p| p.gates).sum();
    // Windows hold gates that no output reads, so the sum is at most the gates of the module.
    assert!(total <= gates(&ir, m));
    assert!(total > gates(&ir, m) / 2);
    for w in &p {
        assert!(w.gates <= limit, "{} gates in a window", w.gates);
    }
    // Outputs are disjoint; an input that is the output of another window means that window
    // comes later in the splice order.
    let mut owner = std::collections::BTreeMap::new();
    for (i, w) in p.iter().enumerate() {
        for o in &w.spec.outputs {
            assert!(owner.insert(o.node(), i).is_none(), "output in two windows");
        }
    }
    for (i, w) in p.iter().enumerate() {
        for l in &w.spec.inputs {
            if let Some(&j) = owner.get(&l.node()) {
                assert!(
                    j > i,
                    "window {i} reads window {j}, which is spliced before it"
                );
            }
        }
        for s in &w.seams {
            assert!(w.spec.outputs.iter().any(|o| o.node() == *s));
        }
    }
}

#[test]
fn a_job_within_the_cost_is_one_window() {
    let (ir, m) = local(40);
    let (p, stats) = parts(&ir, m, &settings(1.0e6, 0), &[]);
    assert_eq!(p.len(), 1);
    assert_eq!(stats.cut_nets, 0);
    assert_eq!(p[0].part, None);
}

/// A chain `g0 .. g7` with the even gates in window 0 and the odd ones in window 1: each
/// window reads the other.
fn chain() -> (BitIr, BModuleId, Vec<u32>, Vec<NodeId>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut x = ir.and(m, a, b, None).unwrap();
    let mut ids = vec![x.node().raw()];
    for k in 1..8 {
        let side = if k % 2 == 0 { a } else { b };
        x = ir.and(m, x, side.not(), None).unwrap();
        ids.push(x.node().raw());
    }
    ir.add_output(m, "o", 0, x).unwrap();
    let out = vec![x.node()];
    (ir, m, ids, out)
}

fn splice_pieces(
    ir: &BitIr,
    m: BModuleId,
    pieces: &[sc_synth::logic_opt::window::Piece],
    reversed: bool,
) -> Result<BitIr, String> {
    let specs: Vec<JobSpec> = pieces
        .iter()
        .map(|p| JobSpec {
            module: m,
            region: None,
            inputs: p.inputs.iter().map(|&n| Lit::new(n, false)).collect(),
            outputs: p.outs.iter().map(|&n| Lit::new(n, false)).collect(),
        })
        .collect();
    let exported: Vec<_> = specs.iter().map(|s| export_job(ir, s).unwrap().0).collect();
    let mut order: Vec<usize> = (0..specs.len()).collect();
    if reversed {
        order.reverse();
    }
    let mut work = ir.clone();
    for i in order {
        splice_job(&mut work, &specs[i], &exported[i]).map_err(|d| d.message)?;
    }
    Ok(work)
}

#[test]
fn two_windows_that_read_each_other_are_one_window_when_it_fits() {
    let (ir, m, ids, outs) = chain();
    let assign: Vec<u32> = (0..8).map(|k| k % 2).collect();
    let mut stats = PlanStats::default();
    let pieces = plan_assigned(&ir, &ids, &outs, &assign, 100, &mut stats).unwrap();
    assert_eq!(pieces.len(), 1);
    assert_eq!(pieces[0].gates, 8);
    assert_eq!((stats.merged, stats.split), (1, 0));
    let work = splice_pieces(&ir, m, &pieces, false).unwrap();
    assert!(equal(&ir, &work, m));
}

#[test]
fn two_windows_that_read_each_other_splice_in_the_right_order() {
    let (ir, m, ids, outs) = chain();
    let assign: Vec<u32> = (0..8).map(|k| k % 2).collect();
    let mut stats = PlanStats::default();
    // Too small to keep the merged window: it is cut along the topological order.
    let pieces = plan_assigned(&ir, &ids, &outs, &assign, 2, &mut stats).unwrap();
    assert_eq!(stats.split, 1);
    assert_eq!(pieces.len(), 4);
    assert_eq!(pieces.iter().map(|p| p.gates).sum::<usize>(), 8);
    // The consumer of the chain comes first, the producer of its inputs last.
    assert_eq!(pieces[0].outs, outs);
    for w in pieces.windows(2) {
        assert!(
            w[0].inputs.contains(&w[1].outs[0]),
            "each window reads the next one"
        );
    }
    let work = splice_pieces(&ir, m, &pieces, false).unwrap();
    assert!(equal(&ir, &work, m));
    assert_eq!(gates(&work, m), 8);
    // Producers first kills the nodes a consumer needs.
    assert!(splice_pieces(&ir, m, &pieces, true).is_err());
}

#[test]
fn a_second_round_places_the_seams_of_the_first_inside_windows() {
    let (ir, m) = tree(1024);
    let w = cost(300);
    let (p0, _) = parts(&ir, m, &settings(w, 0), &[]);
    let s0 = seam_set(&p0);
    assert!(s0.len() >= 2, "{} seams", s0.len());
    let seams: Vec<u32> = s0.iter().copied().collect();
    let (p1, stats) = parts(&ir, m, &settings(w, 1), &seams);
    let s1 = seam_set(&p1);
    assert!(stats.contracted > 0, "{stats:?}");
    assert!(
        s0.is_disjoint(&s1),
        "seams of round 0 {s0:?} are seams again in round 1 {s1:?}"
    );
}

#[test]
fn a_seam_whose_neighbourhood_is_above_the_cap_is_left_and_counted() {
    let (ir, m) = tree(1024);
    // A window cost of 300 gates and a cap of 150 gates: the neighbourhood of a seam high in
    // the tree (3 levels of fan-in is 8 gates, 3 levels of fan-out one gate each) fits, so
    // use a tiny cap.
    let w = cost(300);
    let (p0, _) = parts(&ir, m, &settings(w, 0), &[]);
    let seams: Vec<u32> = seam_set(&p0).into_iter().collect();
    let (_, stats) = parts(&ir, m, &settings(cost(300) * 0.001, 1), &seams);
    assert!(stats.seams_left > 0, "{stats:?}");
    assert_eq!(stats.contracted, 0, "{stats:?}");
}

#[test]
fn windows_run_splice_and_give_the_same_module_at_any_thread_count() {
    #[derive(Debug)]
    struct Snap(BitIr, Vec<String>, String);
    impl PartialEq for Snap {
        fn eq(&self, o: &Snap) -> bool {
            self.0.content_eq(&o.0) && self.1 == o.1 && self.2 == o.2
        }
    }
    let (ir0, m) = local(600);
    let rig = Rig::new("strash");
    let set = settings(cost(200), 0);
    let snap = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt_planned(
            &mut ir,
            rig.env(),
            match_lib(),
            &opts(),
            Some(&set),
            &|_, _| {},
        )
        .unwrap();
        let names = r.jobs.iter().map(|j| j.name.clone()).collect();
        Snap(
            ir,
            names,
            format!("{:?} {:?} {:?}", r.splice, r.after, r.plan),
        )
    });
    let (ir, names) = (snap.0, snap.1);
    assert!(names.len() > 3, "{names:?}");
    assert!(equal(&ir0, &ir, m));
    assert!(gates(&ir, m) < gates(&ir0, m));
    assert!(sc_bit::verify(&ir, &sc_db::DpRegionTable::default()).is_ok());
}

#[test]
fn the_splice_batch_size_does_not_change_the_result() {
    let (ir0, _) = local(600);
    let rig = Rig::new("strash");
    let set = settings(cost(200), 0);
    let run = |window: Option<usize>| {
        let go = || {
            let mut ir = ir0.clone();
            let r = logic_opt_planned(
                &mut ir,
                rig.env(),
                match_lib(),
                &opts(),
                Some(&set),
                &|_, _| {},
            )
            .unwrap();
            let names: Vec<String> = r.jobs.iter().map(|j| j.name.clone()).collect();
            assert_eq!(r.fallbacks, 0, "window {window:?}");
            (ir, names, format!("{:?} {:?}", r.splice, r.after))
        };
        match window {
            Some(w) => {
                let _window = sc_synth::rewrite::Hooks::splice_window_of(w);
                go()
            }
            None => go(),
        }
    };
    let base = run(None);
    assert!(base.1.len() > 3, "{:?}", base.1);
    for w in [1, 2, 1000] {
        let o = run(Some(w));
        assert!(o.0.content_eq(&base.0), "window {w}");
        assert_eq!((&o.1, &o.2), (&base.1, &base.2), "window {w}");
    }
}

#[test]
fn rounds_are_counted_and_end_on_the_gain() {
    let (ir0, m) = local(600);
    let rig = Rig::new("strash");
    let run = |round_gain: f64| {
        let mut ir = ir0.clone();
        let set = WindowSettings {
            round_gain,
            ..settings(cost(200), 0)
        };
        let r = logic_opt_planned(
            &mut ir,
            rig.env(),
            match_lib(),
            &opts(),
            Some(&set),
            &|_, _| {},
        )
        .unwrap();
        assert!(equal(&ir0, &ir, m));
        r
    };
    // The first round removes the duplicates (a gain far above 0.5), so a high threshold
    // does not end the loop after it... unless the threshold is above the gain.
    let stopped = run(0.9);
    assert_eq!(stopped.rounds, 1);
    // The stop rule ended the loop before the cap: no note.
    assert!(stopped.diags.iter().all(|d| d.code().as_str() != "SYN0214"));
    // No threshold stops the loop, so the cap of 2 does, and it says (a note) that the last round
    // still gained.
    let capped = run(0.0);
    assert_eq!(capped.rounds, 2);
    let notes: Vec<_> = capped
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0214")
        .collect();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].message.contains("cap of 2 rounds"),
        "{}",
        notes[0].message
    );
}

#[test]
fn the_pass_without_windows_is_the_one_before() {
    let (ir0, m) = local(300);
    let rig = Rig::new("strash");
    let mut a = ir0.clone();
    let mut b = ir0.clone();
    let ra = sc_synth::logic_opt_with(&mut a, rig.env(), match_lib(), &opts(), &|_, _| {}).unwrap();
    let rb = logic_opt_planned(&mut b, rig.env(), match_lib(), &opts(), None, &|_, _| {}).unwrap();
    assert!(a.content_eq(&b));
    assert_eq!(ra, rb);
    assert_eq!((ra.rounds, ra.plan), (1, PlanStats::default()));
    assert!(equal(&ir0, &a, m));
}

// The result does not depend on the numbering of the nodes.

/// A gate of a circuit given by indices: operands are the sources `0..k` and the gates before it
/// (`k + g`), each with a complement flag.
type GateSpec = ((usize, bool), (usize, bool));

/// `n` gates over `k` sources, each reading two earlier nodes of the last `reach`, no pair twice.
fn dag(n: usize, k: usize, reach: usize, mut state: u64) -> Vec<GateSpec> {
    let mut next = move |m: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        usize::try_from(state % m as u64).unwrap()
    };
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    while out.len() < n {
        let top = k + out.len();
        let lo = top.saturating_sub(reach);
        let (a, b) = (lo + next(top - lo), lo + next(top - lo));
        let (na, nb) = (next(2) == 1, next(2) == 1);
        if a == b || !seen.insert((a.min(b), a.max(b), na, nb)) {
            continue;
        }
        out.push(((a, na), (b, nb)));
    }
    out
}

/// The circuit built with its sources and gates created in the given orders (`gate_order` is a
/// topological order of the gates): the same logic, other node numbers.
fn numbered(
    spec: &[GateSpec],
    k: usize,
    src_order: &[usize],
    gate_order: &[usize],
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut lit: Vec<Option<Lit>> = vec![None; k + spec.len()];
    for &s in src_order {
        lit[s] = Some(ir.add_input(m, &format!("i{s}"), 0).unwrap());
    }
    let mut read = BTreeSet::new();
    for &g in gate_order {
        let ((a, na), (b, nb)) = spec[g];
        let pick = |i: usize, n: bool| {
            let l = lit[i].unwrap_or(Lit::FALSE);
            if n { l.not() } else { l }
        };
        let l = ir.and(m, pick(a, na), pick(b, nb), None).unwrap();
        read.insert(a);
        read.insert(b);
        lit[k + g] = Some(l);
    }
    for g in 0..spec.len() {
        if !read.contains(&(k + g)) {
            ir.add_output(m, "o", u32::try_from(g).unwrap(), lit[k + g].unwrap())
                .unwrap();
        }
    }
    (ir, m)
}

/// Orders of the same circuit: by index, by level (a breadth-first order) with the sources
/// reversed, and a seeded random topological order with the sources shuffled.
fn orders(spec: &[GateSpec], k: usize) -> Vec<(Vec<usize>, Vec<usize>)> {
    let n = spec.len();
    let mut depth = vec![0usize; n];
    #[allow(
        clippy::needless_range_loop,
        reason = "depth[g] is read for earlier gates"
    )]
    for g in 0..n {
        let d = |i: usize| if i < k { 0 } else { depth[i - k] + 1 };
        depth[g] = d(spec[g].0.0).max(d(spec[g].1.0));
    }
    let by_index: Vec<usize> = (0..n).collect();
    let mut by_level = by_index.clone();
    by_level.sort_by_key(|&g| (depth[g], std::cmp::Reverse(g)));
    let mut left: Vec<usize> = (0..n)
        .map(|g| usize::from(spec[g].0.0 >= k) + usize::from(spec[g].1.0 >= k))
        .collect();
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (g, gate) in spec.iter().enumerate() {
        for i in [gate.0.0, gate.1.0] {
            if i >= k {
                readers[i - k].push(g);
            }
        }
    }
    let key = |g: usize| (g as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 11;
    let mut ready: Vec<usize> = (0..n).filter(|&g| left[g] == 0).collect();
    let mut random = Vec::new();
    while !ready.is_empty() {
        let at = (0..ready.len()).min_by_key(|&j| key(ready[j])).unwrap();
        let g = ready.swap_remove(at);
        random.push(g);
        for &r in &readers[g] {
            left[r] -= 1;
            if left[r] == 0 {
                ready.push(r);
            }
        }
    }
    let fwd: Vec<usize> = (0..k).collect();
    let rev: Vec<usize> = (0..k).rev().collect();
    let mut shuf = fwd.clone();
    shuf.sort_by_key(|&s| (s as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 7);
    vec![(fwd, by_index), (rev, by_level), (shuf, random)]
}

/// What a plan is, without node numbers: for each window in splice order, the structural hash of
/// each output (sorted), the inputs, seams and gates counted, and the canonical form that the
/// worker is given.
type Plan = Vec<(Vec<u64>, usize, usize, usize, Form)>;

fn plan_of(ir: &BitIr, m: BModuleId, set: &WindowSettings) -> (Plan, PlanStats) {
    let (p, stats) = parts(ir, m, set, &[]);
    let mut sorted: Vec<u32> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .map(NodeId::raw)
        .collect();
    sorted.sort_unstable();
    let st = structure(
        ir,
        &sorted,
        &sc_synth::logic_opt::window::scope_ordinals(ir, m),
    );
    let hash_of = |n: NodeId| st.hash[sorted.binary_search(&n.raw()).unwrap()];
    let plan = p
        .iter()
        .map(|w| {
            let mut h: Vec<u64> = w.spec.outputs.iter().map(|l| hash_of(l.node())).collect();
            h.sort_unstable();
            let (aig, _) = export_job(ir, &w.spec).unwrap();
            (
                h,
                w.spec.inputs.len(),
                w.seams.len(),
                w.gates,
                canonical(&aig).form,
            )
        })
        .collect();
    (plan, stats)
}

#[test]
fn the_windows_and_the_worker_input_do_not_depend_on_the_numbering() {
    let (n, k) = (1800, 40);
    let spec = dag(n, k, 150, 11);
    let set = settings(cost(260), 0);
    let mut first: Option<(Plan, PlanStats)> = None;
    for (src, gates_order) in orders(&spec, k) {
        let (ir, m) = numbered(&spec, k, &src, &gates_order);
        let got = plan_of(&ir, m, &set);
        assert!(got.1.windows > 4, "{:?}", got.1);
        assert!(
            got.1.split > 0,
            "the chunking of merged windows runs: {:?}",
            got.1
        );
        match &first {
            None => first = Some(got),
            Some(f) => {
                assert_eq!(f.1, got.1, "the plan statistics");
                assert_eq!(f.0, got.0, "windows, their order and the worker input");
            }
        }
    }
}

#[test]
fn the_result_of_the_pass_does_not_depend_on_the_numbering() {
    let (n, k) = (900, 30);
    let spec = dag(n, k, 100, 5);
    let rig = Rig::new("strash");
    let set = settings(cost(200), 0);
    let mut first: Option<(String, Form)> = None;
    for (src, gates_order) in orders(&spec, k) {
        let (mut ir, m) = numbered(&spec, k, &src, &gates_order);
        let before = gates(&ir, m);
        let r = logic_opt_planned(
            &mut ir,
            rig.env(),
            match_lib(),
            &opts(),
            Some(&set),
            &|_, _| {},
        )
        .unwrap();
        assert!(gates(&ir, m) < before);
        let got = (
            format!("{:?} {:?} {}", r.after, r.plan, gates(&ir, m)),
            result_form(&ir, m),
        );
        match &first {
            None => first = Some(got),
            Some(f) => {
                assert_eq!(f.0, got.0, "the counts of the pass");
                assert!(f.1 == got.1, "the result module under another numbering");
            }
        }
    }
}

/// The result module in a form that does not depend on the numbering: the canonical form of the
/// export of the whole module (every source an input, every sink an output). Two netlists with
/// equal counts and another structure have other forms.
fn result_form(ir: &BitIr, m: BModuleId) -> Form {
    let job = sc_bit::aiger::module_job(ir, m).unwrap();
    let (aig, _) = export_job(ir, &job).unwrap();
    canonical(&aig).form
}

/// Two instances of one module over the same inputs (so every gate of the leaf exists twice in
/// the flat body, as equal cones in two scopes), the leaf built with the given orders and the
/// flat body numbered by layout or by logic level.
fn two_instances(
    spec: &[GateSpec],
    k: usize,
    src_order: &[usize],
    gate_order: &[usize],
    level: bool,
) -> (BitIr, BModuleId) {
    // `numbered` makes a module called "top"; it is the leaf here, and a new top has two of it.
    let (mut ir, leaf_m) = numbered(spec, k, src_order, gate_order);
    let top = ir.add_module("chip");
    let mut ins = std::collections::BTreeMap::new();
    for &s in src_order {
        ins.insert(s, ir.add_input(top, &format!("a{s}"), 0).unwrap());
    }
    let pins: Vec<Lit> = src_order.iter().map(|s| ins[s]).collect();
    for (n, name) in ["u0", "u1"].into_iter().enumerate() {
        let (_, outs) = ir.inst(top, leaf_m, name, &pins).unwrap();
        for (b, l) in outs.into_iter().enumerate() {
            ir.add_output(top, &format!("y{n}"), u32::try_from(b).unwrap(), l)
                .unwrap();
        }
    }
    let plan = sc_bit::flat::FlatPlan::new(&ir, top, &sc_synth::inline::KernelPar).unwrap();
    let flat = plan
        .build_numbered(&sc_synth::inline::KernelPar, None, 64, level)
        .unwrap();
    let m = flat.modules()[0];
    (flat, m)
}

fn mapped_area(ir: &BitIr, m: BModuleId) -> f64 {
    let cuts = sc_synth::enumerate_priced(ir, m, 4, 8, match_lib());
    sc_synth::cover(ir, m, &cuts, match_lib()).unwrap().area
}

#[test]
fn two_instances_with_equal_cones_and_two_rounds_do_not_depend_on_the_numbering() {
    let (n, k) = (700, 30);
    let spec = dag(n, k, 80, 21);
    let rig = Rig::new("strash");
    let set = settings(cost(120), 0);
    let mut first: Option<(String, f64, Form)> = None;
    for (level, (src, gates_order)) in [false, true, true].into_iter().zip(orders(&spec, k)) {
        let (mut ir, m) = two_instances(&spec, k, &src, &gates_order, level);
        let before = gates(&ir, m);
        let r = logic_opt_planned(
            &mut ir,
            rig.env(),
            match_lib(),
            &opts(),
            Some(&set),
            &|_, _| {},
        )
        .unwrap();
        // The second round ran with the seams of the first inside its windows.
        assert_eq!(r.rounds, 2);
        assert!(r.plan.windows > 4 && r.plan.split > 0, "{:?}", r.plan);
        assert!(gates(&ir, m) < before);
        let got = (
            format!("{:?} {:?} {}", r.after, r.plan, gates(&ir, m)),
            mapped_area(&ir, m),
            result_form(&ir, m),
        );
        match &first {
            None => first = Some(got),
            Some(f) => {
                assert_eq!(f.0, got.0, "the result of the pass");
                assert!(f.2 == got.2, "the result module under another numbering");
                // The mapper still breaks ties by node number (a follow-up of #1331), which
                // moves the mapped area of this circuit by 0.7 %; the bound is 1.5 %.
                assert!(
                    (f.1 - got.1).abs() < 0.015 * f.1,
                    "mapped area {} against {}",
                    f.1,
                    got.1
                );
            }
        }
    }
}

// The first pass runs each job whole; the windows are the fall-back.

fn whole_first(window_cost: f64) -> WindowSettings {
    WindowSettings {
        whole_first: true,
        copied_only: false,
        ..settings(window_cost, 0)
    }
}

fn run_whole(
    mode: &str,
    recipes: u32,
    set: &WindowSettings,
) -> (BitIr, BModuleId, BitIr, OptReport) {
    let (ir0, m) = local(600);
    let rig = Rig::new(mode);
    let mut ir = ir0.clone();
    let o = LogicOptOpts { recipes, ..opts() };
    let r = logic_opt_planned(&mut ir, rig.env(), match_lib(), &o, Some(set), &|_, _| {}).unwrap();
    (ir0, m, ir, r)
}

#[test]
fn a_job_above_the_window_size_gets_one_run_of_the_worker() {
    // Windows of cost 200 would cut the circuit into more than three windows (see
    // `windows_run_splice_and_give_the_same_module_at_any_thread_count`); the first pass runs
    // it whole: one job, one round, no window planned.
    let (ir0, m, ir, r) = run_whole("strash", 1, &whole_first(cost(200)));
    assert_eq!(
        r.jobs.len(),
        1,
        "{:?}",
        r.jobs.iter().map(|j| &j.name).collect::<Vec<_>>()
    );
    assert_eq!(r.rounds, 1);
    assert_eq!(r.plan.windows, 0);
    assert!(r.diags.iter().all(|d| d.code().as_str() != "SYN0215"));
    assert!(equal(&ir0, &ir, m));
    assert!(gates(&ir, m) < gates(&ir0, m));
}

#[test]
fn a_whole_answer_that_is_refused_falls_back_to_the_current_script() {
    // The whole script's answer is wrong, the current script's is right: the job keeps the
    // result of the current script, and the windows are not used.
    let (ir0, m, ir, r) = run_whole("late_shape", 2, &whole_first(cost(200)));
    assert_eq!(r.jobs.len(), 1);
    assert_eq!(r.rounds, 1);
    assert_eq!(r.plan.windows, 0);
    assert_eq!(r.refusals().fell_back, 1, "{:?}", r.refusals());
    assert!(r.diags.iter().all(|d| d.code().as_str() != "SYN0215"));
    assert!(equal(&ir0, &ir, m));
    assert!(gates(&ir, m) < gates(&ir0, m));
}

#[test]
fn a_job_that_neither_script_gets_accepted_falls_back_to_windows_with_a_note() {
    // Both answers are refused (`extra_input`), so the whole job keeps its logic and the windows take
    // the design over; their answers are wrong as well, so nothing changes, but the windows ran.
    let (ir0, m, ir, r) = run_whole("extra_input", 2, &whole_first(cost(200)));
    let notes: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0215")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", r.diags);
    assert!(r.plan.windows > 3, "{:?}", r.plan);
    assert!(r.rounds > 1);
    assert!(equal(&ir0, &ir, m));
    assert_eq!(gates(&ir, m), gates(&ir0, m));
}

#[test]
fn the_whole_first_pass_gives_the_same_module_at_any_thread_count() {
    #[derive(Debug)]
    struct Snap(BitIr, u32);
    impl PartialEq for Snap {
        fn eq(&self, o: &Snap) -> bool {
            self.0.content_eq(&o.0) && self.1 == o.1
        }
    }
    let (ir0, m) = local(400);
    let rig = Rig::new("strash");
    let set = whole_first(cost(150));
    let got = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = logic_opt_planned(
            &mut ir,
            rig.env(),
            match_lib(),
            &opts(),
            Some(&set),
            &|_, _| {},
        )
        .unwrap();
        Snap(ir, r.rounds)
    });
    assert!(equal(&ir0, &got.0, m));
    assert_eq!(got.1, 1);
}

// The fall-backs of the whole pass: a refusal, a failure and a missing gain all end at the windows.

/// A module with the logic of `spec` in `ir`, the sources and the gates created in index order.
fn add_module_of(ir: &mut BitIr, name: &str, spec: &[GateSpec], k: usize) -> BModuleId {
    let m = ir.add_module(name);
    let mut lit: Vec<Option<Lit>> = vec![None; k + spec.len()];
    for (s, slot) in lit.iter_mut().take(k).enumerate() {
        *slot = Some(ir.add_input(m, &format!("i{s}"), 0).unwrap());
    }
    let mut read = BTreeSet::new();
    for (g, ((a, na), (b, nb))) in spec.iter().copied().enumerate() {
        let pick = |i: usize, n: bool| {
            let l = lit[i].unwrap_or(Lit::FALSE);
            if n { l.not() } else { l }
        };
        let l = ir.and(m, pick(a, na), pick(b, nb), None).unwrap();
        read.insert(a);
        read.insert(b);
        lit[k + g] = Some(l);
    }
    for g in 0..spec.len() {
        if !read.contains(&(k + g)) {
            ir.add_output(m, "o", u32::try_from(g).unwrap(), lit[k + g].unwrap())
                .unwrap();
        }
    }
    m
}

fn windows_of_cost_60(whole: bool) -> WindowSettings {
    WindowSettings {
        whole_first: whole,
        copied_only: false,
        ..settings(cost(60), 0)
    }
}

fn run_mode(mode: &str, recipes: u32, set: &WindowSettings, ir: &mut BitIr) -> OptReport {
    let rig = Rig::new(mode);
    let o = LogicOptOpts { recipes, ..opts() };
    logic_opt_planned(ir, rig.env(), match_lib(), &o, Some(set), &|_, _| {}).unwrap()
}

#[test]
fn the_cap_note_counts_the_rounds_of_windows_not_the_whole_pass() {
    let (ir0, m) = local(600);
    let mut ir = ir0.clone();
    let set = WindowSettings {
        round_gain: 0.0,
        ..windows_of_cost_60(true)
    };
    // `extra_input`: neither answer of the whole job is accepted, the windows run, and with no
    // threshold the cap of 2 ends them.
    let r = run_mode("extra_input", 2, &set, &mut ir);
    assert_eq!(r.window_rounds, 2);
    assert_eq!(r.rounds, 3, "the whole pass and two rounds of windows");
    let caps: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0214")
        .collect();
    assert_eq!(caps.len(), 1);
    assert!(
        caps[0].message.contains("cap of 2 rounds"),
        "{}",
        caps[0].message
    );
    assert!(equal(&ir0, &ir, m));
}

#[test]
fn a_worker_failure_on_the_whole_job_goes_to_the_windows() {
    let (ir0, m) = local(600);
    let mut ir = ir0.clone();
    let r = run_mode("fail_large", 2, &windows_of_cost_60(true), &mut ir);
    let notes: Vec<_> = r
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN0215")
        .collect();
    assert_eq!(notes.len(), 1, "{:?}", r.diags);
    assert!(notes[0].message.contains("worker failed"));
    assert!(r.plan.windows > 3, "{:?}", r.plan);
    assert_eq!(r.whole_refused, 1);
    assert!(equal(&ir0, &ir, m));
    assert!(gates(&ir, m) < gates(&ir0, m));
}

#[test]
fn a_refused_whole_answer_and_a_first_answer_without_a_gain_go_to_the_windows() {
    let (ir0, m) = local(600);
    let mut ir = ir0.clone();
    let r = run_mode("late_shape_copy", 2, &windows_of_cost_60(true), &mut ir);
    assert_eq!(
        r.diags
            .iter()
            .filter(|d| d.code().as_str() == "SYN0215")
            .count(),
        1,
        "{:?}",
        r.diags
    );
    assert!(r.plan.windows > 3, "{:?}", r.plan);
    assert!(equal(&ir0, &ir, m));
}

fn two_modules() -> (BitIr, BModuleId, BModuleId) {
    let mut ir = BitIr::new();
    let big = add_module_of(&mut ir, "big", &dag(900, 30, 100, 5), 30);
    let small = add_module_of(&mut ir, "small", &dag(100, 12, 30, 9), 12);
    (ir, big, small)
}

#[test]
fn some_jobs_are_spliced_whole_and_the_refused_one_goes_to_the_windows() {
    let (ir0, big, small) = two_modules();
    let mut ir = ir0.clone();
    let r = run_mode("shape_large", 2, &windows_of_cost_60(true), &mut ir);
    // The small module's job was accepted whole and stays in the report once; the big one is
    // counted as refused whole, and its windows are the jobs that took it over.
    assert_eq!(
        r.whole_refused,
        1,
        "{:?} {:?}",
        r.jobs
            .iter()
            .map(|j| (j.name.clone(), j.status))
            .collect::<Vec<_>>(),
        r.diags
    );
    assert!(
        r.jobs
            .iter()
            .any(|j| j.name.starts_with("small/") && j.status != sc_synth::JobStatus::Refused),
        "{:?}",
        r.jobs
            .iter()
            .map(|j| (j.name.clone(), j.status))
            .collect::<Vec<_>>()
    );
    assert!(
        r.jobs
            .iter()
            .all(|j| j.status != sc_synth::JobStatus::Refused),
        "{:?}",
        r.jobs
            .iter()
            .map(|j| (j.name.clone(), j.status))
            .collect::<Vec<_>>()
    );
    assert!(r.plan.windows > 3, "{:?}", r.plan);
    assert!(equal(&ir0, &ir, big));
    assert!(equal(&ir0, &ir, small));
    assert!(gates(&ir, big) < gates(&ir0, big));
}

#[test]
fn the_fall_back_to_the_windows_gives_the_same_module_at_any_thread_count() {
    #[derive(Debug)]
    struct Snap(BitIr, u32, u32, u32);
    impl PartialEq for Snap {
        fn eq(&self, o: &Snap) -> bool {
            self.0.content_eq(&o.0) && self.1 == o.1 && self.2 == o.2 && self.3 == o.3
        }
    }
    let (ir0, big, small) = two_modules();
    let set = windows_of_cost_60(true);
    let got = determinism_check(|| {
        let mut ir = ir0.clone();
        let r = run_mode("shape_large", 2, &set, &mut ir);
        Snap(ir, r.rounds, r.window_rounds, r.whole_refused)
    });
    assert!(equal(&ir0, &got.0, big));
    assert!(equal(&ir0, &got.0, small));
    assert_eq!(got.3, 1);
}
