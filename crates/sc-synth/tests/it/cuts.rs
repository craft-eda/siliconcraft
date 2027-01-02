//! Priority cuts: truth tables against simulation, the limits `k` and `keep`, cut points as
//! leaves, area flow by hand, determinism and the match of every node to a library cell.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::sync::Arc;

use craft_bit::{BModuleId, BitIr, DffSpec, Lit, NodeId, NodeKind, is_cut_point};
use craft_db::library::{Function, PinDirection};
use craft_db::{LibSet, LoadedLib};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_synth::{
    Cut, CutMatcher, Cuts, DontUse, MatchLib, cut_matches, enumerate, enumerate_priced,
};

// ---- helpers ---------------------------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> LibSet {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .collect();
    cells.sort();
    let inputs = LibInputs {
        liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
        tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
        cell_lefs: cells.iter().map(|p| file(p)).collect(),
    };
    let built = build(&inputs, "test").unwrap();
    let lib = LoadedLib {
        path: "sky130".to_owned(),
        digest: [0; 32],
        library: Arc::new(built.library),
    };
    LibSet::from_libraries("tt", vec![lib]).unwrap()
}

/// A random circuit: six inputs, two flops, `gates` AND and XOR gates over everything made so
/// far, the last gates and some others as outputs, and random data inputs of the flops.
fn random_circuit(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let mut rng = Rng(seed);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..6).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut seqs = Vec::new();
    for name in ["r0", "r1"] {
        let spec = DffSpec {
            clk,
            d: pool[0],
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (s, q) = ir.dff(m, spec, name, None).unwrap();
        seqs.push(s);
        pool.push(q);
    }
    for _ in 0..gates {
        let a = pool[rng.below(pool.len())];
        let mut b = pool[rng.below(pool.len())];
        // The lowering folds a gate of one node twice; so does the generator.
        while b.node() == a.node() {
            b = pool[rng.below(pool.len())];
        }
        let a = if rng.next() & 1 == 1 { a.not() } else { a };
        let b = if rng.next() & 1 == 1 { b.not() } else { b };
        let g = if rng.next().is_multiple_of(3) {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    for s in seqs {
        let d = pool[rng.below(pool.len())];
        ir.set_seq_data(s, d).unwrap();
    }
    let n = pool.len();
    for (bit, l) in pool[n.saturating_sub(4)..].iter().enumerate() {
        ir.add_output(m, "o", bit as u32, *l).unwrap();
    }
    (ir, m)
}

/// The value of every node on 64 random patterns: sources are random, gates follow.
fn simulate(ir: &BitIr, m: BModuleId, seed: u64) -> Vec<u64> {
    let mut rng = Rng(seed);
    let mut v = vec![0u64; ir.node_count() as usize];
    for n in ir.nodes_of(m) {
        let val = |v: &[u64], l: Lit| {
            let x = v[l.node().raw() as usize];
            if l.is_compl() { !x } else { x }
        };
        v[n.raw() as usize] = match ir.node_kind(n) {
            NodeKind::And => {
                let [a, b] = ir.fanins(n);
                val(&v, a) & val(&v, b)
            }
            NodeKind::Xor => {
                let [a, b] = ir.fanins(n);
                val(&v, a) ^ val(&v, b)
            }
            _ => rng.next(),
        };
    }
    v
}

fn all_cuts(cuts: &Cuts) -> impl Iterator<Item = (NodeId, &Cut)> {
    cuts.nodes()
        .into_iter()
        .flat_map(move |n| cuts.of(n).iter().map(move |c| (n, c)))
}

fn key(c: &Cut) -> Vec<u32> {
    c.leaves().iter().map(|l| l.raw()).collect()
}

// ---- tests -----------------------------------------------------------------------------------

#[test]
fn cut_truth_tables_match_simulation() {
    let mut checked = 0;
    for seed in 0..8 {
        let (ir, m) = random_circuit(seed, 120);
        let v = simulate(&ir, m, seed + 100);
        for k in [2u8, 4, 6] {
            let cuts = enumerate(&ir, m, k, 8);
            for (n, c) in all_cuts(&cuts) {
                for p in 0..64 {
                    let row = c.leaves().iter().enumerate().fold(0usize, |r, (i, l)| {
                        r | (((v[l.raw() as usize] >> p) & 1) as usize) << i
                    });
                    let want = (v[n.raw() as usize] >> p) & 1;
                    assert_eq!(
                        (c.tt() >> row) & 1,
                        want,
                        "seed {seed} k {k} node {n:?} cut {:?} pattern {p}",
                        key(c)
                    );
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 100_000, "{checked}");
}

#[test]
fn cuts_respect_k_and_keep() {
    for (k, keep) in [(2u8, 1u16), (4, 3), (6, 8), (6, 1)] {
        let (ir, m) = random_circuit(7, 200);
        let cuts = enumerate(&ir, m, k, keep);
        let mut full = 0;
        for n in cuts.nodes() {
            let all = cuts.of(n);
            let (trivial, ranked) = all.split_last().unwrap();
            assert_eq!(key(trivial), [n.raw()], "the trivial cut is last");
            assert_eq!(trivial.tt(), 0b10);
            assert_eq!(cuts.mappable(n), ranked);
            if is_cut_point(&ir, n) {
                assert_eq!(ranked.len(), 0);
                continue;
            }
            assert!(!ranked.is_empty(), "node {n:?} has a cut");
            assert!(
                ranked.len() <= usize::from(keep),
                "{} > {keep}",
                ranked.len()
            );
            full += usize::from(ranked.len() == usize::from(keep));
            if k >= 2 {
                let [fa, fb] = ir.fanins(n).map(Lit::node);
                assert!(
                    ranked
                        .iter()
                        .any(|c| c.leaves().iter().all(|l| *l == fa || *l == fb)),
                    "node {n:?} keeps a cut inside its fanins"
                );
            }
            for c in ranked {
                assert!(c.leaves().len() <= usize::from(k));
                assert!(c.leaves().windows(2).all(|w| w[0].raw() < w[1].raw()));
            }
            // Ranked by area flow, then leaf count, then leaf IDs.
            for w in ranked.windows(2) {
                let a = (w[0].flow(), w[0].leaves().len(), key(&w[0]));
                let b = (w[1].flow(), w[1].leaves().len(), key(&w[1]));
                assert!(
                    a.0.total_cmp(&b.0)
                        .then_with(|| (a.1, &a.2).cmp(&(b.1, &b.2)))
                        .is_lt(),
                    "node {n:?}: {a:?} before {b:?}"
                );
            }
            // No cut contains the leaves of another.
            for (i, a) in ranked.iter().enumerate() {
                for (j, b) in ranked.iter().enumerate() {
                    assert!(
                        i == j || !a.leaves().iter().all(|l| b.leaves().contains(l)),
                        "node {n:?}: {:?} inside {:?}",
                        key(a),
                        key(b)
                    );
                }
            }
        }
        if keep >= 3 {
            assert!(full > 0, "k {k} keep {keep}: some node reaches the limit");
        }
    }
}

#[test]
fn cut_points_are_leaves() {
    for seed in 0..4 {
        let (ir, m) = random_circuit(seed + 40, 150);
        let cuts = enumerate(&ir, m, 6, 8);
        for n in ir.nodes_of(m) {
            if is_cut_point(&ir, n) {
                assert_eq!(key(&cuts.of(n)[0]), [n.raw()]);
                assert_eq!(cuts.of(n).len(), 1, "a cut point has the trivial cut only");
                continue;
            }
            for c in cuts.mappable(n) {
                // A walk from the node down to the leaves reaches a cut point only as a leaf.
                let mut stack = vec![n];
                let mut seen = std::collections::BTreeSet::new();
                while let Some(x) = stack.pop() {
                    if c.leaves().contains(&x) || !seen.insert(x) {
                        continue;
                    }
                    assert!(
                        !is_cut_point(&ir, x),
                        "node {n:?} cut {:?}: cut point {x:?} below the leaves",
                        key(c)
                    );
                    stack.extend(ir.fanins(x).map(Lit::node));
                }
            }
        }
        // The flop outputs are leaves of the cuts that read them.
        let q = ir
            .nodes_of(m)
            .into_iter()
            .find(|&n| ir.node_kind(n) == NodeKind::Dff)
            .unwrap();
        assert!(all_cuts(&cuts).any(|(n, c)| n != q && c.leaves().contains(&q)));
    }
}

#[test]
fn constant_fanin_is_not_a_leaf() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let x = ir.add_input(m, "x", 0).unwrap();
    let a = ir.and(m, x, Lit::TRUE, None).unwrap();
    let b = ir.and(m, x, Lit::FALSE, None).unwrap();
    ir.add_output(m, "a", 0, a).unwrap();
    ir.add_output(m, "b", 0, b).unwrap();
    let cuts = enumerate(&ir, m, 6, 8);
    let ca = cuts.mappable(a.node());
    assert_eq!(ca.len(), 1);
    assert_eq!((key(&ca[0]), ca[0].tt()), (vec![x.node().raw()], 0b10));
    let cb = cuts.mappable(b.node());
    assert_eq!((key(&cb[0]), cb[0].tt()), (vec![x.node().raw()], 0b00));
}

#[test]
fn area_flow_divides_by_fanout() {
    let build = |share: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "a", 1).unwrap();
        let c = ir.add_input(m, "a", 2).unwrap();
        let n1 = ir.and(m, a, b, None).unwrap();
        let n2 = ir.and(m, n1, c, None).unwrap();
        ir.add_output(m, "o", 0, n2).unwrap();
        if share {
            ir.add_output(m, "o", 1, n1).unwrap();
        }
        (ir, m, [a, b, c, n1, n2].map(Lit::node))
    };
    for (share, via_n1) in [(false, 2.0), (true, 1.5)] {
        let (ir, m, [a, b, c, n1, n2]) = build(share);
        let cuts = enumerate(&ir, m, 3, 8);
        let ranked = cuts.mappable(n2);
        assert_eq!(ranked.len(), 2);
        // {a, b, c}: one unit and leaves of flow zero.
        assert_eq!(key(&ranked[0]), [a.raw(), b.raw(), c.raw()]);
        assert!((ranked[0].flow() - 1.0).abs() < 1e-12);
        // {n1, c}: one unit and the flow of n1 shared over its fanouts.
        assert_eq!(key(&ranked[1]), [c.raw(), n1.raw()]);
        assert!(
            (ranked[1].flow() - via_n1).abs() < 1e-12,
            "share {share}: {}",
            ranked[1].flow()
        );
        assert!((cuts.flow(n2) - 1.0).abs() < 1e-12);
        assert!((cuts.flow(n1) - 1.0).abs() < 1e-12);
    }
}

#[test]
fn cut_functions_are_the_node_not_the_edge() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "a", 1).unwrap();
    // The node is a AND NOT b; the table is the node's, row = a + 2 b.
    let n = ir.and(m, a, b.not(), None).unwrap();
    ir.add_output(m, "o", 0, n).unwrap();
    let cuts = enumerate(&ir, m, 2, 4);
    let c = &cuts.mappable(n.node())[0];
    assert_eq!(key(c), [a.node().raw(), b.node().raw()]);
    assert_eq!(c.tt(), 0b0010);
}

#[test]
fn enumeration_is_reproducible() {
    let (ir, m) = random_circuit(3, 300);
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // The same input gives the same cuts, with unit and with priced flow, at any pool size.
    let dump = craft_kernel::pool::determinism_check(|| {
        format!(
            "{:?}{:?}",
            enumerate(&ir, m, 6, 8),
            enumerate_priced(&ir, m, 6, 8, &lib)
        )
    });
    assert!(dump.len() > 10_000);
}

#[test]
fn every_node_has_a_match() {
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let est = lib.estimate();
    for seed in 0..3 {
        let (ir, m) = random_circuit(seed + 10, 150);
        for cuts in [
            enumerate(&ir, m, 6, 8),
            enumerate_priced(&ir, m, 6, 8, &lib),
        ] {
            for n in ir.nodes_of(m) {
                if is_cut_point(&ir, n) {
                    continue;
                }
                // The cut of the two fanins always has a cell.
                let ms = cuts.mappable(n);
                assert!(
                    ms.iter().any(|c| !cut_matches(c, &lib).is_empty()),
                    "node {n:?} has no match"
                );
                assert!(
                    ms.iter().any(|c| c.leaves().len() <= 2),
                    "node {n:?} keeps its fanin cut"
                );
            }
        }
    }
    // A two-input AND cut matches in both phases: the AND class has and2 (out_neg unset)
    // and nand2 (out_neg set).
    let and = Cut::new(&[NodeId::new(1), NodeId::new(2)], 0b1000);
    let ms = cut_matches(&and, &lib);
    assert!(ms.iter().any(|m| !m.out_neg) && ms.iter().any(|m| m.out_neg));
    let min = ms.iter().map(|m| m.area).fold(f64::MAX, f64::min);
    assert!((min - est.and2_um2.unwrap()).abs() < 1e-9);
    let xor = Cut::new(&[NodeId::new(1), NodeId::new(2)], 0b0110);
    let min = cut_matches(&xor, &lib)
        .iter()
        .map(|m| m.area)
        .fold(f64::MAX, f64::min);
    assert!((min - est.xor2_um2.unwrap()).abs() < 1e-9);
}

/// The value of a match at row `w` of the cut table, by the documentation of `Match`.
fn eval_match(libs: &LibSet, m: &sc_synth::Match, k: usize, w: usize) -> u64 {
    let master = libs.master(m.cell);
    let out = master
        .pins
        .iter()
        .find(|p| p.direction == PinDirection::Output)
        .unwrap();
    let Some(Function::TruthTable { vars, bits }) = &out.function else {
        panic!("{} has no truth table", master.name)
    };
    assert_eq!(vars.len(), k);
    let mut idx = 0usize;
    for i in 0..k {
        let leaf = (w >> m.perm[i]) & 1;
        idx |= (leaf ^ usize::from((m.in_neg >> i) & 1)) << i;
    }
    ((*bits >> idx) & 1) ^ u64::from(m.out_neg)
}

#[test]
fn matches_follow_the_leaf_order_of_the_table() {
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    // Every match of every cut of a random circuit reproduces the table of its cut row by
    // row: a swapped leaf order in the table or in the matches would fail here.
    let mut n_cuts = 0;
    for seed in 0..3 {
        let (ir, m) = random_circuit(seed + 70, 80);
        let cuts = enumerate(&ir, m, 4, 6);
        for (_, c) in all_cuts(&cuts) {
            let k = usize::from(c.size());
            for mt in cut_matches(c, &lib) {
                for w in 0..(1usize << k) {
                    assert_eq!(
                        eval_match(&libs, &mt, k, w),
                        (c.tt() >> w) & 1,
                        "cut {:?} tt {:#x} row {w}: {mt:?}",
                        key(c),
                        c.tt()
                    );
                }
                n_cuts += 1;
            }
        }
    }
    assert!(n_cuts > 1000, "{n_cuts}");
    // x0 AND NOT x1 and x1 AND NOT x0 are different functions with different matches.
    let a = Cut::new(&[NodeId::new(3), NodeId::new(9)], 0b0010);
    let b = Cut::new(&[NodeId::new(3), NodeId::new(9)], 0b0100);
    assert_ne!(cut_matches(&a, &lib), cut_matches(&b, &lib));
}

#[test]
fn cut_matcher_caches_per_function() {
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let (ir, m) = random_circuit(5, 200);
    let cuts = enumerate(&ir, m, 4, 8);
    let mut matcher = CutMatcher::new();
    assert!(matcher.is_empty());
    let mut tts = std::collections::BTreeSet::new();
    for (_, c) in all_cuts(&cuts) {
        let got = matcher.matches(c, &lib).to_vec();
        assert_eq!(got, cut_matches(c, &lib));
        tts.insert((c.leaves().len(), c.tt()));
    }
    assert_eq!(matcher.len(), tts.len());
}

/// Counts and time on a large random circuit. `cargo test -p sc-synth --release --test cuts --
/// --ignored --nocapture`.
#[test]
#[ignore = "measurement"]
#[allow(
    clippy::disallowed_methods,
    reason = "a measurement reads the wall clock"
)]
fn measure_enumeration() {
    let gates = 200_000;
    let (ir, m) = random_circuit(1, gates);
    for (k, keep) in [(4u8, 8u16), (6, 8), (6, 16)] {
        let t = std::time::Instant::now();
        let cuts = enumerate(&ir, m, k, keep);
        println!(
            "k {k} keep {keep}: {gates} gates, {} cuts, {:.2} s",
            cuts.total(),
            t.elapsed().as_secs_f64()
        );
    }
}

#[test]
fn priced_flow_is_cell_area_plus_leaf_flow() {
    let libs = sky130();
    let lib = MatchLib::new(&libs, &DontUse::none()).unwrap();
    let and2 = lib.estimate().and2_um2.unwrap();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "a", 1).unwrap();
    let c = ir.add_input(m, "a", 2).unwrap();
    let n1 = ir.and(m, a, b, None).unwrap();
    let n2 = ir.and(m, n1, c, None).unwrap();
    ir.add_output(m, "o", 0, n2).unwrap();
    let cuts = enumerate_priced(&ir, m, 2, 4, &lib);
    // Leaves are inputs: flow zero, so the flow is the area of the smallest AND-class cell.
    let c1 = &cuts.mappable(n1.node())[0];
    assert!((c1.flow() - and2).abs() < 1e-9, "{} vs {and2}", c1.flow());
    // {n1, c}: and2 plus the flow of n1 over its single use.
    let c2 = &cuts.mappable(n2.node())[0];
    assert!((c2.flow() - 2.0 * and2).abs() < 1e-9, "{}", c2.flow());
}

// ---- the cut store as an analysis --------------------------------------------------------------

fn as_rows(cuts: &Cuts) -> Vec<(u32, Vec<u32>, u64)> {
    all_cuts(cuts)
        .map(|(n, c)| (n.raw(), key(c), c.tt()))
        .collect()
}

fn commit_ir(db: &mut craft_db::Db, ir: &BitIr) {
    let mut t = db.begin();
    t.set_extension(Arc::new(ir.clone())).unwrap();
    let _ = t.commit("ir");
}

#[test]
fn the_cut_store_serves_the_enumeration_and_follows_the_bit_extension() {
    use craft_kernel::{Analyses, Env};
    use sc_synth::{CutKnobs, CutStore};

    let knobs = CutKnobs { k: 6, keep: 8 };
    let (ir, m) = random_circuit(3, 150);
    let mut db = craft_db::Db::new();
    let (mut env, mut an) = (Env::default(), Analyses::new());

    // No Bit IR in the design: the code of the stage `map` for the same case.
    let e = an.get::<CutStore>(&db, &mut env, (), knobs).unwrap_err();
    assert_eq!(*e.code(), sc_synth::codes::SYN0506);

    commit_ir(&mut db, &ir);
    let want = as_rows(&enumerate(&ir, m, 6, 8));
    let store = an.get::<CutStore>(&db, &mut env, (), knobs).unwrap();
    assert_eq!(as_rows(store.of(m).unwrap()), want);
    assert_ne!(want.len(), 0);

    // The same request at the same epoch is served, and so is one after a commit that does not
    // touch the extension.
    let _ = an.get::<CutStore>(&db, &mut env, (), knobs).unwrap();
    let mut t = db.begin();
    t.add_module("other");
    let _ = t.commit("module");
    let store = an.get::<CutStore>(&db, &mut env, (), knobs).unwrap();
    assert_eq!(as_rows(store.of(m).unwrap()), want);
    let s = an.stats().into_iter().find(|s| s.0 == "cuts").unwrap().1;
    assert_eq!((s.builds, s.reused, s.syncs), (1, 1, 1), "{s:?}");

    // A new Bit IR is built again, and other limits are another key.
    let (ir2, m2) = random_circuit(4, 150);
    commit_ir(&mut db, &ir2);
    let store = an.get::<CutStore>(&db, &mut env, (), knobs).unwrap();
    assert_eq!(
        as_rows(store.of(m2).unwrap()),
        as_rows(&enumerate(&ir2, m2, 6, 8))
    );
    let small = CutKnobs { k: 3, keep: 2 };
    let store = an.get::<CutStore>(&db, &mut env, (), small).unwrap();
    assert_eq!(
        as_rows(store.of(m2).unwrap()),
        as_rows(&enumerate(&ir2, m2, 3, 2))
    );
    let s = an.stats().into_iter().find(|s| s.0 == "cuts").unwrap().1;
    assert_eq!(s.builds, 3, "{s:?}");
}
