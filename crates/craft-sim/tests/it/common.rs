//! A scalar description of a graph, its reference evaluation and a seeded generator.

use craft_sim::{Builder, Edge, Graph, Id, Values};

/// How a graph is built: nodes added to a `Builder` (sorted by level inside), placed by level by
/// the caller, or ordered (one level, run in order).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Builder,
    Placed,
    Ordered,
}

/// The level of every node of `specs`: inputs and zeros are on level 0.
pub fn levels(specs: &[Spec]) -> Vec<usize> {
    let mut level: Vec<usize> = Vec::new();
    for s in specs {
        let fan: Vec<usize> = match s {
            Spec::Input | Spec::Zero => vec![],
            Spec::And(a, b) | Spec::Xor(a, b) => vec![a.0, b.0],
            Spec::Mux(a, b, c) => vec![a.0, b.0, c.0],
            Spec::Table(_, f) => f.iter().map(|x| x.0).collect(),
        };
        level.push(fan.iter().map(|&f| level[f] + 1).max().unwrap_or(0));
    }
    level
}

/// The graph and ids of `specs` in `mode`.
pub fn build_mode(specs: &[Spec], mode: Mode) -> (Graph, Vec<Id>) {
    if mode == Mode::Builder {
        return build(specs);
    }
    // The slot of every node: its position, or its position after a stable sort by level.
    let level = levels(specs);
    let depth = level.iter().max().map_or(0, |m| m + 1);
    let mut counts = vec![0u32; depth];
    for &l in &level {
        counts[l] += 1;
    }
    let mut next: Vec<usize> = Vec::new();
    let mut at = 0;
    for &c in &counts {
        next.push(at);
        at += c as usize;
    }
    let slot: Vec<usize> = if mode == Mode::Ordered {
        (0..specs.len()).collect()
    } else {
        level
            .iter()
            .map(|&l| {
                next[l] += 1;
                next[l] - 1
            })
            .collect()
    };
    let mut by_slot = vec![0usize; specs.len()];
    for (i, &s) in slot.iter().enumerate() {
        by_slot[s] = i;
    }
    let e = |f: &(usize, bool)| Edge::new(Id::of_slot(slot[f.0]), f.1);
    let spec = |s: usize| match &specs[by_slot[s]] {
        Spec::Input => craft_sim::Spec::Input,
        Spec::Zero => craft_sim::Spec::Zero,
        Spec::And(a, b) => craft_sim::Spec::And(e(a), e(b)),
        Spec::Xor(a, b) => craft_sim::Spec::Xor(e(a), e(b)),
        Spec::Mux(a, b, c) => craft_sim::Spec::Mux(e(a), e(b), e(c)),
        Spec::Table(tt, f) => {
            let f: Vec<Edge> = f.iter().map(e).collect();
            craft_sim::Spec::table(*tt, &f)
        }
    };
    let g = if mode == Mode::Ordered {
        Graph::ordered(specs.len(), spec).unwrap()
    } else {
        Graph::placed(&counts, spec).unwrap()
    };
    (g, slot.iter().map(|&s| Id::of_slot(s)).collect())
}

/// `SplitMix64`, the test generator: the same stream on every machine.
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// A node as the test sees it: fanins are `(node number, complemented)`.
#[derive(Clone, Debug)]
pub enum Spec {
    Input,
    Zero,
    And((usize, bool), (usize, bool)),
    Xor((usize, bool), (usize, bool)),
    Mux((usize, bool), (usize, bool), (usize, bool)),
    Table(u64, Vec<(usize, bool)>),
}

/// The graph, the ids and the slots of the nodes of `specs`.
pub fn build(specs: &[Spec]) -> (Graph, Vec<Id>) {
    let mut b = Builder::new();
    let mut ids: Vec<Id> = Vec::new();
    let e = |ids: &[Id], f: (usize, bool)| Edge::new(ids[f.0], f.1);
    for s in specs {
        let id = match s {
            Spec::Input => b.input(),
            Spec::Zero => b.zero(),
            Spec::And(x, y) => b.and(e(&ids, *x), e(&ids, *y)),
            Spec::Xor(x, y) => b.xor(e(&ids, *x), e(&ids, *y)),
            Spec::Mux(s, x, y) => b.mux(e(&ids, *s), e(&ids, *x), e(&ids, *y)),
            Spec::Table(tt, f) => {
                let f: Vec<Edge> = f.iter().map(|&x| e(&ids, x)).collect();
                b.table(*tt, &f)
            }
        }
        .unwrap();
        ids.push(id);
    }
    (b.build(), ids)
}

/// The value of every node in one lane, by direct evaluation.
pub fn lane(specs: &[Spec], inputs: &[bool]) -> Vec<bool> {
    let mut v: Vec<bool> = Vec::new();
    let mut next_input = 0;
    for s in specs {
        let g = |v: &[bool], f: &(usize, bool)| v[f.0] ^ f.1;
        let x = match s {
            Spec::Input => {
                next_input += 1;
                inputs[next_input - 1]
            }
            Spec::Zero => false,
            Spec::And(a, b) => g(&v, a) & g(&v, b),
            Spec::Xor(a, b) => g(&v, a) ^ g(&v, b),
            Spec::Mux(s, a, b) => {
                if g(&v, s) {
                    g(&v, a)
                } else {
                    g(&v, b)
                }
            }
            Spec::Table(tt, f) => {
                let m = f
                    .iter()
                    .enumerate()
                    .fold(0usize, |m, (i, x)| m | usize::from(g(&v, x)) << i);
                tt >> m & 1 == 1
            }
        };
        v.push(x);
    }
    v
}

pub fn inputs_of(specs: &[Spec]) -> usize {
    specs.iter().filter(|s| matches!(s, Spec::Input)).count()
}

/// Random words for each input, evaluated by the kernel.
pub fn run(specs: &[Spec], w: usize, seed: u64) -> (Graph, Vec<Id>, Values, Vec<Vec<u64>>) {
    run_mode(specs, w, seed, Mode::Builder)
}

/// [`run`] on a graph built in `mode`.
pub fn run_mode(
    specs: &[Spec],
    w: usize,
    seed: u64,
    mode: Mode,
) -> (Graph, Vec<Id>, Values, Vec<Vec<u64>>) {
    let (g, ids) = build_mode(specs, mode);
    let mut vals = Values::new(&g, w).unwrap();
    let mut rng = Rng(seed);
    let mut rows = Vec::new();
    for (i, s) in specs.iter().enumerate() {
        if matches!(s, Spec::Input) {
            let row: Vec<u64> = (0..w).map(|_| rng.next()).collect();
            vals.row_mut(g.slot(ids[i])).copy_from_slice(&row);
            rows.push(row);
        }
    }
    g.evaluate(&mut vals);
    (g, ids, vals, rows)
}

/// Checks every lane of every node against the direct evaluation.
pub fn check_lanes(specs: &[Spec], g: &Graph, ids: &[Id], vals: &Values, rows: &[Vec<u64>]) {
    let w = vals.words();
    for j in 0..w {
        for l in 0..64 {
            let ins: Vec<bool> = rows.iter().map(|r| r[j] >> l & 1 == 1).collect();
            let want = lane(specs, &ins);
            for (n, &x) in want.iter().enumerate() {
                let got = vals.row(g.slot(ids[n]))[j] >> l & 1 == 1;
                assert_eq!(got, x, "node {n} word {j} lane {l}: {:?}", specs[n]);
            }
        }
    }
}

/// A random levelled graph: `inputs` inputs, then `gates` gates over earlier nodes, favouring
/// recent ones so that the graph is deep. `tables` allows truth tables.
pub fn random_graph(rng: &mut Rng, inputs: usize, gates: usize, tables: bool) -> Vec<Spec> {
    let mut specs: Vec<Spec> = (0..inputs).map(|_| Spec::Input).collect();
    if rng.below(3) == 0 {
        specs.push(Spec::Zero);
    }
    for _ in 0..gates {
        let n = specs.len();
        let pick = |rng: &mut Rng| {
            let back = if rng.below(2) == 0 {
                rng.below(n.min(8))
            } else {
                rng.below(n)
            };
            (n - 1 - back, rng.below(2) == 0)
        };
        let s = match rng.below(if tables { 4 } else { 3 }) {
            0 => Spec::And(pick(rng), pick(rng)),
            1 => Spec::Xor(pick(rng), pick(rng)),
            2 => Spec::Mux(pick(rng), pick(rng), pick(rng)),
            _ => {
                let k = rng.below(7);
                let f: Vec<(usize, bool)> = (0..k).map(|_| pick(rng)).collect();
                Spec::Table(rng.next(), f)
            }
        };
        specs.push(s);
    }
    specs
}
