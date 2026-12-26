//! Throwaway comparison of BDD crates on `.aag` windows. Not part of the workspace.
//!
//! `bddcmp <backend> <dir> <threads> <reps>`; one backend per build feature.
#![allow(clippy::all, dead_code, unused_imports)]
use std::collections::HashMap;
use std::time::{Duration, Instant};

mod aag;
mod be;

use aag::Aag;
use be::{Bk, Over};

#[derive(Default, Clone)]
pub struct Stats {
    pub build: Duration,
    pub create: Duration,
    pub leq: Duration,
    pub exists: Duration,
    pub restrict: Duration,
    pub collapse: Duration,
    pub collapse_sift: Duration,
    pub peak: usize,
    pub retained: usize,
    pub root_nodes: usize,
    pub root_nodes_sifted: usize,
    pub over: u32,
    pub leq_true: u64,
    pub fixtures: u32,
    pub sift_na: bool,
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 33
    }
}

fn build<B: Bk>(m: &mut B, a: &Aag) -> Result<(Vec<B::H>, B::H), Over> {
    // nodes[v] = BDD of variable/gate v (1-based); literal l -> nodes[l/2] negated if l&1
    let mut nodes: Vec<B::H> = Vec::with_capacity(a.max_var as usize + 1);
    nodes.push(m.zero());
    for i in 0..a.ni {
        nodes.push(m.var(i as u32)?);
    }
    let mut neg: Vec<Option<B::H>> = vec![None; a.max_var as usize + 1];
    fn lit<B: Bk>(m: &mut B, nodes: &[B::H], neg: &mut Vec<Option<B::H>>, l: u32) -> Result<B::H, Over> {
        let v = (l / 2) as usize;
        if l & 1 == 0 {
            Ok(nodes[v].clone())
        } else {
            if neg[v].is_none() {
                neg[v] = Some(m.not(&nodes[v])?);
            }
            Ok(neg[v].clone().unwrap())
        }
    }
    let mut gates = Vec::new();
    for &(lhs, r0, r1) in &a.ands {
        let x = lit(m, &nodes, &mut neg, r0)?;
        let y = lit(m, &nodes, &mut neg, r1)?;
        let tg = Instant::now();
        let g = m.and(&x, &y)?;
        if std::env::var("BDDCMP_TRACE").is_ok() && tg.elapsed().as_millis() > 50 { eprintln!("gate lhs={} slow {:?} size={}", lhs, tg.elapsed(), m.size(&g)); }
        let v = (lhs / 2) as usize;
        while nodes.len() <= v {
            nodes.push(m.zero());
        }
        nodes[v] = g.clone();
        gates.push(g);
    }
    let root = lit(m, &nodes, &mut neg, a.out)?;
    Ok((gates, root))
}

fn run_one<B: Bk>(a: &Aag, is_mux: bool, st: &mut Stats, cap: usize) {
    let t00 = Instant::now();
    let mut m = B::new(a.ni as u32, cap);
    st.create += t00.elapsed();
    let t0 = Instant::now();
    let built = build(&mut m, a);
    let tb = t0.elapsed();
    let Ok((gates, root)) = built else {
        st.over += 1;
        st.build += tb;
        return;
    };
    st.fixtures += 1;
    if std::env::var("BDDCMP_TRACE").is_ok() { eprintln!("build done {:?} gates={}", tb, gates.len()); }
    st.build += tb;
    st.root_nodes = st.root_nodes.max(m.size(&root));
    st.peak = st.peak.max(m.peak());
    st.retained += m.retained(&gates, &root);
    if is_mux {
        // collapse = build the root; with one sifting pass on the manager
        let t = Instant::now();
        let r = m.sift(&root);
        match r {
            None => st.sift_na = true,
            Some(Ok(())) => {
                st.collapse_sift += t.elapsed();
                st.root_nodes_sifted += m.size(&root);
            }
            Some(Err(_)) => st.over += 1,
        }
        st.peak = st.peak.max(m.peak());
    } else if let Some(q) = a.q {
        // load condition and leq against every window node
        let t = Instant::now();
        let qv = m.var(q as u32);
        let l = qv.and_then(|qv| m.xor(&root, &qv));
        match l {
            Err(_) => st.over += 1,
            Ok(l) => {
                let mut cnt = 0u64;
                for g in &gates {
                    match m.leq(&l, g) {
                        Ok(true) => cnt += 1,
                        Ok(false) => {}
                        Err(_) => {
                            st.over += 1;
                            break;
                        }
                    }
                }
                st.leq_true += cnt;
            }
        }
        st.leq += t.elapsed();
        if std::env::var("BDDCMP_TRACE").is_ok() { eprintln!("leq done {:?}", t.elapsed()); }
        // exists over the even variables
        let t = Instant::now();
        let vs: Vec<u32> = (0..a.ni as u32).filter(|v| v % 2 == 0).collect();
        if m.exists(&root, &vs).is_err() {
            st.over += 1;
        }
        st.exists += t.elapsed();
        if std::env::var("BDDCMP_TRACE").is_ok() { eprintln!("exists done {:?}", t.elapsed()); }
        // restrict with a seeded random care: AND of two clauses of three literals
        let t = Instant::now();
        let mut rng = Rng(0x9e3779b97f4a7c15 ^ a.ni as u64);
        let care = (|| -> Result<B::H, Over> {
            let mut c = m.one();
            for _ in 0..2 {
                let mut cl = m.zero();
                for _ in 0..3 {
                    let v = (rng.next() % a.ni as u64) as u32;
                    let mut x = m.var(v)?;
                    if rng.next() & 1 == 1 {
                        x = m.not(&x)?;
                    }
                    cl = m.or(&cl, &x)?;
                }
                c = m.and(&c, &cl)?;
            }
            Ok(c)
        })();
        match care.and_then(|c| m.restrict(&root, &c)) {
            Ok(_) => {}
            Err(_) => st.over += 1,
        }
        st.restrict += t.elapsed();
        st.peak = st.peak.max(m.peak());
    }
    let t = Instant::now();
    drop((gates, root));
    drop(m);
    st.create += t.elapsed();
}

fn run_all<B: Bk>(fixtures: &[(Aag, bool)], cap: usize) -> Stats {
    let mut st = Stats::default();
    for (a, mux) in fixtures {
        run_one::<B>(a, *mux, &mut st, cap);
    }
    st
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn report(tag: &str, v: &[Stats], wall: Duration) {
    let s = &v[0];
    let sum = |f: &dyn Fn(&Stats) -> Duration| ms(v.iter().map(|x| f(x)).max().unwrap());
    println!(
        "{tag} wall_ms={:.1} create+drop={:.1} build={:.1} leq={:.1} exists={:.1} restrict={:.1} sift={:.1} (max over threads) fixtures={} over={} peak={} retained={} max_root={} root_sifted_sum={} sift_na={} leq_true={}",
        ms(wall),
        sum(&|x| x.create),
        sum(&|x| x.build),
        sum(&|x| x.leq),
        sum(&|x| x.exists),
        sum(&|x| x.restrict),
        sum(&|x| x.collapse_sift),
        s.fixtures,
        s.over,
        s.peak,
        s.retained,
        s.root_nodes,
        s.root_nodes_sifted,
        s.sift_na,
        s.leq_true,
    );
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = &args[1];
    let threads: usize = args[2].parse().unwrap();
    let reps: usize = args[3].parse().unwrap();
    let cap: usize = args.get(4).map(|s| s.parse().unwrap()).unwrap_or(1 << 20);
    if dir == "captest" {
        captest::<be::Backend>(cap);
        return;
    }
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().map_or(false, |e| e == "aag"))
        .collect();
    files.sort();
    let fx: Vec<(Aag, bool)> = files
        .iter()
        .map(|p| (Aag::read(&std::fs::read_to_string(p).unwrap()), p.file_name().unwrap().to_str().unwrap().contains("-mux-")))
        .collect();
    let kinds: [(&str, Box<dyn Fn(&bool) -> bool>); 3] = [
        ("all", Box::new(|_| true)),
        ("next", Box::new(|m| !*m)),
        ("mux", Box::new(|m| *m)),
    ];
    for (kname, pred) in kinds.iter() {
        let sel: Vec<(Aag, bool)> = fx.iter().filter(|(_, m)| pred(m)).cloned().collect();
        if sel.is_empty() || *kname == "all" {
            continue;
        }
        let mut best: Option<(Duration, Vec<Stats>)> = None;
        for _ in 0..reps {
            let t = Instant::now();
            let res: Vec<Stats> = if threads == 1 {
                vec![run_all::<be::Backend>(&sel, cap)]
            } else {
                std::thread::scope(|s| {
                    let hs: Vec<_> = (0..threads)
                        .map(|_| s.spawn(|| run_all::<be::Backend>(&sel, cap)))
                        .collect();
                    hs.into_iter().map(|h| h.join().unwrap()).collect()
                })
            };
            let w = t.elapsed();
            if best.as_ref().map_or(true, |b| w < b.0) {
                best = Some((w, res));
            }
        }
        let (w, res) = best.unwrap();
        report(&format!("{} {} n={} threads={}", be::NAME, kname, sel.len(), threads), &res, w);
    }
}

/// f = OR_i (x_i & y_i) with all x before all y: 2^n nodes. A cap must stop the build inside
/// an operation (the first `or` that grows past it), not after it.
fn captest<B: Bk>(cap: usize) {
    for n in [10u32, 14, 18, 22] {
        let t = Instant::now();
        let mut m = B::new(2 * n, cap);
        let r = (|| -> Result<usize, Over> {
            let mut f = m.zero();
            for i in 0..n {
                let x = m.var(i)?;
                let y = m.var(n + i)?;
                let t = m.and(&x, &y)?;
                f = m.or(&f, &t)?;
            }
            Ok(m.size(&f))
        })();
        let peak = m.peak();
        match r {
            Ok(s) => println!("{} captest n={n} cap={cap}: ok size={s} peak={peak} ({:.1} ms)", be::NAME, ms(t.elapsed())),
            Err(_) => println!("{} captest n={n} cap={cap}: OVER peak={peak} ({:.1} ms)", be::NAME, ms(t.elapsed())),
        }
    }
}
