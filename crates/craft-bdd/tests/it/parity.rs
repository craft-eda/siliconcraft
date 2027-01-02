//! Parity with real CUDD 3.0.0 on 148 Bit IR windows of ibex and cva6 (`tests/data/fixtures`),
//! variable order fixed (leaf `i` is variable `i`). The rows in `tests/data/cudd-rows.txt` come
//! from the CUDD reference harness (header line of that file). Two sequences, each in a fresh
//! manager made like `Cudd_Init(ni, 0, 256, 16384, 0)`:
//!
//! Sequence A (sizes, counts, hits): build every AND gate in file order, all gates referenced;
//! `dag` and `minterm` of the root; load condition `l = root xor var(q)` where the window has a
//! register input `q`, and `hits` = number of gates `g` with `leq(l, g)`; `exist`/`univ` = dag
//! size of the abstraction of the root over the cube of the even variables (`compute_cube`, all
//! positive); `restrict`/`constrain` = dag size with the care set defined by `care()` below.
//!
//! Sequence B (sifting): build the same gates, dereference every gate (the root stays
//! referenced), `reduce_heap_sift(0)`, then `dag` of the root and `read_perm(i)` for every i.
use crate::common::Rng;
use craft_bdd::{Bdd, Manager, Params};
use std::path::PathBuf;

struct Window {
    ni: u32,
    ands: Vec<(u32, u32, u32)>,
    out: u32,
    q: Option<u32>,
}

fn parse_aag(s: &str) -> Window {
    let mut it = s.lines();
    let h: Vec<&str> = it.next().unwrap().split_whitespace().collect();
    assert_eq!(h[0], "aag");
    let (i, l, o, a): (usize, usize, usize, usize) = (
        h[2].parse().unwrap(),
        h[3].parse().unwrap(),
        h[4].parse().unwrap(),
        h[5].parse().unwrap(),
    );
    assert!(l == 0 && o == 1);
    for _ in 0..i {
        it.next().unwrap();
    }
    let out: u32 = it.next().unwrap().trim().parse().unwrap();
    let ands = (0..a)
        .map(|_| {
            let v: Vec<u32> = it
                .next()
                .unwrap()
                .split_whitespace()
                .map(|x| x.parse().unwrap())
                .collect();
            (v[0], v[1], v[2])
        })
        .collect();
    let mut q = None;
    for line in it {
        if let Some(r) = line.strip_prefix('i') {
            let mut p = r.split_whitespace();
            let k: u32 = p.next().unwrap().parse().unwrap();
            if p.next() == Some("q") {
                q = Some(k);
            }
        }
    }
    Window {
        ni: i as u32,
        ands,
        out,
        q,
    }
}

fn data() -> PathBuf {
    PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("run the tests with cargo test or nextest"),
    )
    .join("tests/data")
}

#[derive(Debug)]
struct Row {
    name: String,
    ni: u32,
    dag: usize,
    minterm: f64,
    hits: Option<usize>,
    exist: usize,
    univ: usize,
    restrict: usize,
    constrain: usize,
    sift_dag: usize,
    perm: Vec<u32>,
}

fn rows() -> Vec<Row> {
    let text = std::fs::read_to_string(data().join("cudd-rows.txt")).unwrap();
    assert!(
        text.lines().next().unwrap().contains("CUDD 3.0.0"),
        "header line names the CUDD version"
    );
    text.lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            assert_eq!(f.len(), 11, "{l}");
            Row {
                name: f[0].to_string(),
                ni: f[1].parse().unwrap(),
                dag: f[2].parse().unwrap(),
                minterm: f[3].parse().unwrap(),
                hits: if f[4] == "-" {
                    None
                } else {
                    Some(f[4].parse().unwrap())
                },
                exist: f[5].parse().unwrap(),
                univ: f[6].parse().unwrap(),
                restrict: f[7].parse().unwrap(),
                constrain: f[8].parse().unwrap(),
                sift_dag: f[9].parse().unwrap(),
                perm: f[10].split(',').map(|x| x.parse().unwrap()).collect(),
            }
        })
        .collect()
}

fn window(name: &str) -> Window {
    parse_aag(
        &std::fs::read_to_string(data().join("fixtures").join(format!("{name}.aag"))).unwrap(),
    )
}

fn cudd_like(ni: u32) -> Manager {
    Manager::new(Params {
        num_vars: ni,
        unique_slots: 256,
        cache_slots: 16384,
        max_memory: 0,
    })
}

/// All gates referenced in file order; returns (gates, root) with the root referenced.
fn build(m: &mut Manager, w: &Window) -> (Vec<Bdd>, Bdd) {
    let mut nodes: Vec<Bdd> = vec![m.zero()];
    for i in 0..w.ni {
        let v = m.ith_var(i).unwrap();
        m.reference(v);
        nodes.push(v);
    }
    let lit = |nodes: &Vec<Bdd>, l: u32| {
        let n = nodes[(l / 2) as usize];
        if l & 1 == 1 { Manager::not(n) } else { n }
    };
    let mut gates = Vec::new();
    for &(lhs, r0, r1) in &w.ands {
        let g = m.and(lit(&nodes, r0), lit(&nodes, r1)).unwrap();
        m.reference(g);
        let v = (lhs / 2) as usize;
        while nodes.len() <= v {
            nodes.push(m.zero());
        }
        nodes[v] = g;
        gates.push(g);
    }
    let root = lit(&nodes, w.out);
    m.reference(root);
    (gates, root)
}

/// Care set: AND of two clauses of three literals each, drawn from the harness generator
/// (`Rng`, seed `0x9e3779b97f4a7c15 ^ ni`; per literal: variable `next() % ni`, then negate when
/// `next() & 1 == 1`). Referenced.
fn care(m: &mut Manager, ni: u32) -> Bdd {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15 ^ u64::from(ni));
    let mut c = m.one();
    for _ in 0..2 {
        let mut cl = m.zero();
        for _ in 0..3 {
            let v = rng.below(u64::from(ni)) as u32;
            let mut x = m.ith_var(v).unwrap();
            if rng.bit() {
                x = Manager::not(x);
            }
            cl = m.or(cl, x).unwrap();
            m.reference(cl);
        }
        c = m.and(c, cl).unwrap();
        m.reference(c);
    }
    c
}

struct SeqA {
    dag: usize,
    minterm: f64,
    hits: Option<usize>,
    exist: usize,
    univ: usize,
    restrict: usize,
    constrain: usize,
}

fn seq_a(name: &str) -> SeqA {
    let w = window(name);
    let mut m = cudd_like(w.ni);
    let (gates, root) = build(&mut m, &w);
    let dag = m.dag_size(root);
    let minterm = m.count_minterm(root, w.ni);
    let hits = w.q.map(|q| {
        let qv = m.ith_var(q).unwrap();
        let l = m.xor(root, qv).unwrap();
        m.reference(l);
        gates.iter().filter(|&&g| m.leq(l, g)).count()
    });
    let evens: Vec<Bdd> = (0..w.ni)
        .filter(|v| v % 2 == 0)
        .map(|v| m.ith_var(v).unwrap())
        .collect();
    let cube = m.compute_cube(&evens, None).unwrap();
    m.reference(cube);
    let e = m.exist_abstract(root, cube).unwrap();
    m.reference(e);
    let u = m.univ_abstract(root, cube).unwrap();
    m.reference(u);
    let c = care(&mut m, w.ni);
    let r = m.restrict(root, c).unwrap();
    m.reference(r);
    let k = m.constrain(root, c).unwrap();
    m.reference(k);
    SeqA {
        dag,
        minterm,
        hits,
        exist: m.dag_size(e),
        univ: m.dag_size(u),
        restrict: m.dag_size(r),
        constrain: m.dag_size(k),
    }
}

fn seq_b(name: &str) -> (usize, Vec<u32>, Manager, Bdd) {
    let w = window(name);
    let mut m = cudd_like(w.ni);
    let (gates, root) = build(&mut m, &w);
    for g in gates {
        m.deref(g);
    }
    m.reduce_heap_sift(0).unwrap();
    let perm = (0..w.ni).map(|i| m.read_perm(i)).collect();
    let d = m.dag_size(root);
    (d, perm, m, root)
}

fn check_rows(f: impl Fn(&Row, &SeqA) -> Result<(), String>) {
    let rows = rows();
    assert_eq!(rows.len(), 148);
    let mut bad = Vec::new();
    for r in &rows {
        let a = seq_a(&r.name);
        if let Err(e) = f(r, &a) {
            bad.push(format!("{}: {e}", r.name));
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} fixtures differ from CUDD:\n{}",
        bad.len(),
        rows.len(),
        bad.join("\n")
    );
}

#[test]
fn fixtures_are_the_ones_of_the_rows() {
    let rows = rows();
    let mut files: Vec<String> = std::fs::read_dir(data().join("fixtures"))
        .unwrap()
        .map(|e| {
            e.unwrap()
                .path()
                .file_stem()
                .unwrap()
                .to_str()
                .unwrap()
                .to_string()
        })
        .collect();
    files.sort();
    let mut names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
    names.sort();
    assert_eq!(files, names);
    for r in &rows {
        assert_eq!(window(&r.name).ni, r.ni, "{}", r.name);
        assert_eq!(window(&r.name).q.is_some(), r.hits.is_some(), "{}", r.name);
    }
}

#[test]
fn dag_size_after_build_equals_cudd() {
    check_rows(|r, a| {
        if r.dag == a.dag {
            Ok(())
        } else {
            Err(format!("dag {} want {}", a.dag, r.dag))
        }
    });
}

#[test]
fn count_minterm_equals_cudd() {
    check_rows(|r, a| {
        if r.minterm.to_bits() == a.minterm.to_bits() {
            Ok(())
        } else {
            Err(format!("minterm {} want {}", a.minterm, r.minterm))
        }
    });
}

#[test]
fn leq_hit_count_equals_cudd() {
    check_rows(|r, a| {
        if r.hits == a.hits {
            Ok(())
        } else {
            Err(format!("hits {:?} want {:?}", a.hits, r.hits))
        }
    });
}

#[test]
fn abstraction_sizes_equal_cudd() {
    check_rows(|r, a| {
        if (r.exist, r.univ) == (a.exist, a.univ) {
            Ok(())
        } else {
            Err(format!(
                "exist/univ {}/{} want {}/{}",
                a.exist, a.univ, r.exist, r.univ
            ))
        }
    });
}

#[test]
fn restrict_and_constrain_sizes_equal_cudd() {
    check_rows(|r, a| {
        if (r.restrict, r.constrain) == (a.restrict, a.constrain) {
            Ok(())
        } else {
            Err(format!(
                "restrict/constrain {}/{} want {}/{}",
                a.restrict, a.constrain, r.restrict, r.constrain
            ))
        }
    });
}

#[test]
fn sifting_size_and_permutation_equal_cudd() {
    let rows = rows();
    let mut bad = Vec::new();
    for r in &rows {
        let (d, perm, ..) = seq_b(&r.name);
        if d != r.sift_dag || perm != r.perm {
            bad.push(format!(
                "{}: dag {d} want {}; perm {perm:?} want {:?}",
                r.name, r.sift_dag, r.perm
            ));
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {} fixtures differ from CUDD:\n{}",
        bad.len(),
        rows.len(),
        bad.join("\n")
    );
}

#[test]
fn sifted_function_is_unchanged_on_the_fixtures() {
    // the root after sifting equals the root of a manager that never sifted, by evaluation on
    // seeded random assignments (the windows have up to 43 inputs)
    for r in rows().iter().step_by(5) {
        let w = window(&r.name);
        let (_, _, ms, rs) = seq_b(&r.name);
        let mut m0 = cudd_like(w.ni);
        let (_, r0) = build(&mut m0, &w);
        let mut rng = Rng(0x5eed ^ u64::from(w.ni));
        for _ in 0..300 {
            let a = rng.next() | (rng.next() << 31);
            assert_eq!(
                crate::common::eval(&ms, rs, a),
                crate::common::eval(&m0, r0, a),
                "{}",
                r.name
            );
        }
    }
}
