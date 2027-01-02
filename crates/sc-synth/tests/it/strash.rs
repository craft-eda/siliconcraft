//! BO1: the `Strash` pass on the stored body of the Bit IR: duplicated gates merge, XOR shapes
//! become XOR gates, the result is equal at its cut points, a hashed module is a fixed point, the
//! roles of the arithmetic regions stay, and the result does not depend on the thread count or on
//! the numbering of the rows. The rules of the pass are cases in `tests/passes/strash/`; the
//! rules of `craft_logic::strash_module` are tested in that crate.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; literals read best as a, b, m"
)]

use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use craft_bit::{BModuleId, BitBody, BitIr, Lit, NodeId, NodeKind, View, name_key};
use craft_core::id::DpRegionId;
use craft_db::{Db, DpRegionTable};
use craft_kernel::{Env, Job, run_at};
use craft_logic::{KernelPar, StrashOpts};
use craft_pass::{Check, run_pass};
use craft_sat::{BatSolver, Budget};
use craft_word::{OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_check::{CheckOpts, check_comb, comb_cut, pair};
use sc_synth::arith::lost_regions;
use sc_synth::host::{BitText, IrText, WordText, run_text};
use sc_synth::rewrite::RewriteRefinement;
use sc_synth::{BitSubject, LowerOpts, Strash, StrashFault, lower};

use crate::common::fixture::{libs, match_lib};

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "strash".into();
    env.seed = 1;
    env
}

fn regions(n: u32) -> DpRegionTable {
    let mut db = Db::new();
    let mut t = db.begin();
    for i in 0..n {
        t.add_dp_region(&format!("r{i}"));
    }
    let _ = t.commit("regions");
    db.snapshot().design.dp_regions.clone()
}

fn subject(ir: BitIr, n_regions: u32) -> BitSubject {
    BitSubject {
        ir,
        regions: regions(n_regions),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

fn gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| ir.is_alive(n) && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

fn kinds(ir: &BitIr, m: BModuleId, k: NodeKind) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| ir.is_alive(n) && ir.node_kind(n) == k)
        .count()
}

/// `o0` and `o1` are `(a & b) & c`, built twice; with a region the copies are in region 0.
fn duplicated(region: Option<DpRegionId>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.and(m, a, b, region).unwrap();
    let x2 = ir.and(m, a, b, region).unwrap();
    let y1 = ir.and(m, x1, c, region).unwrap();
    let y2 = ir.and(m, x2, c, region).unwrap();
    ir.add_output(m, "o0", 0, y1).unwrap();
    ir.add_output(m, "o1", 0, y2).unwrap();
    (ir, m)
}

/// `p = x & y`, `q = !x & !y`, the top `!p & !q`, which is `x ^ y`.
fn shape(ir: &mut BitIr, m: BModuleId, x: Lit, y: Lit) -> Lit {
    let p = ir.and(m, x, y, None).unwrap();
    let q = ir.and(m, x.not(), y.not(), None).unwrap();
    ir.and(m, p.not(), q.not(), None).unwrap()
}

fn run_subject(s: BitSubject, fault: Option<StrashFault>) -> (BitSubject, Strash) {
    run_with(s, fault, StrashOpts::default())
}

fn run_with(
    mut s: BitSubject,
    fault: Option<StrashFault>,
    opts: StrashOpts,
) -> (BitSubject, Strash) {
    let mut pass = Strash {
        fault,
        opts,
        ..Strash::default()
    };
    run_pass(&mut env(), &mut pass, &mut s, &RewriteRefinement).unwrap();
    (s, pass)
}

fn run(ir: &BitIr) -> (BitSubject, Strash) {
    run_subject(subject(ir.clone(), 0), None)
}

/// Nothing is left to do: a second run changes nothing.
fn fixed_point(ir: &BitIr) {
    let (again, pass) = run(ir);
    let r = pass.report;
    assert_eq!(
        (
            r.merged,
            r.folded,
            r.substituted,
            r.xor_recovered,
            r.made,
            r.killed
        ),
        (0, 0, 0, 0, 0, 0),
        "{r:?}"
    );
    assert!(again.ir.content_eq(ir), "the second run changed the IR");
}

/// Whether the two Bit IRs give the same outputs, by the sweep of `sc-check`, ports by name.
fn same(a: &BitIr, b: &BitIr, m: BModuleId) -> bool {
    let (ka, kb) = (name_key(a, m), name_key(b, m));
    let pairs = pair(&comb_cut(a, m), &comb_cut(b, m), &ka, &kb).unwrap();
    let opts = CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(1_000_000),
        escalation: 0,
        members: 1,
        local: false,
        seed: 5,
    };
    let mut solver = BatSolver::new();
    check_comb((a, m), (b, m), &pairs, &opts, &mut solver, &Job::default())
        .unwrap()
        .all_equal()
}

// ---- what the pass does ----

#[test]
fn duplicated_gates_are_merged_and_the_check_passes() {
    let (ir, m) = duplicated(None);
    let (s, pass) = run(&ir);
    assert_eq!(gates(&ir, m), 4);
    assert_eq!(gates(&s.ir, m), 2);
    assert_eq!(pass.report.modules, 1);
    assert_eq!(pass.report.merged, 2);
    assert_eq!(pass.report.roles_dropped, 0);
    assert!(same(&ir, &s.ir, m));
    fixed_point(&s.ir);
}

#[test]
fn a_hashed_module_is_a_fixed_point() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let (s, pass) = run(&ir);
    assert_eq!(
        pass.report.merged + pass.report.folded + pass.report.xor_recovered,
        0
    );
    assert_eq!(gates(&s.ir, m), 2);
    assert!(s.ir.content_eq(&ir));
}

#[test]
fn a_three_and_xor_shape_is_recovered_and_the_check_passes() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let t = shape(&mut ir, m, a, b);
    ir.add_output(m, "o", 0, t).unwrap();
    assert_eq!(kinds(&ir, m, NodeKind::And), 3);
    let (s, pass) = run(&ir);
    assert_eq!(kinds(&s.ir, m, NodeKind::And), 0);
    assert_eq!(kinds(&s.ir, m, NodeKind::Xor), 1);
    assert_eq!(pass.report.xor_recovered, 1);
    assert!(same(&ir, &s.ir, m));
    fixed_point(&s.ir);
}

#[test]
fn the_faults_are_named_and_each_one_changes_a_result_it_is_meant_to() {
    // the names are the `MUTATE:` lines of the cases: every name parses back to its fault
    for f in StrashFault::ALL {
        assert_eq!(StrashFault::parse(f.name()), Some(f));
    }
    assert_eq!(StrashFault::parse("nothing"), None);
    // one fault with a direct effect: the polarity of a recovered XOR
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let t = shape(&mut ir, m, a.not(), b);
    ir.add_output(m, "o", 0, t).unwrap();
    let mut s = subject(ir.clone(), 0);
    let mut pass = Strash {
        fault: Some(StrashFault::DropXorComplement),
        ..Strash::default()
    };
    // the check refuses the result: the function changed
    let e = run_pass(&mut env(), &mut pass, &mut s, &RewriteRefinement);
    assert!(e.is_err() || !same(&ir, &s.ir, m));
}

// ---- regions ----

#[test]
fn gates_merge_inside_a_region_and_not_across_regions() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let (r0, r1) = (Some(DpRegionId::new(0)), Some(DpRegionId::new(1)));
    let x0 = ir.and(m, a, b, r0).unwrap();
    let x1 = ir.and(m, a, b, r0).unwrap();
    let y = ir.and(m, a, b, r1).unwrap();
    let z = ir.and(m, a, b, None).unwrap();
    for (k, l) in [x0, x1, y, z].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let (s, pass) = run_subject(subject(ir.clone(), 2), None);
    assert_eq!(gates(&s.ir, m), 3, "one in each region and one with none");
    assert_eq!(pass.report.merged, 1);
    assert!(same(&ir, &s.ir, m));
    // the pass that skipped the array regions leaves the twins apart
    let (bad, _) = run_subject(subject(ir.clone(), 2), Some(StrashFault::SkipArrayRegions));
    assert_eq!(gates(&bad.ir, m), 4);
}

// ---- the thread count and the numbering ----

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    let (ir, _) = duplicated(None);
    let one = run_at(1, || run(&ir).0.ir).unwrap();
    for threads in [8, 16] {
        let n = run_at(threads, || run(&ir).0.ir).unwrap();
        assert!(one.content_eq(&n), "{threads} threads");
    }
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

/// A module `top` of `k` sections `((a * b) + c) ^ a` with a compare, lowered (no marks).
fn lowered(width: u32, k: usize) -> BitIr {
    let text = {
        let mut t = String::from("sc.word 1\nmodule \"top\" {\n");
        let mut n = 0;
        let mut next = || {
            n += 1;
            n - 1
        };
        for s in 0..k {
            let (a, b, c) = (next(), next(), next());
            writeln!(t, "  %{a} = input \"a{s}\" : i{width}").unwrap();
            writeln!(t, "  %{b} = input \"b{s}\" : i{width}").unwrap();
            writeln!(t, "  %{c} = input \"c{s}\" : i{width}").unwrap();
            let (p, q, r, u, o) = (next(), next(), next(), next(), next());
            writeln!(t, "  %{p} = mul %{a}, %{b} : i{width}").unwrap();
            writeln!(t, "  %{q} = add %{p}, %{c} : i{width}").unwrap();
            writeln!(t, "  %{r} = xor %{q}, %{a} : i{width}").unwrap();
            writeln!(t, "  %{u} = add %{r}, %{b} : i{width}").unwrap();
            writeln!(t, "  %{o} = icmp ult %{u}, %{q} : i1").unwrap();
            writeln!(t, "  output \"y{s}\" %{u}\n  output \"z{s}\" %{o}").unwrap();
        }
        t + "}\n"
    };
    let w = WordText::read(&text, "w").unwrap_or_else(|d| panic!("{d:#?}"));
    let libs = Arc::new(libs().clone());
    match run_text(IrText::Word(w), "word(lower)", None, Some(&libs)).unwrap() {
        IrText::Bit(b) => b.ir,
        IrText::Word(_) => panic!("lower hands a Bit IR over"),
    }
}

fn top(ir: &BitIr) -> BModuleId {
    ir.modules()
        .into_iter()
        .find(|m| ir.module_name(*m) == "top")
        .unwrap()
}

#[test]
fn a_lowered_module_is_hashed_equal_to_its_function_and_is_a_fixed_point() {
    let ir = lowered(6, 2);
    let m = top(&ir);
    let (s, pass) = run(&ir);
    assert!(gates(&s.ir, m) <= gates(&ir, m));
    assert!(same(&ir, &s.ir, m));
    assert_eq!(pass.report.roles_dropped, 0);
    fixed_point(&s.ir);
}

#[test]
fn a_wide_design_gives_the_same_module_at_1_8_and_16_threads() {
    // the module of the design as a whole, digested: the result is a function of the design
    let ir = lowered(12, 6);
    let m = top(&ir);
    let digest = |ir: &BitIr| ir.module_digests(&KernelPar, &DpRegionTable::default());
    let one = run_at(1, || run(&ir).0.ir).unwrap();
    let want = digest(&one);
    for threads in [8, 16] {
        let n = run_at(threads, || run(&ir).0.ir).unwrap();
        assert!(one.content_eq(&n), "{threads} threads");
        assert_eq!(digest(&n).body, want.body, "{threads} threads: the digest");
    }
    assert!(
        gates(&one, m) < gates(&ir, m),
        "the module has gates to merge"
    );
    assert!(same(&ir, &one, m));
}

// ---- the roles of the arithmetic regions ----

fn marked(width: u32, kinds: &[OpKind]) -> (BitIr, DpRegionTable) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    for (k, kind) in kinds.iter().enumerate() {
        let a = input(&mut ir, m, &format!("a{k}"), width);
        let b = input(&mut ir, m, &format!("b{k}"), width);
        let v = nary(&mut ir, m, *kind, &[a, b]);
        output(&mut ir, m, &format!("y{k}"), v);
    }
    let opts = LowerOpts {
        arith_regions: Some(0),
        ..LowerOpts::default()
    };
    let l = lower(&ir, libs(), match_lib(), &opts).unwrap_or_else(|d| panic!("{d:#?}"));
    let table = regions(l.regions.len() as u32);
    (l.bit, table)
}

#[test]
fn the_roles_of_marked_adders_stay_and_no_region_is_lost() {
    let (bit, table) = marked(8, &[OpKind::Add, OpKind::Sub, OpKind::Add]);
    let m = top(&bit);
    let before = bit.arith_regions().count();
    assert!(before >= 3);
    let s = BitSubject {
        ir: bit.clone(),
        regions: table,
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let (s, pass) = run_subject(s, None);
    assert_eq!(s.ir.arith_regions().count(), before);
    assert_eq!(pass.report.roles_dropped, 0);
    assert_eq!(lost_regions(&s.ir), Vec::new());
    assert!(same(&bit, &s.ir, m));
}

// ---- the numbering of the rows ----

/// A net as a list of gates over earlier signals: (xor, a, b, complement mask).
type Net = Vec<(bool, usize, usize, u32)>;

fn random_net(seed: u64, inputs: usize, gates: usize) -> Net {
    let mut s = seed | 1;
    let mut rnd = |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s % n as u64) as usize
    };
    let mut net = Net::new();
    for k in 0..gates {
        let n = inputs + k;
        let lo = n.saturating_sub(10);
        let (a, b) = (lo + rnd(n - lo), lo + rnd(n - lo));
        if rnd(5) == 0 && a != b {
            // a shape over (a, b): the three ANDs are three gates of the list
            let (xa, xb) = (rnd(2) as u32, rnd(2) as u32);
            net.push((false, a, b, xa | xb << 1));
            net.push((false, a, b, (xa ^ 1) | (xb ^ 1) << 1));
            let m = inputs + net.len();
            net.push((false, m - 2, m - 1, 3));
            continue;
        }
        net.push((rnd(3) == 0, a, b, (rnd(2) | rnd(2) << 1) as u32));
    }
    net
}

/// The module of `net` with the gates made in `order` (a topological order of the list); the
/// outputs read the last gates in the order of the list, so the function is the same.
fn build(net: &Net, inputs: usize, order: &[usize]) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut sig: Vec<Option<Lit>> = vec![None; inputs + net.len()];
    for (i, s) in sig.iter_mut().take(inputs).enumerate() {
        *s = Some(ir.add_input(m, "i", i as u32).unwrap());
    }
    for &g in order {
        let (xor, a, b, c) = net[g];
        let (la, lb) = (sig[a].unwrap(), sig[b].unwrap());
        let (la, lb) = (
            Lit::from_raw(la.raw() ^ (c & 1)),
            Lit::from_raw(lb.raw() ^ (c >> 1 & 1)),
        );
        let l = if xor {
            ir.xor(m, la, lb, None)
        } else {
            ir.and(m, la, lb, None)
        };
        sig[inputs + g] = Some(l.unwrap());
    }
    for (k, g) in (net.len().saturating_sub(6)..net.len()).enumerate() {
        ir.add_output(m, "o", k as u32, sig[inputs + g].unwrap())
            .unwrap();
    }
    (ir, m)
}

/// A random topological order of the gates of `net`.
fn shuffled(net: &Net, inputs: usize, seed: u64) -> Vec<usize> {
    let mut s = seed | 1;
    let mut rnd = |n: usize| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        (s % n as u64) as usize
    };
    let mut done = vec![false; net.len()];
    let mut order = Vec::new();
    while order.len() < net.len() {
        let ready: Vec<usize> = (0..net.len())
            .filter(|&g| {
                !done[g]
                    && [net[g].1, net[g].2]
                        .iter()
                        .all(|&x| x < inputs || done[x - inputs])
            })
            .collect();
        let g = ready[rnd(ready.len())];
        done[g] = true;
        order.push(g);
    }
    order
}

fn go(body: &BitBody<&mut BitIr, craft_bit::Counts>, memo: &mut [Option<u64>], l: u32) -> u64 {
    if let Some(h) = memo[l as usize] {
        return h;
    }
    let lit = |body: &BitBody<&mut BitIr, craft_bit::Counts>, memo: &mut [Option<u64>], x: u32| {
        go(body, memo, x >> 1) ^ if x & 1 == 1 { 0x9E37_79B9_7F4A_7C15 } else { 0 }
    };
    let mut h = DefaultHasher::new();
    match body.view(l) {
        View::And([a, b]) | View::Xor([a, b]) => {
            let xor = matches!(body.view(l), View::Xor(_));
            let mut v = [lit(body, memo, a), lit(body, memo, b)];
            v.sort_unstable();
            (xor, v, body.tag(l)).hash(&mut h);
        }
        View::Const => 0_u8.hash(&mut h),
        _ => {
            let row = body.row_of(l).unwrap();
            let label = body
                .ir()
                .leaf_label(NodeId::new(row))
                .map(|(n, b)| (n.to_owned(), b));
            label.hash(&mut h);
        }
    }
    let r = h.finish();
    memo[l as usize] = Some(r);
    r
}

/// The structure of the cone of every output, without row ids: a leaf by its label, a gate by
/// its kind and the sorted structures of its operands, a complement by a mark. Equal for two
/// nets that differ in the numbering of their rows only.
fn structure(ir: &BitIr, m: BModuleId) -> Vec<u64> {
    let mut c = ir.clone();
    let (body, _) = BitBody::open_counts(&mut c, m, &KernelPar).unwrap();
    let mut memo: Vec<Option<u64>> = vec![None; body.id_bound() as usize];
    (0..body.num_slots())
        .map(|s| {
            let d = body.driver(s);
            go(&body, &mut memo, d >> 1) ^ u64::from(d & 1 == 1)
        })
        .collect()
}

#[test]
fn the_result_does_not_depend_on_the_numbering_of_the_rows() {
    // the two-level folds (`Aig_And`) choose by the order of the node numbers of the two
    // operands, so their result is a structure that depends on the numbering; every other rule
    // (merges, trivial folds, XOR recovery, rehash) does not
    let plain = StrashOpts {
        two_level: false,
        ..StrashOpts::default()
    };
    let inputs = 6;
    let mut differed = 0;
    for seed in 1..=40_u64 {
        let net = random_net(seed * 977, inputs, 90);
        let natural: Vec<usize> = (0..net.len()).collect();
        let (a, ma) = build(&net, inputs, &natural);
        let (b, mb) = build(&net, inputs, &shuffled(&net, inputs, seed * 31));
        // the same net, other numbers: the structures agree before and after
        assert_eq!(structure(&a, ma), structure(&b, mb), "seed {seed}: before");
        let (ra, _) = run_with(subject(a.clone(), 0), None, plain);
        let (rb, _) = run_with(subject(b.clone(), 0), None, plain);
        differed += usize::from(!a.content_eq(&b));
        assert_eq!(
            structure(&ra.ir, ma),
            structure(&rb.ir, mb),
            "seed {seed}: the result depends on the numbering"
        );
        assert_eq!(gates(&ra.ir, ma), gates(&rb.ir, mb), "seed {seed}: size");
        assert!(same(&a, &ra.ir, ma), "seed {seed}");
    }
    assert!(differed > 30, "the numberings differ in {differed} cases");
}

// ---- the check ----

#[test]
fn the_rewrite_check_refuses_a_stub_that_merges_two_different_gates() {
    let net = |second: &dyn Fn(&mut BitIr, BModuleId, Lit, Lit, Lit) -> Lit| {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let g0 = ir.and(m, a, b, None).unwrap();
        let g1 = second(&mut ir, m, a, b, c);
        ir.add_output(m, "o0", 0, g0).unwrap();
        ir.add_output(m, "o1", 0, g1).unwrap();
        ir
    };
    let before = net(&|ir, m, a, _, c| ir.and(m, a, c, None).unwrap());
    // the stub reads the first gate for both outputs
    let stub = net(&|ir, m, a, b, _| ir.and(m, a, b, None).unwrap());
    let e = env();
    let found = RewriteRefinement
        .check(&subject(before.clone(), 0), &subject(stub, 0), &(), &e, 256)
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    // and a rewrite that keeps the function is accepted
    let same_fn = net(&|ir, m, a, _, c| ir.and(m, c, a, None).unwrap());
    let ok = RewriteRefinement
        .check(&subject(before, 0), &subject(same_fn, 0), &(), &e, 256)
        .unwrap();
    assert!(ok.is_empty(), "{ok:?}");
}

#[test]
fn a_text_pipeline_runs_the_pass_after_the_lowering() {
    let w = WordText::read(
        "sc.word 1\nmodule \"top\" {\n  %0 = input \"a\" : i4\n  %1 = input \"b\" : i4\n  %2 = add %0, %1 : i4\n  output \"o\" %2\n}\n",
        "w",
    )
    .unwrap();
    let libs = Arc::new(libs().clone());
    let out = run_text(
        IrText::Word(w),
        "word(lower),bit(strash)",
        None,
        Some(&libs),
    )
    .unwrap();
    let IrText::Bit(b) = out else {
        panic!("a Bit IR")
    };
    let text = b.print();
    let again = run_text(
        IrText::Bit(BitText::read(&text, "b").unwrap()),
        "bit(strash)",
        None,
        None,
    )
    .unwrap();
    assert_eq!(again.print(), text, "a second strash changes nothing");
}
