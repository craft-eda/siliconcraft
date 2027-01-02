//! Random formulas that hold for a known assignment, at any width: no answer may be
//! unsatisfiable, and no term may change its value.

use craft_bv::blast::Blaster;
use craft_bv::eval::eval;
use craft_bv::generate::random;
use craft_bv::simplify::simplify;
use craft_bv::{Answer, Arena, Bv, Op, TermId, solve};
use craft_core::rng::{mix, step};
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget};

const WIDE: [u32; 10] = [31, 32, 33, 63, 64, 65, 127, 128, 129, 193];

fn pick(s: &mut u64, n: usize) -> usize {
    (step(s) % n as u64) as usize
}

/// A value that is often at an edge.
fn value(s: &mut u64, w: u32) -> Bv {
    let v = Bv::from_limbs(w, (0..w.div_ceil(64)).map(|_| step(s)).collect());
    let k = pick(s, w as usize) as u32;
    match pick(s, 7) {
        0 => Bv::zero(w),
        1 => Bv::ones(w),
        2 => Bv::one_hot(w, k),
        3 => v.lshr_by(k),
        4 => Bv::from_u64(w, pick(s, 2 * w as usize) as u64),
        _ => v,
    }
}

fn cmp(a: &mut Arena, op: Op, x: TermId, y: TermId) -> TermId {
    a.intern(op, 1, [x.0, y.0, 0])
}

/// A formula and an assignment that makes it true.
fn planted(seed: u64, w: u32, terms: usize) -> (Arena, Vec<TermId>, Vec<Bv>) {
    let f = random(seed, w, 4, terms);
    let mut a = f.arena;
    let s = &mut mix(seed ^ 0x5eed);
    let vars: Vec<Bv> = a.vars().to_vec().iter().map(|v| value(s, v.1)).collect();
    let all: Vec<TermId> = (0..a.len() as u32).map(TermId).collect();
    let val = eval(&a, &all, &vars);
    let of = |w| -> Vec<TermId> {
        let all = all.iter().copied();
        all.filter(|&t| a.width(t) == w && a.node(t).op != Op::Const)
            .collect()
    };
    let (words, bits) = (of(w), of(1));
    let mut facts: Vec<TermId> = Vec::new();
    for _ in 0..2 + pick(s, 5) {
        let x = if pick(s, 2) == 0 {
            words[pick(s, 4)]
        } else {
            words[pick(s, words.len())]
        };
        let y = words[pick(s, words.len())];
        let (vx, vy) = (&val[x.0 as usize], &val[y.0 as usize]);
        let t = match pick(s, 7) {
            // x = y + c, and k * x + y = c with an odd k.
            0..=2 => {
                let c = a.constant(&vx.sub(vy));
                let r = a.intern(Op::Add, w, [y.0, c.0, 0]);
                cmp(&mut a, Op::Eq, x, r)
            }
            3 => {
                let k = value(s, w).or(&Bv::from_u64(w, 1));
                let (kt, c) = (a.constant(&k), a.constant(&k.mul(vx).add(vy)));
                let m = a.intern(Op::Mul, w, [x.0, kt.0, 0]);
                let l = a.intern(Op::Add, w, [m.0, y.0, 0]);
                cmp(&mut a, Op::Eq, l, c)
            }
            // x + y /= c.
            4 => {
                let c = vx.add(vy).add(&Bv::one_hot(w, pick(s, w as usize) as u32));
                let c = a.constant(&c);
                let l = a.intern(Op::Add, w, [x.0, y.0, 0]);
                let e = cmp(&mut a, Op::Eq, l, c);
                a.intern(Op::Not, 1, [e.0, 0, 0])
            }
            _ if bits.is_empty() => continue,
            n => {
                let b = bits[pick(s, bits.len())];
                let b = if val[b.0 as usize].is_one() {
                    b
                } else {
                    a.intern(Op::Not, 1, [b.0, 0, 0])
                };
                // An earlier fact inside this one.
                match facts.last() {
                    Some(&f) if n == 5 => {
                        let g = facts[pick(s, facts.len())];
                        let i = a.intern(Op::Ite, 1, [g.0, b.0, f.0]);
                        cmp(&mut a, Op::Eq, i, f)
                    }
                    _ => b,
                }
            }
        };
        facts.push(t);
    }
    assert!(eval(&a, &facts, &vars).iter().all(Bv::is_one));
    (a, facts, vars)
}

fn seeds(n: u64) -> std::ops::Range<u64> {
    let at = |k, d| std::env::var(k).map_or(d, |v: String| v.parse().unwrap());
    let from = at("SC_BV_SEED", 0);
    from..from + at("SC_BV_COUNT", n)
}

#[test]
fn a_formula_with_a_model_is_not_refuted() {
    for seed in seeds(1000) {
        let w = if seed % 2 == 0 {
            1 + (seed / 2 % 9) as u32
        } else {
            WIDE[(seed / 2 % 10) as usize]
        };
        let (a, f, _) = planted(seed, w, 3 + (seed % 14) as usize);
        let s = simplify(&a, &f);
        let no = s
            .assertions
            .iter()
            .any(|&t| s.arena.value(t).is_some_and(|v| v.is_zero()));
        assert!(
            !no,
            "seed {seed} width {w}: false by rewriting, but it has a model"
        );
        if w > 9 {
            continue;
        }
        let r = solve(
            &a,
            &f,
            &mut BatSolver::new(),
            Budget::conflicts(2000),
            &Job::default(),
        );
        let r = r.unwrap_or_else(|e| panic!("seed {seed} width {w}: {e:?}"));
        assert!(
            !matches!(r.answer, Answer::Unsat { .. }),
            "seed {seed} width {w}: unsat, but it has a model"
        );
    }
}

/// The rewriter and the circuits at wide widths, on values at the edges.
#[test]
fn wide_terms_keep_their_value() {
    for seed in seeds(150) {
        let w = WIDE[(seed % 10) as usize];
        let (a, _, _) = planted(seed, w, 3 + (seed % 9) as usize);
        let mut b = a.with_same_vars();
        let mut map: Vec<TermId> = Vec::new();
        for t in (0..a.len() as u32).map(TermId) {
            let n = a.node(t);
            let r = match n.op {
                Op::Var => b.var_term(n.args[0]),
                Op::Const => b.constant(&a.value(t).unwrap()),
                op => {
                    let x: Vec<TermId> = n.children().map(|c| map[c.0 as usize]).collect();
                    b.mk(op, n.width, n.args[1], &x)
                }
            };
            map.push(r);
        }
        let all: Vec<TermId> = (0..a.len() as u32).map(TermId).collect();
        let mut g = Blaster::default();
        g.blast(&b, &map);
        let s = &mut mix(seed);
        for _ in 0..4 {
            let vars: Vec<Bv> = a.vars().iter().map(|v| value(s, v.1)).collect();
            let (want, got) = (eval(&a, &all, &vars), eval(&b, &map, &vars));
            let mut inputs = std::collections::BTreeMap::new();
            for (v, x) in vars.iter().enumerate() {
                let t = b.var_term(v as u32);
                for (i, e) in g.bits(&b, t).unwrap_or(&[]).iter().enumerate() {
                    inputs.insert(*e, x.bit(i as u32));
                }
            }
            for (i, &t) in map.iter().enumerate() {
                assert_eq!(
                    want[i],
                    got[i],
                    "seed {seed}, rewriter, term {i} {:?}",
                    a.node(all[i])
                );
                let bits = g.bits(&b, t).unwrap();
                for (k, v) in g
                    .aig
                    .eval(bits, |e| inputs.get(&e).copied().unwrap_or(false))
                    .into_iter()
                    .enumerate()
                {
                    assert_eq!(
                        want[i].bit(k as u32),
                        v,
                        "seed {seed}, circuit, term {i} bit {k} {:?}",
                        b.node(t)
                    );
                }
            }
        }
    }
}
