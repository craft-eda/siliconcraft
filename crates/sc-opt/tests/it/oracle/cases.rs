//! Group 2: nets whose best result is known by construction.
//!
//! - `nobuf-*`: a strong driver, short wires and sinks with slack. No buffer is the best tree
//!   (the search confirms it), so the engine adds nothing. Mutation: the driver is `buf_1`
//!   (`NOBUF_DRIVER` to 0); the fixture check that no buffer is best then fails.
//! - `needless-*`: the old tree has a buffer in front of all the sinks of the same net. The
//!   best tree has none. Mutation: `kept` returns the old tree whatever the plan picks.
//! - `upsize-q`: a weak driver on a compact net with many sinks: the driver of size 8 with no
//!   buffer beats every tree of at most one buffer behind the weak driver. The best is the
//!   search over the driver sizes and the trees of at most one buffer. The planner does not
//!   size the driver. Mutation: the weak driver is `buf_4` (`WEAK_DRIVER` to 2); the fixture
//!   check that the upsize wins then fails.
//! - `rebuild-*`: an old tree with a buffer at every slot, on a slack-rich net. The best is the
//!   least width (then the fewest buffers on a path) among the trees at the floor of the keep
//!   rule. Mutation: `OLD_BUFFER` to 0 (the smallest buffer), which changes the planner's figures.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "test code"
)]

use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::tree::{Load, StageTree, evaluate};
use sc_buffer::vg::{Extra, Source, Vg};
use sc_opt::rebuffer::Pick;

use super::limits::{Dir, grade};
use super::model::{
    ENTRY, Net, Rng, SLEW_PS, Sky, best_of, driver, exhaust, knobs, random_net, slots, tree_of,
};
use super::nets::{DRIVER_CELL, build_with, dp_tree, par_map, plan_stage_tree, plan_with_old};
use super::nets::{shape_of, solution_tree};

const NOBUF_DRIVER: usize = 3;
const WEAK_DRIVER: usize = 0;
const PLANT: usize = 1;
const OLD_BUFFER: usize = 3;
const CONSTRUCTION: &str = "construction, confirmed by exhaustive search";

/// A compact net: `n` sinks in a `box_um` um box, required times in `[q_lo, q_hi)`.
fn compact(seed: u64, n: usize, box_um: u64, q: (f64, f64), step: i64, pick: &[usize]) -> Net {
    let mut r = Rng(seed);
    let mut terms = random_net(&mut r, n);
    for t in &mut terms {
        t.at = Point {
            x: r.below(box_um * 1000) as i32,
            y: r.below(box_um * 1000) as i32,
        };
        t.q_ps = r.range(q.0, q.1);
    }
    let shape = shape_of(&Net {
        terms: terms.clone(),
        step,
        pick: pick.to_vec(),
        slots: 0,
    });
    let slots = slots(&shape, step).len();
    Net {
        terms,
        step,
        pick: pick.to_vec(),
        slots,
    }
}

fn depth(t: &StageTree, sinks: &[sc_buffer::tree::TreeSink]) -> u32 {
    sinks
        .iter()
        .map(|s| match s.load {
            Load::Leaf { .. } => 0,
            Load::Buf(j) => 1 + depth(t, &t.bufs[j as usize].sinks),
        })
        .max()
        .unwrap_or(0)
}

fn tree_depth(t: &StageTree) -> u32 {
    depth(t, &t.root.sinks)
}

/// The tree a plan keeps: the old one, or the one its buffer plan builds.
fn kept(
    p: &sc_opt::rebuffer::NetPlan,
    net: &Net,
    bufs: &[sc_buffer::BufferCell],
    drv: usize,
    old: &StageTree,
) -> StageTree {
    match p.pick {
        Pick::Old => old.clone(),
        Pick::Best | Pick::Rec | Pick::Cheapest => plan_stage_tree(
            net,
            &p.build,
            p.root_net,
            &|pin| pin.raw() as usize,
            bufs,
            LibCellId::new(drv as u32),
        ),
    }
}

fn nobuf_nets() -> Vec<Net> {
    (0..3)
        .map(|i| compact(0x20 + i, 4, 20, (150.0, 200.0), 100_000, &[0, 1, 2]))
        .collect()
}

/// The unbuffered tree is the best of the grid (by search) and has no buffer.
fn assert_unbuffered_best(m: &Sky, net: &Net, drv: usize) {
    let bufs = m.buffers(&net.pick);
    let shape = shape_of(net);
    let sl = slots(&shape, net.step);
    let d = LibCellId::new(drv as u32);
    let none = vec![0; sl.len()];
    let q0 = evaluate(m, &tree_of(&shape, &net.terms, &bufs, &sl, &none, d))
        .unwrap()
        .q_root;
    let best = best_of(m, &shape, &net.terms, &bufs, &sl, d);
    assert!(
        (best.q - q0).abs() < 1e-9 && best.sites_at_q == 0,
        "{best:?} {q0}"
    );
    // The endpoints are timed: every sink carries a finite required time.
    assert!(net.terms.iter().all(|t| t.q_ps.is_finite()));
}

#[test]
fn a_strong_driver_on_a_short_net_gets_no_buffer() {
    let m = Sky::new();
    let nets = nobuf_nets();
    let got = par_map(&nets, &|net: &Net| {
        assert_unbuffered_best(&m, net, NOBUF_DRIVER);
        let bufs = m.buffers(&net.pick);
        let k = knobs(net.step);
        let shape = shape_of(net);
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: Some(SLEW_PS),
        };
        let sol = vg
            .solve(
                Source::Driver(driver(NOBUF_DRIVER)),
                &shape,
                &net.terms,
                &Extra::default(),
            )
            .unwrap()
            .sol
            .unwrap();
        let dp = solution_tree(&sol, &net.terms, &bufs, LibCellId::new(NOBUF_DRIVER as u32))
            .bufs
            .len();
        let p = plan_with_old(&m, net, &bufs, NOBUF_DRIVER, None, 0.0);
        let plan = kept(
            &p,
            net,
            &bufs,
            NOBUF_DRIVER,
            &StageTree {
                root: sc_buffer::tree::RootStage {
                    cell: LibCellId::new(0),
                    out_pin: 0,
                    driver: 0,
                    port: None,
                    at: ENTRY,
                    sinks: Vec::new(),
                },
                bufs: Vec::new(),
            },
        );
        // An unchanged net keeps the old tree, which has no buffer.
        let plan = if p.pick == Pick::Old {
            0
        } else {
            plan.bufs.len()
        };
        let (_, build) = build_with(&m, net, &bufs, NOBUF_DRIVER);
        (dp, plan, build)
    });
    let sum = |f: fn(&(usize, usize, usize)) -> usize| got.iter().map(f).sum::<usize>() as f64;
    for (name, v) in [
        ("nobuf-dp-buffers", sum(|g| g.0)),
        ("nobuf-plan-buffers", sum(|g| g.1)),
        ("nobuf-build-buffers", sum(|g| g.2)),
    ] {
        grade(name, v, 0.0, CONSTRUCTION, Dir::Lower);
    }
}

#[test]
fn a_needless_buffer_is_taken_out() {
    let m = Sky::new();
    let nets = nobuf_nets();
    let got = par_map(&nets, &|net: &Net| {
        let bufs = m.buffers(&net.pick);
        let shape = shape_of(net);
        let sl = slots(&shape, net.step);
        // The planted buffer sits at the root node, in front of every sink.
        let mut assign = vec![0; sl.len()];
        let root = sl.iter().position(|s| s.node == 0 && s.on_node).unwrap();
        assign[root] = PLANT + 1;
        let d = LibCellId::new(NOBUF_DRIVER as u32);
        let old = tree_of(&shape, &net.terms, &bufs, &sl, &assign, d);
        assert_eq!(old.bufs.len(), 1);
        let p = plan_with_old(&m, net, &bufs, NOBUF_DRIVER, Some(old.clone()), 0.0);
        kept(&p, net, &bufs, NOBUF_DRIVER, &old).bufs.len()
    });
    grade(
        "needless-plan-buffers",
        got.iter().sum::<usize>() as f64,
        0.0,
        CONSTRUCTION,
        Dir::Lower,
    );
}

#[test]
fn a_driver_upsize_beats_every_one_buffer_tree() {
    let m = Sky::new();
    let nets: Vec<Net> = (0..3)
        .map(|i| compact(0x30 + i, 8, 30, (100.0, 150.0), 100_000, &[0, 1, 2]))
        .collect();
    let got = par_map(&nets, &|net: &Net| {
        let bufs = m.buffers(&net.pick);
        let shape = shape_of(net);
        let sl = slots(&shape, net.step);
        // The best over the driver sizes of the trees of at most one buffer, and with the weak
        // driver alone.
        let mut best_any = f64::NEG_INFINITY;
        let mut best_weak = f64::NEG_INFINITY;
        for drv in WEAK_DRIVER..4 {
            exhaust(
                &m,
                &shape,
                &net.terms,
                &bufs,
                &sl,
                LibCellId::new(drv as u32),
                |e, t| {
                    if t.bufs.len() <= 1 {
                        best_any = best_any.max(e.q_root);
                        if drv == WEAK_DRIVER {
                            best_weak = best_weak.max(e.q_root);
                        }
                    }
                },
            );
        }
        // The fixture: the upsize wins over any one-buffer tree of the weak driver.
        assert!(best_any > best_weak + 1.0, "{best_any} {best_weak}");
        let p = plan_with_old(&m, net, &bufs, WEAK_DRIVER, None, 0.0);
        (p.best.unwrap().q_root, best_any)
    });
    grade(
        "upsize-q",
        got.iter().map(|g| g.0).sum(),
        got.iter().map(|g| g.1).sum(),
        "exhaustive search over the driver sizes and the trees of at most one buffer",
        Dir::Higher,
    );
}

#[test]
fn a_tree_that_is_too_big_is_rebuilt_smaller() {
    let m = Sky::new();
    let nets: Vec<Net> = (0..3)
        .map(|i| compact(0x40 + i, 5, 150, (300.0, 500.0), 100_000, &[0, 1, 2]))
        .collect();
    let got = par_map(&nets, &|net: &Net| {
        let bufs = m.buffers(&net.pick);
        let shape = shape_of(net);
        let sl = slots(&shape, net.step);
        let d = LibCellId::new(DRIVER_CELL as u32);
        let all = vec![OLD_BUFFER; sl.len()];
        let old = tree_of(&shape, &net.terms, &bufs, &sl, &all, d);
        let p = plan_with_old(&m, net, &bufs, DRIVER_CELL, Some(old.clone()), 400.0);
        let old_q = evaluate(&m, &old).unwrap().q_root;
        let floor = p.best.unwrap().q_root.max(old_q) - p.relax;
        // The least width, then the fewest buffers on a path, among the trees at the floor.
        let mut want: Option<(u64, u32)> = None;
        exhaust(&m, &shape, &net.terms, &bufs, &sl, d, |e, t| {
            if e.q_root >= floor {
                let key = (e.area_sites, tree_depth(t));
                if want.is_none_or(|w| key < w) {
                    want = Some(key);
                }
            }
        });
        let want = want.unwrap();
        let k = kept(&p, net, &bufs, DRIVER_CELL, &old);
        let e = evaluate(&m, &k).unwrap();
        ((e.area_sites, tree_depth(&k)), want, old.bufs.len())
    });
    let src =
        "exhaustive search of the grid, least width then fewest buffers on a path at the floor";
    grade(
        "rebuild-sites",
        got.iter().map(|g| g.0.0 as f64).sum(),
        got.iter().map(|g| g.1.0 as f64).sum(),
        src,
        Dir::Lower,
    );
    grade(
        "rebuild-path-buffers",
        got.iter().map(|g| f64::from(g.0.1)).sum(),
        got.iter().map(|g| f64::from(g.1.1)).sum(),
        src,
        Dir::Lower,
    );
    // The old tree is the worst case the planner starts from.
    assert!(got.iter().all(|g| g.2 >= 2));
    let _ = dp_tree;
}
