//! Group 1: single nets of 2 to 12 sinks from a fixed seed, on the sky130 buffers.
//!
//! The best known is the exhaustive search of `model::best_of`: every assignment of the buffers
//! to every slot of the grid of the dynamic program, each tree judged by `tree::evaluate`. That
//! is the unpruned van Ginneken search on the same grid (the full solution lists, no prune), and
//! on the nets with a handful of slots it is the brute force over all trees. Each case records
//! the sum over the nets of one sink count of the required time at the driver input, today and
//! best, in `bench/reference/opt-oracle.toml`.
//!
//! Mutations (each fails the row of its case):
//! - `dp_*`: drop the last buffer from the list given to `Vg` in `dp_tree`.
//! - `recover_*`: lower the floor of the program by 20 ps (`FLOOR_BELOW_BEST_PS` to 30).
//! - `plan_*`: give `plan_net_with` the buffer list `bufs[..len - 1]`.
//! - `build_*`: set `knobs.vg = false` in `build_tree`.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeSink, evaluate};
use sc_buffer::vg::{Extra, Node, Recover, Shape, Solution, Source, Vg};
use sc_buffer::{BufferCell, Src, Term};
use sc_core::id::{LibCellId, PinId};
use sc_opt::rebuffer::{Case, RECOVER_SKIP_WORK, Strip, plan_net_with};
use sc_opt::remove::{Guard, routed_nets};
use sc_opt::{Hier, NetInput, NetRef, SegInput, build_net};
use sc_steiner::Lut;

use super::limits::{Dir, grade};
use super::model::{
    ENTRY, Net, SLEW_PS, Sky, best_of, bench_nets, driver, knobs, least_sites_at, slots,
};
use crate::common::{World, flat, inst};

/// The driver of every net: `buf_2`.
pub const DRIVER_CELL: usize = 1;
/// The floor of the recovery cases below the best required time, in ps.
const FLOOR_BELOW_BEST_PS: f64 = 10.0;
const SEED: u64 = 0x0A11_CE5E;
const SIZES: [usize; 11] = [2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
const SOURCE: &str = "exhaustive search of the grid, judged by tree::evaluate";

/// `f` over `items`, at 1 thread and at 4 threads; the results must be the same.
pub fn par_map<T: Sync, R: Send + PartialEq + std::fmt::Debug>(
    items: &[T],
    f: &(impl Fn(&T) -> R + Sync),
) -> Vec<R> {
    let one: Vec<R> = items.iter().map(f).collect();
    let threads = 4;
    let mut slots: Vec<Option<R>> = items.iter().map(|_| None).collect();
    std::thread::scope(|s| {
        let hs: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    (t..items.len())
                        .step_by(threads)
                        .map(|i| (i, f(&items[i])))
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in hs {
            for (i, r) in h.join().unwrap() {
                slots[i] = Some(r);
            }
        }
    });
    let many: Vec<R> = slots.into_iter().map(Option::unwrap).collect();
    assert_eq!(one, many, "1 thread and 4 threads differ");
    one
}

/// The tree of stages of a solution of the program.
pub fn solution_tree(sol: &Solution, terms: &[Term], bufs: &[BufferCell], drv: LibCellId) -> StageTree {
    let mut root_sinks = Vec::new();
    let mut stages: Vec<BufStage> = Vec::new();
    let mut stack: Vec<(u32, Option<usize>)> = vec![(sol.root, None)];
    while let Some((n, dest)) = stack.pop() {
        let sink = match sol.arena[n as usize] {
            Node::Leaf(i) => {
                let t = &terms[i as usize];
                TreeSink {
                    at: t.at,
                    cap_ff: t.cap_ff,
                    load: Load::Leaf { q_ps: t.q_ps },
                }
            }
            Node::Join(a, b) => {
                stack.push((b, dest));
                stack.push((a, dest));
                continue;
            }
            Node::Buf { at, buf, child, .. } => {
                let c = &bufs[buf as usize];
                let j = stages.len();
                stages.push(BufStage {
                    cell: c.cell,
                    out_at: c.out_at(at),
                    sites: c.width_sites,
                    sinks: Vec::new(),
                });
                stack.push((child, Some(j)));
                TreeSink {
                    at: c.in_at(at),
                    cap_ff: c.in_cap_ff,
                    load: Load::Buf(j as u32),
                }
            }
        };
        match dest {
            None => root_sinks.push(sink),
            Some(d) => stages[d].sinks.push(sink),
        }
    }
    StageTree {
        root: RootStage {
            cell: drv,
            out_pin: 0,
            driver: 0,
            port: None,
            at: ENTRY,
            sinks: root_sinks,
        },
        bufs: stages,
    }
}

/// What one net gives: the oracle and today's code.
#[derive(Debug, PartialEq)]
struct Got {
    n: usize,
    today: f64,
    best: f64,
    miss: bool,
}

pub fn shape_of(net: &Net) -> Shape {
    Shape::new(ENTRY, &net.terms, &knobs(net.step), Lut::load().unwrap())
}

pub fn dp_tree(m: &Sky, net: &Net) -> f64 {
    let bufs = m.buffers(&net.pick);
    let k = knobs(net.step);
    let shape = shape_of(net);
    let vg = Vg {
        model: m,
        buffers: &bufs,
        knobs: &k,
        prune_by_cost: true,
        in_slew_ps: Some(SLEW_PS),
    };
    let sol = vg
        .solve(
            Source::Driver(driver(DRIVER_CELL)),
            &shape,
            &net.terms,
            &Extra::default(),
        )
        .unwrap()
        .sol
        .unwrap();
    let t = solution_tree(&sol, &net.terms, &bufs, LibCellId::new(DRIVER_CELL as u32));
    evaluate(m, &t).unwrap().q_root
}

fn best_q(m: &Sky, net: &Net) -> f64 {
    let bufs = m.buffers(&net.pick);
    let shape = shape_of(net);
    let sl = slots(&shape, net.step);
    best_of(
        m,
        &shape,
        &net.terms,
        &bufs,
        &sl,
        LibCellId::new(DRIVER_CELL as u32),
    )
    .q
}

fn grade_groups(prefix: &str, got: &[Got], source: &str, dir: Dir) {
    let mut g: BTreeMap<usize, (f64, f64)> = BTreeMap::new();
    for r in got {
        let e = g.entry(r.n).or_default();
        e.0 += r.today;
        e.1 += r.best;
    }
    for (n, (today, best)) in g {
        grade(
            &format!("{prefix}-{n:02}-sinks"),
            today,
            best,
            source,
            dir,
        );
    }
}

fn nets() -> Vec<Net> {
    let n = bench_nets(SEED, &SIZES, 2);
    // The fixture must exercise buffering: some net has slots to choose from.
    assert!(n.iter().all(|x| x.slots >= 2));
    // Every sink carries a required time (the endpoints of the net are timed).
    assert!(n.iter().all(|x| x.terms.iter().all(|t| t.q_ps.is_finite())));
    n
}

#[test]
fn the_program_on_random_nets_against_the_exhaustive_best() {
    let m = Sky::new();
    let nets = nets();
    let got = par_map(&nets, &|net: &Net| Got {
        n: net.terms.len(),
        today: dp_tree(&m, net),
        best: best_q(&m, net),
        miss: false,
    });
    grade_groups("dp", &got, SOURCE, Dir::Higher);
}

/// The recover mode: the least width whose required time is at least the floor.
#[test]
fn recover_on_random_nets_against_the_least_width() {
    let m = Sky::new();
    let nets = nets();
    let got = par_map(&nets, &|net: &Net| {
        let bufs = m.buffers(&net.pick);
        let k = knobs(net.step);
        let shape = shape_of(net);
        let sl = slots(&shape, net.step);
        let drv = LibCellId::new(DRIVER_CELL as u32);
        let best = best_of(&m, &shape, &net.terms, &bufs, &sl, drv);
        let floor = best.q - FLOOR_BELOW_BEST_PS;
        let want = least_sites_at(&m, &shape, &net.terms, &bufs, &sl, drv, floor).unwrap();
        let vg = Vg {
            model: &m,
            buffers: &bufs,
            knobs: &k,
            prune_by_cost: true,
            in_slew_ps: Some(SLEW_PS),
        };
        let sol = vg
            .solve_recover(
                Source::Driver(driver(DRIVER_CELL)),
                &shape,
                &net.terms,
                &Extra::default(),
                &Recover {
                    floor,
                    r_min: None,
                    quadratic: false,
                    work_cap: None,
                    q_res_ps: 0.0,
                    c_res_ff: 0.0,
                    max_sites: None,
                    product_join: false,
                    drv_min_ps: 0.0,
                },
            )
            .unwrap()
            .sol
            .unwrap();
        // Width is a count; the evaluated tree must meet the floor too.
        let e = evaluate(&m, &solution_tree(&sol, &net.terms, &bufs, drv)).unwrap();
        // The program meets the floor in its own model; the evaluation may differ by a little.
        // A tree that misses the floor by `evaluate` is counted in its own row.
        let miss = e.q_root < floor - 1e-6;
        Got {
            n: net.terms.len(),
            // A tree that misses the floor earns no credit: it counts as the best width.
            today: if miss { want } else { e.area_sites } as f64,
            best: want as f64,
            miss,
        }
    });
    let misses = got.iter().filter(|g| g.miss).count();
    grade(
        "recover-floor-misses",
        misses as f64,
        0.0,
        "construction: the tree meets its floor",
        Dir::Lower,
    );
    grade_groups(
        "recover",
        &got,
        "exhaustive search of the grid, least width at the floor",
        Dir::Lower,
    );
}

/// The planner of `opt.rebuffer` on a net with the old tree `old` (`None`: no buffer), the
/// driver cell `drv`, the slack of the old tree `slack_old` and the buffers `bufs`.
pub fn plan_with_old(
    m: &Sky,
    net: &Net,
    bufs: &[BufferCell],
    drv: usize,
    old: Option<StageTree>,
    slack_old: f64,
) -> sc_opt::rebuffer::NetPlan {
    let leaves: Vec<Term> = net
        .terms
        .iter()
        .enumerate()
        .map(|(i, t)| Term {
            src: Src::Pin(PinId::new(i as u32)),
            ..t.clone()
        })
        .collect();
    let root = RootStage {
        cell: LibCellId::new(drv as u32),
        out_pin: 0,
        driver: 0,
        port: None,
        at: ENTRY,
        sinks: leaves
            .iter()
            .map(|t| TreeSink {
                at: t.at,
                cap_ff: t.cap_ff,
                load: Load::Leaf { q_ps: t.q_ps },
            })
            .collect(),
    };
    let f = flat();
    let snap = f.w.db.snapshot();
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let routed: BTreeSet<_> = routed_nets(&snap.design);
    let guard = Guard::default();
    let c = Case {
        root_net: f.a,
        root_pin: PinId::new(0),
        module: f.top,
        tree_insts: Vec::new(),
        leaves,
        entry: ENTRY,
        source: Source::Driver(driver(drv)),
        root: RootStage {
            sinks: Vec::new(),
            ..root.clone()
        },
        old: old.unwrap_or(StageTree {
            root,
            bufs: Vec::new(),
        }),
        slack_old,
        buffers: bufs,
        knobs: knobs(net.step),
        model: m,
        in_slew_ps: Some(SLEW_PS),
        recover_margin_ps: 0.0,
        isolate: true,
    };
    plan_net_with(
        &c,
        &Strip {
            hier: &hier,
            routed: &routed,
            guard: &guard,
        },
        RECOVER_SKIP_WORK,
    )
    .unwrap()
}

/// The timing tree of the planner on an unbuffered net.
fn plan_best(m: &Sky, net: &Net) -> f64 {
    let bufs = m.buffers(&net.pick);
    plan_with_old(m, net, &bufs, DRIVER_CELL, None, 0.0)
        .best
        .unwrap()
        .q_root
}

#[test]
fn the_rebuffer_planner_on_random_nets_against_the_exhaustive_best() {
    let m = Sky::new();
    let nets = nets();
    let got = par_map(&nets, &|net: &Net| Got {
        n: net.terms.len(),
        today: plan_best(&m, net),
        best: best_q(&m, net),
        miss: false,
    });
    grade_groups("plan", &got, SOURCE, Dir::Higher);
}

/// The tree builder with the program as its builder, on a design of one driver and `n` sinks:
/// the required time of the tree it plans, by `evaluate`.
fn build_tree(m: &Sky, net: &Net) -> f64 {
    build_with(m, net, &m.buffers(&net.pick), DRIVER_CELL).0
}

/// The tree builder on `net` with `bufs` and the driver cell `drv`: the required time of its tree
/// and the number of buffers it planned.
pub fn build_with(m: &Sky, net: &Net, bufs: &[BufferCell], drv: usize) -> (f64, usize) {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let i0 = t.add_net("in", top).unwrap();
    let a = t.add_net("a", top).unwrap();
    inst(&w.libs, &mut t, top, "g0", "INV1", &[("A", i0), ("Y", a)]);
    for i in 0..net.terms.len() {
        inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]);
    }
    let _ = t.commit("net");
    let snap = w.db.snapshot();
    let hier = Hier::new(&snap.design, &w.libs).unwrap();
    let segs = hier.segments(a).unwrap();
    assert_eq!(segs.segs.len(), 1);
    let seg = &segs.segs[0];
    // Sink `i` of the segment is the terminal `i` (the segment lists the pins in pin order).
    let input = NetInput {
        net_name: "a".into(),
        segs: &segs,
        segments: vec![SegInput {
            module_name: "top".into(),
            sinks: net.terms.clone(),
            port_loads: Vec::new(),
            port_at: Vec::new(),
            entry_at: ENTRY,
            parent_inst: None,
            port_out: Vec::new(),
        }],
        driver: Some(driver(drv)),
        buffers: bufs.to_vec(),
        model: m,
        knobs: knobs(net.step),
        root_stage: false,
    };
    let b = build_net(&input).unwrap();
    // Rebuild the tree of stages from the plan.
    let index_of: BTreeMap<PinId, usize> =
        seg.sinks.iter().enumerate().map(|(i, p)| (*p, i)).collect();
    let tree = plan_stage_tree(
        net,
        &b.plan,
        a,
        &|p| index_of[&p],
        bufs,
        LibCellId::new(drv as u32),
    );
    (evaluate(m, &tree).unwrap().q_root, b.plan.buffers.len())
}

/// The tree of stages a plan makes of the net: the pins that no move names stay on `root`.
pub fn plan_stage_tree(
    net: &Net,
    plan: &sc_opt::BufferPlan,
    root: sc_core::id::NetId,
    index_of: &dyn Fn(PinId) -> usize,
    bufs: &[BufferCell],
    drv: LibCellId,
) -> StageTree {
    let mut net_of: Vec<NetRef> = vec![NetRef::Existing(root); net.terms.len()];
    for mv in &plan.moves {
        net_of[index_of(mv.pin)] = mv.to;
    }
    let mut stages: Vec<BufStage> = Vec::new();
    let sinks = items(NetRef::Existing(root), net, plan, &net_of, bufs, &mut stages);
    StageTree {
        root: RootStage {
            cell: drv,
            out_pin: 0,
            driver: 0,
            port: None,
            at: ENTRY,
            sinks,
        },
        bufs: stages,
    }
}

fn items(
    n: NetRef,
    net: &Net,
    plan: &sc_opt::BufferPlan,
    net_of: &[NetRef],
    bufs: &[BufferCell],
    stages: &mut Vec<BufStage>,
) -> Vec<TreeSink> {
    let mut out = Vec::new();
    for (i, t) in net.terms.iter().enumerate() {
        if net_of[i] == n {
            out.push(TreeSink {
                at: t.at,
                cap_ff: t.cap_ff,
                load: Load::Leaf { q_ps: t.q_ps },
            });
        }
    }
    for b in plan.buffers.iter().filter(|b| b.input == n) {
        let cell = bufs.iter().find(|c| c.cell == b.cell).unwrap();
        let j = stages.len();
        stages.push(BufStage {
            cell: b.cell,
            out_at: b.at,
            sites: cell.width_sites,
            sinks: Vec::new(),
        });
        let below = items(b.output, net, plan, net_of, bufs, stages);
        stages[j].sinks = below;
        out.push(TreeSink {
            at: b.at,
            cap_ff: cell.in_cap_ff,
            load: Load::Buf(j as u32),
        });
    }
    out
}

#[test]
fn the_tree_builder_on_random_nets_against_the_exhaustive_best() {
    let m = Sky::new();
    let nets = nets();
    let got = par_map(&nets, &|net: &Net| Got {
        n: net.terms.len(),
        today: build_tree(&m, net),
        best: best_q(&m, net),
        miss: false,
    });
    grade_groups("build", &got, SOURCE, Dir::Higher);
}
