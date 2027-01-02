//! The folds, the key and the XOR shape of `craft_logic::strash`, against a plain evaluator.
//!
//! The evaluator is a table of gates over three inputs and shares no code with the crate but
//! the literal type.

use craft_logic::{Fold, LocalLit, StrashKey, fold_and, fold_and_two_level, fold_xor, xor_shape};

#[derive(Clone, Copy)]
struct G {
    xor: bool,
    f: [LocalLit; 2],
}

/// Node 0 is the constant, 1 to 3 the inputs, 4.. the gates.
struct Net {
    gates: Vec<G>,
}

fn lit(n: u32, c: bool) -> LocalLit {
    LocalLit::new(n, c)
}

impl Net {
    fn eval(&self, l: LocalLit, pat: u32) -> bool {
        let n = l.node() as usize;
        let v = match n {
            0 => false,
            1..=3 => (pat >> (n - 1)) & 1 == 1,
            _ => {
                let g = self.gates[n - 4];
                let (a, b) = (self.eval(g.f[0], pat), self.eval(g.f[1], pat));
                if g.xor { a ^ b } else { a & b }
            }
        };
        v ^ l.is_compl()
    }

    fn fanins(&self, n: u32) -> Option<[LocalLit; 2]> {
        let i = n as usize;
        (i >= 4 && !self.gates[i - 4].xor).then(|| self.gates[i - 4].f)
    }

    /// The value of a fold: a gate is built from its key.
    fn fold_eval(&self, f: Fold, pat: u32) -> bool {
        match f {
            Fold::Lit(l) => self.eval(l, pat),
            Fold::Gate { key, flip } => {
                let [a, b] = key.fanins();
                let (x, y) = (self.eval(a, pat), self.eval(b, pat));
                (if key.is_xor() { x ^ y } else { x & y }) ^ flip
            }
        }
    }

    fn lits(&self) -> Vec<LocalLit> {
        lits_to(4 + u32::try_from(self.gates.len()).unwrap_or_default())
    }
}

fn lits_to(n: u32) -> Vec<LocalLit> {
    (0..n).flat_map(|i| [lit(i, false), lit(i, true)]).collect()
}

fn same(net: &Net, f: Fold, want: impl Fn(u32) -> bool) -> bool {
    (0..8).all(|p| net.fold_eval(f, p) == want(p))
}

#[test]
fn one_level_folds_are_the_function_for_every_pair() {
    let net = Net { gates: vec![] };
    for a in net.lits() {
        for b in net.lits() {
            let f = fold_and(a, b, 0);
            assert!(
                same(&net, f, |p| net.eval(a, p) & net.eval(b, p)),
                "and {a:?} {b:?}"
            );
            let f = fold_xor(a, b, 0);
            assert!(
                same(&net, f, |p| net.eval(a, p) ^ net.eval(b, p)),
                "xor {a:?} {b:?}"
            );
        }
    }
}

#[test]
fn the_trivial_cases_make_no_gate_and_the_rest_one() {
    let x = lit(1, false);
    let y = lit(2, false);
    assert_eq!(fold_and(x, x, 0), Fold::Lit(x));
    assert_eq!(fold_and(x, x.not(), 0), Fold::Lit(LocalLit::FALSE));
    assert_eq!(fold_and(x, LocalLit::TRUE, 0), Fold::Lit(x));
    assert_eq!(fold_and(LocalLit::FALSE, x, 0), Fold::Lit(LocalLit::FALSE));
    assert_eq!(fold_xor(x, x, 0), Fold::Lit(LocalLit::FALSE));
    assert_eq!(fold_xor(x, x.not(), 0), Fold::Lit(LocalLit::TRUE));
    assert_eq!(fold_xor(x, LocalLit::TRUE, 0), Fold::Lit(x.not()));
    assert_eq!(fold_xor(LocalLit::FALSE, x, 0), Fold::Lit(x));
    assert!(matches!(fold_and(x, y, 0), Fold::Gate { flip: false, .. }));
    assert!(matches!(fold_xor(x, y, 0), Fold::Gate { flip: false, .. }));
}

#[test]
fn an_xor_key_has_uncomplemented_operands_and_the_parity_on_the_result() {
    let (x, y) = (lit(1, false), lit(2, false));
    let k = |a, b| match fold_xor(a, b, 0) {
        Fold::Gate { key, flip } => (key, flip),
        Fold::Lit(_) => panic!("no gate"),
    };
    let (k0, f0) = k(x, y);
    assert_eq!(k0.fanins(), [x, y]);
    assert!(!f0);
    for (a, b, flip) in [
        (x.not(), y, true),
        (x, y.not(), true),
        (x.not(), y.not(), false),
        (y, x.not(), true),
    ] {
        let (kk, ff) = k(a, b);
        assert_eq!(kk, k0, "{a:?} {b:?}");
        assert_eq!(ff, flip);
    }
}

#[test]
fn the_region_tag_is_part_of_the_key() {
    let (x, y) = (lit(1, false), lit(2, false));
    let r = 1u32;
    let key = |dp| match fold_and(x, y, dp) {
        Fold::Gate { key, .. } => key,
        Fold::Lit(_) => panic!(),
    };
    assert_ne!(key(0), key(r));
    assert_eq!(key(r), key(r));
    let mut t = craft_bit::hash::HashTable::new();
    t.insert(key(0).raw(), 9);
    assert_eq!(t.get(&key(0).raw()), Some(9));
    assert_eq!(t.get(&key(r).raw()), None);
}

/// Every network of two gates (AND or XOR) over three inputs.
fn two_gate_nets() -> Vec<Net> {
    let mut out = Vec::new();
    for x1 in [false, true] {
        for a1 in lits_to(4) {
            for b1 in lits_to(4) {
                if a1 > b1 {
                    continue;
                }
                for x2 in [false, true] {
                    for a2 in lits_to(5) {
                        for b2 in lits_to(5) {
                            if a2 > b2 {
                                continue;
                            }
                            out.push(Net {
                                gates: vec![
                                    G {
                                        xor: x1,
                                        f: [a1, b1],
                                    },
                                    G {
                                        xor: x2,
                                        f: [a2, b2],
                                    },
                                ],
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

#[test]
fn two_level_folds_are_the_function_on_every_two_gate_network() {
    let mut fired = 0u32;
    for net in two_gate_nets() {
        let fan = |n: u32| net.fanins(n);
        let lits = net.lits();
        for &a in &lits {
            for &b in &lits {
                let f = fold_and_two_level(a, b, 0, &fan);
                assert!(
                    same(&net, f, |p| net.eval(a, p) & net.eval(b, p)),
                    "{a:?} {b:?}"
                );
                if f != fold_and(a, b, 0) {
                    fired += 1;
                }
            }
        }
    }
    assert!(fired > 1000, "the two-level rules fire: {fired}");
}

#[test]
fn a_two_level_rule_finds_what_the_one_level_fold_misses() {
    // g = x & y: (g & x) is g, (g & !x) is 0, (!g & x) is x & !y.
    let (x, y) = (lit(1, false), lit(2, false));
    let net = Net {
        gates: vec![G {
            xor: false,
            f: [x, y],
        }],
    };
    let g = lit(4, false);
    let fan = |n: u32| net.fanins(n);
    assert_eq!(fold_and_two_level(g, x, 0, &fan), Fold::Lit(g));
    assert_eq!(
        fold_and_two_level(g, x.not(), 0, &fan),
        Fold::Lit(LocalLit::FALSE)
    );
    match fold_and_two_level(g.not(), x, 0, &fan) {
        Fold::Gate { key, .. } => assert_eq!(key.fanins(), [x, y.not()]),
        Fold::Lit(l) => panic!("{l:?}"),
    }
    assert!(matches!(fold_and(g, x, 0), Fold::Gate { .. }));
}

#[test]
fn an_xor_shape_is_found_in_both_polarities_and_nothing_else() {
    let (x, y) = (lit(1, false), lit(2, false));
    let sorted = |a: LocalLit, b: LocalLit| if a <= b { [a, b] } else { [b, a] };
    // xor: !(x & y) & !(!x & !y); xnor: !(x & !y) & !(!x & y).
    for (p, q, xnor) in [
        ([x, y], [x.not(), y.not()], false),
        ([x, y.not()], [x.not(), y], true),
        ([x, y], [y.not(), x.not()], false),
    ] {
        let net = Net {
            gates: vec![
                G {
                    xor: false,
                    f: sorted(p[0], p[1]),
                },
                G {
                    xor: false,
                    f: sorted(q[0], q[1]),
                },
                G {
                    xor: false,
                    f: [lit(4, true), lit(5, true)],
                },
            ],
        };
        let fan = |n: u32| net.fanins(n);
        let s = xor_shape(net.gates[2].f, &fan).expect("shape");
        for pat in 0..8 {
            let top = net.eval(lit(6, false), pat);
            assert_eq!(top, net.eval(s.x, pat) ^ net.eval(s.y, pat), "{xnor}");
            assert_eq!(top, (net.eval(x, pat) ^ net.eval(y, pat)) ^ xnor);
        }
    }
    // Not shapes: operands that are not complementary pairs, a top edge that is not
    // complemented, an inner gate that is an XOR.
    let z = lit(3, false);
    let net = Net {
        gates: vec![
            G {
                xor: false,
                f: [x, y],
            },
            G {
                xor: false,
                f: sorted(x.not(), z.not()),
            },
        ],
    };
    let fan = |n: u32| net.fanins(n);
    assert!(xor_shape([lit(4, true), lit(5, true)], &fan).is_none());
    let net = Net {
        gates: vec![
            G {
                xor: false,
                f: [x, y],
            },
            G {
                xor: false,
                f: sorted(x.not(), y.not()),
            },
        ],
    };
    let fan = |n: u32| net.fanins(n);
    assert!(xor_shape([lit(4, false), lit(5, true)], &fan).is_none());
    let net = Net {
        gates: vec![
            G {
                xor: true,
                f: [x, y],
            },
            G {
                xor: false,
                f: sorted(x.not(), y.not()),
            },
        ],
    };
    let fan = |n: u32| net.fanins(n);
    assert!(xor_shape([lit(4, true), lit(5, true)], &fan).is_none());
}

#[test]
fn the_key_is_a_plain_value() {
    fn is<T: Copy + Eq + std::hash::Hash>() {}
    is::<StrashKey>();
}

#[test]
fn the_tag_is_part_of_an_xor_key_too() {
    let (x, y) = (lit(1, false), lit(2, false));
    let key = |tag| match fold_xor(x, y, tag) {
        Fold::Gate { key, .. } => key,
        Fold::Lit(_) => panic!(),
    };
    assert_ne!(key(0), key(3));
    assert_eq!(key(3).tag(), 3);
    let mut t = craft_bit::hash::HashTable::new();
    t.insert(key(0).raw(), 9);
    assert_eq!(t.get(&key(3).raw()), None);
}
