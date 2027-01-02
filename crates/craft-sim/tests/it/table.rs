//! Tables in a placed graph: the same values as a `Builder`, equal tables sharing a program,
//! and the refusals.

use craft_sim::{BuildError, Builder, Edge, Graph, Id, Spec, Values};

use crate::common::Rng;

/// A layered graph: `width` inputs, then `layers` levels of `width` tables of 0 to 6 inputs
/// drawn from the level before. Returns the table, the fanin slots and the level of each node.
struct Shape {
    width: usize,
    /// Per table node (in slot order after the inputs): the table and its fanins as (slot, inv).
    tables: Vec<(u64, Vec<(usize, bool)>)>,
    layers: usize,
}

fn shape(rng: &mut Rng, width: usize, layers: usize) -> Shape {
    let mut tables = Vec::new();
    for l in 0..layers {
        for _ in 0..width {
            let k = rng.below(7);
            // A small set of tables, so that programs are shared.
            let tt = (rng.below(5) as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ 0xdead_beef;
            let base = l * width;
            let fan = (0..k)
                .map(|_| (base + rng.below(width), rng.below(2) == 1))
                .collect();
            tables.push((tt, fan));
        }
    }
    Shape {
        width,
        tables,
        layers,
    }
}

fn placed(s: &Shape) -> Result<Graph, BuildError> {
    let counts: Vec<u32> = std::iter::repeat_n(s.width as u32, s.layers + 1).collect();
    let spec = |slot: usize| {
        if slot < s.width {
            return Spec::Input;
        }
        let (tt, fan) = &s.tables[slot - s.width];
        let edges: Vec<Edge> = fan
            .iter()
            .map(|&(f, inv)| Edge::new(Id::of_slot(f), inv))
            .collect();
        Spec::table(*tt, &edges)
    };
    Graph::placed(&counts, spec)
}

fn built(s: &Shape) -> (Graph, Vec<Id>) {
    let mut b = Builder::new();
    let mut ids: Vec<Id> = (0..s.width).map(|_| b.input().unwrap()).collect();
    for (tt, fan) in &s.tables {
        let edges: Vec<Edge> = fan.iter().map(|&(f, inv)| Edge::new(ids[f], inv)).collect();
        ids.push(b.table(*tt, &edges).unwrap());
    }
    (b.build(), ids)
}

fn values_of(g: &Graph, slots: impl Fn(usize) -> usize, n: usize, seed: u64) -> Vec<Vec<u64>> {
    let mut v = Values::new(g, 2).unwrap();
    let mut rng = Rng(seed);
    for i in 0..n {
        for w in v.row_mut(slots(i)) {
            *w = rng.next();
        }
    }
    g.evaluate(&mut v);
    (0..n).map(|i| v.row(slots(i)).to_vec()).collect()
}

fn same_values(width: usize, layers: usize, seed: u64) {
    let s = shape(&mut Rng(seed), width, layers);
    let p = placed(&s).unwrap();
    let (b, ids) = built(&s);
    let n = width * (layers + 1);
    // Inputs of both graphs hold the same words; the table rows are compared by node number.
    let mut vp = Values::new(&p, 2).unwrap();
    let mut vb = Values::new(&b, 2).unwrap();
    let mut rng = Rng(seed ^ 1);
    for i in 0..width {
        let row: Vec<u64> = vec![rng.next(), rng.next()];
        vp.row_mut(i).copy_from_slice(&row);
        vb.row_mut(b.slot(ids[i])).copy_from_slice(&row);
    }
    p.evaluate(&mut vp);
    b.evaluate(&mut vb);
    for i in 0..n {
        assert_eq!(
            vp.row(i),
            vb.row(b.slot(ids[i])),
            "node {i} of {width}x{layers}"
        );
    }
}

#[test]
fn a_placed_table_has_the_values_of_the_builder_table() {
    // Below and above the size where the fill runs in parallel (8 chunks of 4096 nodes).
    same_values(30, 4, 1);
    same_values(1000, 3, 2);
    same_values(5000, 8, 3);
}

#[test]
fn a_placed_graph_with_tables_is_the_same_at_one_and_eight_threads() {
    let s = shape(&mut Rng(9), 4000, 10);
    let a = craft_kernel::run_at(1, || values_of(&placed(&s).unwrap(), |i| i, 4000 * 11, 3));
    let b = craft_kernel::run_at(8, || values_of(&placed(&s).unwrap(), |i| i, 4000 * 11, 3));
    assert_eq!(a, b);
}

#[test]
fn equal_tables_share_one_program() {
    // 3000 tables over a handful of functions: the programs are one per distinct function.
    let s = shape(&mut Rng(4), 1000, 3);
    let g = placed(&s).unwrap();
    let mut keys: Vec<(u64, usize)> = s
        .tables
        .iter()
        .map(|(tt, f)| {
            let k = f.len();
            (
                if k == 6 {
                    *tt
                } else {
                    *tt & ((1u64 << (1 << k)) - 1)
                },
                k,
            )
        })
        .collect();
    keys.sort_unstable();
    keys.dedup();
    assert!(keys.len() < 40, "{}", keys.len());
    let (b, _) = built(&s);
    assert!(
        g.program_len() < b.program_len() / 20,
        "{} against {}",
        g.program_len(),
        b.program_len()
    );
}

#[test]
fn a_table_with_more_than_six_inputs_and_a_table_that_reads_its_own_level_are_refused() {
    let e = |s: usize| Edge::new(Id::of_slot(s), false);
    let seven = [e(0), e(0), e(0), e(0), e(0), e(0), e(0)];
    let r = Graph::placed(&[1, 1], |s| {
        if s == 0 {
            Spec::Input
        } else {
            Spec::table(0, &seven)
        }
    });
    assert_eq!(r.err(), Some(BuildError::TooManyInputs(7)));
    // A table in slot 1 that reads slot 1.
    let r = Graph::placed(&[1, 1], |s| {
        if s == 0 {
            Spec::Input
        } else {
            Spec::table(0b10, &[e(1)])
        }
    });
    assert_eq!(r.err(), Some(BuildError::NotBefore(1)));
}

#[test]
fn a_table_of_no_inputs_is_a_constant() {
    let g = Graph::placed(&[1, 2], |s| match s {
        0 => Spec::Input,
        1 => Spec::table(1, &[]),
        _ => Spec::table(0, &[]),
    })
    .unwrap();
    let mut v = Values::new(&g, 1).unwrap();
    g.evaluate(&mut v);
    assert_eq!((v.row(1)[0], v.row(2)[0]), (u64::MAX, 0));
}
