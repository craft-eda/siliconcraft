//! The maze search: hand cases, least cost against an independent Dijkstra, and the lengths
//! of a route in wires and vias.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use sc_route::connection::split;
use sc_route::cost::{CostModel, LogisticCost, NthuCost, UNIT};
use sc_route::grid::{DemandMap, RouteGrid};
use sc_route::maze::{GVia, MazeBox, MazeUnits, MazeWork, route_net, route_net_kept, wire_lengths};
use sc_route::pattern::{DpCtx, GridRun, LengthWork, NetLengths};

use crate::common::grid;

fn run(layer: u8, line: u16, lo: u16, hi: u16) -> GridRun {
    GridRun {
        layer,
        line,
        lo,
        hi,
    }
}

fn via(layer: u8, x: u16, y: u16) -> GVia {
    GVia { layer, x, y }
}

/// The context of a maze search on `g` with `cost`, `demand` and `history`.
fn ctx<'a>(
    g: &'a RouteGrid,
    cost: &'a NthuCost,
    demand: &'a DemandMap,
    history: &'a [u32],
) -> DpCtx<'a> {
    DpCtx {
        grid: g,
        cost,
        demand: Some(demand),
        history: Some(history),
        pin_layer: -1,
        own: None,
        z: false,
    }
}

/// No congestion term, a via worth 20 DBU, the first iteration.
fn flat() -> NthuCost {
    NthuCost::new(&LogisticCost::new(0.0, 1.0, 20), 1)
}

fn maze(
    g: &RouteGrid,
    cost: &NthuCost,
    history: &[u32],
    pins: &[(u16, u16)],
    margin: u16,
) -> (Vec<GridRun>, Vec<GVia>) {
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let c = ctx(g, cost, &demand, history);
    let units = MazeUnits::new(g, cost);
    let bx = MazeBox::around(pins, margin, g);
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    route_net(
        &c,
        &units,
        (bx, u16::MAX),
        pins,
        &mut MazeWork::default(),
        &mut runs,
        &mut vias,
    );
    (runs, vias)
}

fn lengths(g: &RouteGrid, runs: &[GridRun], vias: &[GVia], pins: &[(u16, u16)]) -> NetLengths {
    let mut out = NetLengths::default();
    wire_lengths(
        g,
        runs,
        vias,
        pins,
        -1,
        &mut out,
        &mut LengthWork::default(),
    );
    out
}

#[test]
fn the_units_make_an_empty_step_cost_about_sixteen() {
    let g = grid(5, 1, 2, &[]);
    let u = MazeUnits::new(&g, &LogisticCost::new(0.0, 1.0, 20));
    // 100 DBU between centres at 256 per DBU: 25600, shifted by 10 bits: 25.
    assert_eq!(u.shift(), 10);
    // 20 DBU of via: 5120 >> 10 = 5.
    assert_eq!(u.via(), 5);
    assert!(u.ring().is_power_of_two());
}

#[test]
fn the_units_follow_the_least_multiplier_of_the_model() {
    let g = grid(5, 1, 2, &[]);
    // At the first iteration the base cost is 0.98915, 64 825 of 65 536: 100 DBU between
    // centres cost 6 482 500, shifted by 18 bits: 24. The via is 20 DBU at the base cost
    // (eq. (15)): 1 296 500 >> 18 = 4.
    let cost = flat();
    assert_eq!(cost.min_unit(), 64_825);
    let u = MazeUnits::new(&g, &cost);
    assert_eq!(u.shift(), 18);
    assert_eq!(u.via(), 4);
    // Late, the base cost is one fixed point step: 100 DBU cost 100, shifted by 2 bits, and the via
    // is 20.
    let late = NthuCost::new(&LogisticCost::new(0.0, 1.0, 20), 1000);
    let u = MazeUnits::new(&g, &late);
    assert_eq!((u.shift(), u.via()), (2, 5));
}

#[test]
fn a_two_pin_net_in_one_row_takes_the_lowest_horizontal_layer() {
    let g = grid(5, 1, 2, &[]);
    let h = vec![0; 2 * 5];
    let pins = [(0, 0), (4, 0)];
    let (runs, vias) = maze(&g, &flat(), &h, &pins, 0);
    assert_eq!(runs, vec![run(0, 0, 0, 4)]);
    assert_eq!(vias, vec![]);
    let l = lengths(&g, &runs, &vias, &pins);
    assert_eq!(l.grid, vec![400, 0]);
    assert_eq!(l.length, vec![400, 0]);
    // One via from the pin layer at each end.
    assert_eq!((l.vias, l.runs), (2, 1));
    // Both pin stacks end on layer 0.
    assert_eq!(l.via_layers, vec![2, 0]);
}

#[test]
fn history_moves_the_route_to_an_upper_layer() {
    // Three layers, horizontal, vertical, horizontal. The two edges of the row on layer 0 (held
    // by GCells (1, 0) and (2, 0)) hold wire up to 0.6 of their capacity (so the next wire makes
    // the ratio 0.6), and at the thirtieth iteration have been overflowed 20 times. With the
    // history layer 0 costs about 12 per step against 1.35 without it. Layer 2 costs a stack of
    // 3 at each end (15 each) and 2 steps of 25: 80; layer 0 without the history 2 steps of 25
    // at 1.35.
    let g = grid(3, 2, 3, &[]);
    let nt = g.tiles().len();
    let cost = NthuCost::new(&LogisticCost::new(0.0, 1.0, 20), 30);
    let demand = DemandMap::new(3, nt);
    for x in [1, 2] {
        let t = g.tiles().index(x, 0);
        let tile = u32::try_from(t).unwrap();
        let (c, along) = (g.cap().tracks(0, tile), g.cap().along(0, tile));
        let used = (i64::from(c) * 6 / 10 - 256).max(0);
        demand.add(0, t, used * along / 256);
    }
    let pins = [(0, 0), (2, 0)];
    let route = |h: &[u32]| {
        let c = ctx(&g, &cost, &demand, h);
        let units = MazeUnits::new(&g, &cost);
        let bx = MazeBox::around(&pins, 1, &g);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(
            &c,
            &units,
            (bx, u16::MAX),
            &pins,
            &mut MazeWork::default(),
            &mut runs,
            &mut vias,
        );
        (runs, vias)
    };
    let mut h = vec![0; 3 * nt];
    h[g.tiles().index(1, 0)] = 20 * UNIT;
    h[g.tiles().index(2, 0)] = 20 * UNIT;
    let (runs, vias) = route(&h);
    assert_eq!(runs, vec![run(2, 0, 0, 2)]);
    // The pin stacks between routing layers are vias of the route.
    assert_eq!(
        vias,
        vec![via(0, 0, 0), via(0, 2, 0), via(1, 0, 0), via(1, 2, 0)]
    );
    let l = lengths(&g, &runs, &vias, &pins);
    assert_eq!(l.grid, vec![0, 0, 200]);
    // Stacks of 3 levels at both pins: 2 of them vias of the route.
    assert_eq!(l.vias, 6);
    // Without the history the route stays on layer 0.
    let (runs, _) = route(&vec![0; 3 * nt]);
    assert_eq!(runs, vec![run(0, 0, 0, 2)]);
}

#[test]
fn a_three_pin_net_grows_its_tree_from_the_nearest_pin() {
    // Root (0, 0); (2, 0) costs 5 + 50 + 5 on layer 0, (0, 2) costs 10 + 50 + 10 on layer 1,
    // so (2, 0) joins first. Then (0, 2) from the tree node (0, 0) on layer 0: a via (5), two
    // steps on layer 1 (50) and the stack (10).
    let g = grid(3, 3, 2, &[]);
    let h = vec![0; 2 * 9];
    let pins = [(0, 0), (2, 0), (0, 2)];
    let (runs, vias) = maze(&g, &flat(), &h, &pins, 0);
    assert_eq!(runs, vec![run(0, 0, 0, 2), run(1, 0, 0, 2)]);
    assert_eq!(vias, vec![via(0, 0, 0), via(0, 0, 2)]);
    let l = lengths(&g, &runs, &vias, &pins);
    assert_eq!(l.grid, vec![200, 200]);
    // The via, stacks of 1 at (0, 0) and (2, 0) and of 2 at (0, 2).
    assert_eq!(l.vias, 5);
    // The vertical run starts at the via: no split inside; two runs.
    assert_eq!(l.runs, 2);
}

#[test]
fn pins_in_one_gcell_need_no_route() {
    let g = grid(3, 3, 2, &[]);
    let (runs, vias) = maze(&g, &flat(), &[0; 18], &[(1, 1), (1, 1)], 2);
    assert!(runs.is_empty() && vias.is_empty());
}

/// The cost of a two-pin route in maze units by the module docs, computed on its own: every
/// step of every run, every via and the two pin stacks.
fn route_cost(
    c: &DpCtx<'_>,
    u: &MazeUnits,
    runs: &[GridRun],
    vias: &[GVia],
    ends: [(u16, u16); 2],
) -> u64 {
    let g = c.grid;
    let t = g.tiles();
    let mut sum = 0;
    for r in runs {
        let l = usize::from(r.layer);
        for k in r.lo..r.hi {
            let (a, b) = if g.horizontal(l) {
                ((k, r.line), (k + 1, r.line))
            } else {
                ((r.line, k), (r.line, k + 1))
            };
            sum += step(c, u, l, a, b);
        }
        let _ = t;
    }
    // The vias hold the pin stacks above the lowest layer; one more level from the pin layer
    // at each end.
    sum += vias.len() as u64 * u.via();
    for e in ends {
        assert_eq!(lowest(g, runs, vias, e), 0);
        sum += u.via();
    }
    sum
}

fn lowest(g: &RouteGrid, runs: &[GridRun], vias: &[GVia], (x, y): (u16, u16)) -> u8 {
    let mut lo = u8::MAX;
    for r in runs {
        let (line, along) = if g.horizontal(usize::from(r.layer)) {
            (y, x)
        } else {
            (x, y)
        };
        if r.line == line && r.lo <= along && along <= r.hi {
            lo = lo.min(r.layer);
        }
    }
    for v in vias {
        if (v.x, v.y) == (x, y) {
            lo = lo.min(v.layer);
        }
    }
    lo
}

/// One wire step from GCell `a` to its neighbour `b` on layer `l`.
fn step(c: &DpCtx<'_>, u: &MazeUnits, l: usize, a: (u16, u16), b: (u16, u16)) -> u64 {
    let g = c.grid;
    let t = g.tiles();
    let (ta, tb) = (
        t.index(usize::from(a.0), usize::from(a.1)),
        t.index(usize::from(b.0), usize::from(b.1)),
    );
    let (ca, cb) = if g.horizontal(l) {
        (g.centre_x(a.0), g.centre_x(b.0))
    } else {
        (g.centre_y(a.1), g.centre_y(b.1))
    };
    // The edge is held by the GCell further along.
    let te = if ca < cb { tb } else { ta };
    ((cb - ca).unsigned_abs() * u64::from(c.unit(l, te))) >> u.shift()
}

/// The least cost from `s` to `d` by Dijkstra over the whole box, on its own.
fn dijkstra(c: &DpCtx<'_>, u: &MazeUnits, bx: MazeBox, s: (u16, u16), d: (u16, u16)) -> u64 {
    let g = c.grid;
    let nl = g.layers();
    let mut best = std::collections::BTreeMap::new();
    let mut q = BinaryHeap::new();
    for l in 0..nl {
        q.push(Reverse(((l as u64 + 1) * u.via(), s.0, s.1, l)));
    }
    let mut out = u64::MAX;
    while let Some(Reverse((cost, x, y, l))) = q.pop() {
        if best.contains_key(&(x, y, l)) {
            continue;
        }
        best.insert((x, y, l), cost);
        if (x, y) == d {
            out = out.min(cost + (l as u64 + 1) * u.via());
        }
        let mut next = Vec::new();
        if g.horizontal(l) {
            if x > bx.lo.0 {
                next.push((x - 1, y, l, step(c, u, l, (x, y), (x - 1, y))));
            }
            if x < bx.hi.0 {
                next.push((x + 1, y, l, step(c, u, l, (x, y), (x + 1, y))));
            }
        } else {
            if y > bx.lo.1 {
                next.push((x, y - 1, l, step(c, u, l, (x, y), (x, y - 1))));
            }
            if y < bx.hi.1 {
                next.push((x, y + 1, l, step(c, u, l, (x, y), (x, y + 1))));
            }
        }
        if l + 1 < nl {
            next.push((x, y, l + 1, u.via()));
        }
        if l > 0 {
            next.push((x, y, l - 1, u.via()));
        }
        for (nx, ny, nl2, w) in next {
            if !best.contains_key(&(nx, ny, nl2)) {
                q.push(Reverse((cost + w, nx, ny, nl2)));
            }
        }
    }
    out
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[test]
fn the_maze_finds_the_least_cost_of_dijkstra_on_random_costs() {
    let g = grid(7, 6, 3, &[]);
    let nt = g.tiles().len();
    let mut rng = Rng(42);
    let mut detours = 0;
    for case in 0..200 {
        let demand = DemandMap::new(3, nt);
        let mut history = vec![0; 3 * nt];
        for l in 0..3 {
            for t in 0..nt {
                demand.add(l, t, i64::try_from(rng.below(1500)).unwrap());
                history[l * nt + t] = u32::try_from(rng.below(u64::from(4 * UNIT))).unwrap();
            }
        }
        let cost = NthuCost::new(
            &LogisticCost::new(4.0, 1.0, 10 + rng.below(80)).with_layer_extra(
                (0..g.layers())
                    .map(|_| u32::try_from(rng.below(u64::from(UNIT))).unwrap())
                    .collect(),
            ),
            1 + u32::try_from(case % 4).unwrap() * 5,
        );
        let c = ctx(&g, &cost, &demand, &history);
        let u = MazeUnits::new(&g, &cost);
        let p = |r: &mut Rng| {
            (
                u16::try_from(r.below(7)).unwrap(),
                u16::try_from(r.below(6)).unwrap(),
            )
        };
        let (a, b) = (p(&mut rng), p(&mut rng));
        if a == b {
            continue;
        }
        let margin = u16::try_from(rng.below(3)).unwrap();
        let bx = MazeBox::around(&[a, b], margin, &g);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(
            &c,
            &u,
            (bx, margin),
            &[a, b],
            &mut MazeWork::default(),
            &mut runs,
            &mut vias,
        );
        let got = route_cost(&c, &u, &runs, &vias, [a, b]);
        let want = dijkstra(&c, &u, bx, a, b);
        assert_eq!(got, want, "case {case}: {a:?} to {b:?}, {runs:?} {vias:?}");
        let manhattan = u64::from(a.0.abs_diff(b.0)) * 100 + u64::from(a.1.abs_diff(b.1)) * 100;
        let l = lengths(&g, &runs, &vias, &[a, b]);
        if l.grid.iter().sum::<u64>() > manhattan {
            detours += 1;
        }
    }
    assert!(detours > 5, "the costs must force detours: {detours}");
}

/// The root of `a` in the union-find `p`.
fn find(p: &mut [usize], mut a: usize) -> usize {
    while p[a] != a {
        p[a] = p[p[a]];
        a = p[a];
    }
    a
}

/// The 3D points `(layer, x, y)` of a route in wires and vias, and whether they form one
/// connected piece that reaches layer 0 in every pin `GCell`.
pub(crate) fn connects(
    g: &RouteGrid,
    runs: &[GridRun],
    vias: &[GVia],
    pins: &[(u16, u16)],
) -> bool {
    use std::collections::BTreeMap;
    let mut id: BTreeMap<(u8, u16, u16), usize> = BTreeMap::new();
    let mut parent: Vec<usize> = Vec::new();
    let mut node = |k: (u8, u16, u16), parent: &mut Vec<usize>| {
        *id.entry(k).or_insert_with(|| {
            parent.push(parent.len());
            parent.len() - 1
        })
    };
    let join = |a: usize, b: usize, parent: &mut Vec<usize>| {
        let (x, y) = (find(parent, a), find(parent, b));
        parent[x] = y;
    };
    for r in runs {
        let at = |k: u16| {
            if g.horizontal(usize::from(r.layer)) {
                (r.layer, k, r.line)
            } else {
                (r.layer, r.line, k)
            }
        };
        for k in r.lo..r.hi {
            let a = node(at(k), &mut parent);
            let b = node(at(k + 1), &mut parent);
            join(a, b, &mut parent);
        }
    }
    for v in vias {
        let a = node((v.layer, v.x, v.y), &mut parent);
        let b = node((v.layer + 1, v.x, v.y), &mut parent);
        join(a, b, &mut parent);
    }
    let mut roots = std::collections::BTreeSet::new();
    for &(x, y) in pins {
        let Some(&a) = id.get(&(0, x, y)) else {
            return false;
        };
        roots.insert(find(&mut parent, a));
    }
    roots.len() == 1
}

#[test]
fn every_multi_pin_route_connects_its_pins_on_the_lowest_layer() {
    let g = grid(9, 8, 4, &[]);
    let nt = g.tiles().len();
    let mut rng = Rng(7);
    let mut work = MazeWork::default();
    for case in 0..300 {
        let demand = DemandMap::new(4, nt);
        let mut history = vec![0; 4 * nt];
        for l in 0..4 {
            for t in 0..nt {
                demand.add(l, t, i64::try_from(rng.below(1200)).unwrap());
                // Layer 0 often expensive, so routes cross pins on upper layers.
                let h = if l == 0 { 16 * UNIT } else { UNIT };
                history[l * nt + t] = u32::try_from(rng.below(u64::from(h))).unwrap();
            }
        }
        let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 5 + rng.below(40)), 3);
        let c = ctx(&g, &cost, &demand, &history);
        let u = MazeUnits::new(&g, &cost);
        let k = 3 + usize::try_from(rng.below(6)).unwrap();
        let pins: Vec<(u16, u16)> = (0..k)
            .map(|_| {
                (
                    u16::try_from(rng.below(9)).unwrap(),
                    u16::try_from(rng.below(8)).unwrap(),
                )
            })
            .collect();
        let bx = MazeBox::around(&pins, 1, &g);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(&c, &u, (bx, 1), &pins, &mut work, &mut runs, &mut vias);
        let mut cells = pins.clone();
        cells.sort_unstable();
        cells.dedup();
        if cells.len() < 2 {
            continue;
        }
        assert!(
            connects(&g, &runs, &vias, &cells),
            "case {case}: {pins:?} {runs:?} {vias:?}"
        );
    }
}

#[test]
fn the_searches_of_a_long_net_cost_less_inside_their_areas() {
    // Nine pins along a row of 60 GCells, all GCells full: the costs are far above the
    // heuristic, so every search looks around as far as it may.
    let g = grid(60, 30, 2, &[]);
    let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 20), 3);
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let history = vec![0; g.layers() * g.tiles().len()];
    for l in 0..2 {
        for t in 0..g.tiles().len() {
            demand.add(l, t, 100_000);
        }
    }
    let c = ctx(&g, &cost, &demand, &history);
    let units = MazeUnits::new(&g, &cost);
    let pins: Vec<(u16, u16)> = (0..9).map(|k| (5 + 5 * k, 15)).collect();
    let bx = MazeBox::around(&pins, 10, &g);
    let pops = |margin: u16| {
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        let s = route_net(
            &c,
            &units,
            (bx, margin),
            &pins,
            &mut MazeWork::default(),
            &mut runs,
            &mut vias,
        );
        assert_ne!(runs.len(), 0);
        s.pops
    };
    assert!(pops(1) * 2 < pops(10), "{} {}", pops(1), pops(10));
}

#[test]
fn a_search_may_not_leave_its_area_even_at_a_higher_cost() {
    // Pins (2, 5) and (8, 5). Row 5 is full on the horizontal layer between them, so the free
    // way is row 4. At margin 0 the search area is row 5 alone and the route stays on it.
    let g = grid(12, 12, 2, &[]);
    let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 20), 3);
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let history = vec![0; g.layers() * g.tiles().len()];
    // The edges between columns 2 and 8, held by the GCells 3 to 8.
    for i in 3..=8 {
        demand.add(0, g.tiles().index(i, 5), 100_000);
    }
    let c = ctx(&g, &cost, &demand, &history);
    let units = MazeUnits::new(&g, &cost);
    let pins = [(2_u16, 5_u16), (8, 5)];
    let bx = MazeBox::around(&pins, 3, &g);
    let lines = |margin: u16| {
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(
            &c,
            &units,
            (bx, margin),
            &pins,
            &mut MazeWork::default(),
            &mut runs,
            &mut vias,
        );
        runs.iter()
            .filter(|r| g.horizontal(usize::from(r.layer)))
            .map(|r| r.line)
            .collect::<Vec<_>>()
    };
    assert_eq!(lines(0), [5]);
    assert!(!lines(1).contains(&5), "{:?}", lines(1));
}

/// A T of three pins on a grid of 9 by 8 and four layers: a horizontal run on layer 0 along row
/// 2 from column 0 to 6 with pins at its ends, and a branch up column 3 on layer 1 to a pin at
/// (3, 6), joined to the run and the pin by vias.
fn the_t() -> (Vec<GridRun>, Vec<GVia>, Vec<(u16, u16)>) {
    (
        vec![run(0, 2, 0, 6), run(1, 3, 2, 6)],
        vec![via(0, 3, 2), via(0, 3, 6)],
        vec![(0, 2), (6, 2), (3, 6)],
    )
}

#[test]
fn a_connection_on_overflow_is_ripped_up_and_the_others_stay() {
    let g = grid(9, 8, 4, &[]);
    let (runs, vias, pins) = the_t();
    let nt = g.tiles().len();
    // The branch on layer 1 is on overflow: the run on row 2 stays whole, with both its pins.
    let k = split(&g, &runs, &vias, &pins, |l, _| l == 1).unwrap();
    assert_eq!(k.runs, vec![run(0, 2, 0, 6)]);
    assert!(k.vias.is_empty(), "{:?}", k.vias);
    assert_eq!(k.parts(), 1);
    assert_eq!(k.root, Some(0));
    assert_eq!(k.part(0).len(), 7);
    // Only the edge into column 1 of layer 0 is on overflow (the tile holding the edge from
    // column 0 to 1 is that of column 1 in row 2): the connection from pin 0 to the branch
    // goes, and the rest stays as one part that does not hold pin 0.
    let t = g.tiles().index(1, 2);
    assert!(t < nt);
    let k = split(&g, &runs, &vias, &pins, |l, tile| l == 0 && tile == t).unwrap();
    assert_eq!(k.runs, vec![run(0, 2, 3, 6), run(1, 3, 2, 6)]);
    // The via at the pin (3, 6) stays: it joins the branch to the pin.
    assert_eq!(k.vias, vec![via(0, 3, 2), via(0, 3, 6)]);
    assert_eq!(k.parts(), 1);
    assert_eq!(k.root, None);
    // Nothing on overflow: nothing to rip up.
    assert!(split(&g, &runs, &vias, &pins, |_, _| false).is_none());
    // Everything on overflow: nothing stays.
    assert!(split(&g, &runs, &vias, &pins, |_, _| true).is_none());
}

#[test]
fn a_branch_left_with_no_pin_is_ripped_up_with_its_connection() {
    let g = grid(9, 8, 4, &[]);
    // The T with a stub up column 1 that ends in no pin; the right half of the run is on
    // overflow, so the stub, a branch that ends nowhere, goes as well.
    let (mut runs, mut vias, pins) = the_t();
    runs.push(run(1, 1, 2, 3));
    vias.push(via(0, 1, 2));
    let t = g.tiles().index(5, 2);
    let k = split(&g, &runs, &vias, &pins, |l, tile| l == 0 && tile == t).unwrap();
    assert_eq!(k.runs, vec![run(0, 2, 0, 3), run(1, 3, 2, 6)]);
    assert_eq!(k.vias, vec![via(0, 3, 2), via(0, 3, 6)]);
    assert_eq!(k.root, Some(0));
    // A route all of whose pins end up alone has nothing to keep.
    let t = g.tiles().index(2, 2);
    let u = g.tiles().index(5, 2);
    let none = split(&g, &runs, &vias, &pins, |l, tile| {
        l == 0 && (tile == t || tile == u)
    });
    assert!(none.is_none(), "{none:?}");
}

#[test]
fn only_the_connections_on_overflow_are_searched_again() {
    let g = grid(9, 8, 4, &[]);
    let (runs, vias, pins) = the_t();
    let cost = flat();
    let history = vec![0; g.layers() * g.tiles().len()];
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let c = ctx(&g, &cost, &demand, &history);
    let u = MazeUnits::new(&g, &cost);
    let bx = MazeBox::around(&pins, 3, &g);
    let mut work = MazeWork::default();
    let (mut a, mut av) = (Vec::new(), Vec::new());
    for over_layer in [1_usize, 0] {
        let t = g.tiles().index(1, 2);
        let k = split(&g, &runs, &vias, &pins, |l, tile| {
            if over_layer == 1 {
                l == 1
            } else {
                l == 0 && tile == t
            }
        })
        .unwrap();
        let whole = route_net(
            &c,
            &u,
            (bx, 3),
            &pins,
            &mut MazeWork::default(),
            &mut a,
            &mut av,
        );
        let (mut r, mut v) = (Vec::new(), Vec::new());
        let part = route_net_kept(&c, &u, (bx, 3), &pins, Some(&k), &mut work, &mut r, &mut v);
        assert!(connects(&g, &r, &v, &pins), "{r:?} {v:?}");
        // What stays is in the new route, and the search looked at less than for the whole net.
        for kr in &k.runs {
            assert!(
                r.iter().any(|x| x.layer == kr.layer
                    && x.line == kr.line
                    && x.lo <= kr.lo
                    && kr.hi <= x.hi),
                "{kr:?} not in {r:?}"
            );
        }
        for kv in &k.vias {
            assert!(v.contains(kv), "{kv:?} not in {v:?}");
        }
        assert!(
            part.pops < whole.pops,
            "{} against {}",
            part.pops,
            whole.pops
        );
    }
}

#[test]
fn a_route_with_connections_kept_connects_its_pins_whatever_is_ripped() {
    let g = grid(12, 10, 4, &[]);
    let nt = g.tiles().len();
    let mut rng = Rng(11);
    let mut work = MazeWork::default();
    let mut ripped_some = 0;
    for case in 0..2000 {
        let demand = DemandMap::new(4, nt);
        let mut history = vec![0; 4 * nt];
        for l in 0..4 {
            for t in 0..nt {
                demand.add(l, t, i64::try_from(rng.below(1200)).unwrap());
                // Layer 0 often dear, so routes cross pin GCells on upper layers.
                let h = if l == 0 { 16 * UNIT } else { 8 * UNIT };
                history[l * nt + t] = u32::try_from(rng.below(u64::from(h))).unwrap();
            }
        }
        let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 5 + rng.below(40)), 3);
        let c = ctx(&g, &cost, &demand, &history);
        let u = MazeUnits::new(&g, &cost);
        let k = 3 + usize::try_from(rng.below(10)).unwrap();
        let pins: Vec<(u16, u16)> = (0..k)
            .map(|_| {
                (
                    u16::try_from(rng.below(12)).unwrap(),
                    u16::try_from(rng.below(10)).unwrap(),
                )
            })
            .collect();
        let mut cells = pins.clone();
        cells.sort_unstable();
        cells.dedup();
        if cells.len() < 3 {
            continue;
        }
        let bx = MazeBox::around(&pins, 2, &g);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(&c, &u, (bx, 2), &pins, &mut work, &mut runs, &mut vias);
        assert!(
            connects(&g, &runs, &vias, &cells),
            "case {case}: whole route"
        );
        // A random share of the (layer, tile) pairs is on overflow.
        let share = 1 + rng.below(4);
        let bad: Vec<bool> = (0..4 * nt).map(|_| rng.below(share + 4) == 0).collect();
        let over = |l: usize, t: usize| bad[l * nt + t];
        let Some(kept) = split(&g, &runs, &vias, &pins, over) else {
            continue;
        };
        ripped_some += 1;
        // Nothing that stays is on overflow.
        for r in &kept.runs {
            let hz = g.horizontal(usize::from(r.layer));
            for p in r.lo..r.hi {
                let (x, y) = if hz {
                    (usize::from(p) + 1, usize::from(r.line))
                } else {
                    (usize::from(r.line), usize::from(p) + 1)
                };
                assert!(
                    !over(usize::from(r.layer), g.tiles().index(x, y)),
                    "case {case}"
                );
            }
        }
        let (mut r2, mut v2) = (Vec::new(), Vec::new());
        route_net_kept(
            &c,
            &u,
            (bx, 2),
            &pins,
            Some(&kept),
            &mut work,
            &mut r2,
            &mut v2,
        );
        assert!(
            connects(&g, &r2, &v2, &cells),
            "case {case}: {pins:?} kept {kept:?} -> {r2:?} {v2:?}"
        );
    }
    assert!(ripped_some > 500, "{ripped_some}");
}

#[test]
fn a_cached_multiplier_follows_the_demand_only_once_it_is_refreshed() {
    // A two-pin net along row 2 of a grid of 9 by 5. The row is free; then its demand is raised
    // so that the search takes a detour. The cache made before the change still sees the free
    // row, and the refreshed one gives the route of units made without a cache.
    let g = grid(9, 5, 4, &[]);
    let nt = g.tiles().len();
    let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 20), 3);
    let demand = DemandMap::new(4, nt);
    let history = vec![0; 4 * nt];
    let c = ctx(&g, &cost, &demand, &history);
    let cached = MazeUnits::new(&g, &cost).with_cache(&c).unwrap();
    let plain = MazeUnits::new(&g, &cost);
    let pins = [(0_u16, 2_u16), (8, 2)];
    let bx = MazeBox::around(&pins, 2, &g);
    let route = |u: &MazeUnits| {
        let (mut r, mut v) = (Vec::new(), Vec::new());
        route_net(
            &c,
            u,
            (bx, 2),
            &pins,
            &mut MazeWork::default(),
            &mut r,
            &mut v,
        );
        (r, v)
    };
    assert_eq!(route(&cached), route(&plain));
    // Fill every tile of row 2 on the lowest horizontal layer.
    let mut touched = Vec::new();
    for x in 0..9 {
        let t = g.tiles().index(x, 2);
        demand.add(0, t, 200_000);
        touched.push(t);
    }
    let stale = route(&cached);
    let fresh = route(&plain);
    assert_ne!(stale, fresh, "the case must move the route");
    for t in touched {
        cached.refresh(&c, 0, t);
    }
    assert_eq!(route(&cached), fresh);
}

#[test]
fn two_parts_in_the_gcell_of_a_pin_stay_two_parts() {
    // A stub on layer 0 from pin (0, 2) ends at the pin (3, 2), and a wire on layer 2 passes
    // through that GCell to the pin (5, 2), with its stack of vias. The stack of the pin (3, 2)
    // reaches layer 0 only, so the two do not touch: they are two parts, and the part of pin 0
    // is the stub (its lowest node in the GCell of pin 0). A third piece, on overflow, is ripped.
    let g = grid(9, 8, 4, &[]);
    let runs = vec![run(0, 2, 0, 3), run(2, 2, 3, 5), run(0, 4, 0, 2)];
    let vias = vec![via(0, 5, 2), via(1, 5, 2)];
    let pins = vec![(0, 2), (3, 2), (5, 2), (0, 4), (2, 4)];
    let t = g.tiles().index(2, 4);
    let k = split(&g, &runs, &vias, &pins, |l, tile| l == 0 && tile == t).unwrap();
    assert_eq!(k.parts(), 2, "{k:?}");
    assert_eq!(k.root, Some(0));
    assert_eq!(k.part(0).len(), 4);
    assert_eq!(k.part(1).len(), 5);
}

#[test]
fn parts_that_meet_in_the_gcell_of_a_pin_are_not_joined_by_the_pin() {
    // Many pins on a small grid, so that routes cross the GCells of pins on several layers and
    // the parts kept by a rip-up touch there: the stack of a pin reaches the lowest layer of the
    // route in its GCell only, so two parts that meet in it stay two until a search joins them.
    let g = grid(6, 6, 4, &[]);
    let nt = g.tiles().len();
    let mut rng = Rng(23);
    let mut work = MazeWork::default();
    let mut ripped = 0;
    for case in 0..3000 {
        let demand = DemandMap::new(4, nt);
        let mut history = vec![0; 4 * nt];
        for l in 0..4 {
            for t in 0..nt {
                demand.add(l, t, i64::try_from(rng.below(900)).unwrap());
                let h = if l == 0 { 24 * UNIT } else { 4 * UNIT };
                history[l * nt + t] = u32::try_from(rng.below(u64::from(h))).unwrap();
            }
        }
        let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 5 + rng.below(40)), 3);
        let c = ctx(&g, &cost, &demand, &history);
        let u = MazeUnits::new(&g, &cost);
        let k = 6 + usize::try_from(rng.below(8)).unwrap();
        let pins: Vec<(u16, u16)> = (0..k)
            .map(|_| {
                (
                    u16::try_from(rng.below(6)).unwrap(),
                    u16::try_from(rng.below(6)).unwrap(),
                )
            })
            .collect();
        let mut cells = pins.clone();
        cells.sort_unstable();
        cells.dedup();
        let bx = MazeBox::around(&pins, 1, &g);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        route_net(&c, &u, (bx, 1), &pins, &mut work, &mut runs, &mut vias);
        let bad: Vec<bool> = (0..4 * nt).map(|_| rng.below(6) == 0).collect();
        let Some(kept) = split(&g, &runs, &vias, &pins, |l, t| bad[l * nt + t]) else {
            continue;
        };
        ripped += 1;
        let (mut r2, mut v2) = (Vec::new(), Vec::new());
        route_net_kept(
            &c,
            &u,
            (bx, 1),
            &pins,
            Some(&kept),
            &mut work,
            &mut r2,
            &mut v2,
        );
        assert!(
            connects(&g, &r2, &v2, &cells),
            "case {case}: {pins:?} route {runs:?} {vias:?} kept {kept:?} -> {r2:?} {v2:?}"
        );
    }
    assert!(ripped > 1000, "{ripped}");
}

/// A digest of a route: the runs and vias in order.
fn digest(runs: &[GridRun], vias: &[GVia]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    for r in runs {
        for v in [r.layer.into(), r.line.into(), r.lo.into(), r.hi.into()] {
            put(v);
        }
    }
    put(u64::MAX);
    for v in vias {
        for x in [v.layer.into(), v.x.into(), v.y.into()] {
            put(x);
        }
    }
    h
}

/// The route of `pins` on a grid of 60 by 50 GCells with random demand, and its digest.
fn many_pin_route(pins: &[(u16, u16)], seed: u64) -> (Vec<GridRun>, Vec<GVia>, RouteGrid) {
    let g = grid(60, 50, 4, &[]);
    let nt = g.tiles().len();
    let demand = DemandMap::new(4, nt);
    let history = vec![0; 4 * nt];
    let mut rng = Rng(seed);
    for l in 0..4 {
        for t in 0..nt {
            demand.add(l, t, i64::try_from(rng.below(1500)).unwrap());
        }
    }
    let cost = NthuCost::new(&LogisticCost::new(4.0, 1.0, 20), 3);
    let c = ctx(&g, &cost, &demand, &history);
    let u = MazeUnits::new(&g, &cost);
    let bx = MazeBox::around(pins, 1, &g);
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    let mut work = MazeWork::default();
    route_net(&c, &u, (bx, 4), pins, &mut work, &mut runs, &mut vias);
    (runs, vias, g)
}

fn random_pins(n: usize, seed: u64) -> Vec<(u16, u16)> {
    let mut rng = Rng(seed);
    (0..n)
        .map(|_| {
            (
                u16::try_from(rng.below(60)).unwrap(),
                u16::try_from(rng.below(50)).unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_net_of_more_pins_than_the_nearest_pin_rule_takes_connects_them_all() {
    // 1500 pins (above the 1024 of the nearest pin rule, which aims at the first pin left in
    // column, row order) over many blocks of the tree index: every pin is on the route, and
    // the route is pinned by a digest (taken with the estimate of the plane, which changes
    // ties), so a different aim or start set shows.
    let pins = random_pins(1500, 11);
    let (runs, vias, g) = many_pin_route(&pins, 3);
    let mut cells = pins.clone();
    cells.sort_unstable();
    cells.dedup();
    assert!(cells.len() > 1024, "{}", cells.len());
    assert!(connects(&g, &runs, &vias, &cells));
    assert_eq!(
        digest(&runs, &vias),
        10_896_060_537_410_133_131,
        "{} runs, {} vias",
        runs.len(),
        vias.len()
    );
}

#[test]
fn a_net_of_forty_pins_over_many_blocks_has_the_route_of_the_scan_of_its_whole_tree() {
    // 40 pins on a grid of 60 by 50 GCells: the nearest pin rule and a tree over several blocks
    // of the index. The digest is that of the search that scanned the whole tree.
    let pins = random_pins(40, 5);
    let (runs, vias, g) = many_pin_route(&pins, 9);
    let mut cells = pins.clone();
    cells.sort_unstable();
    cells.dedup();
    assert!(connects(&g, &runs, &vias, &cells));
    assert_eq!(
        digest(&runs, &vias),
        17_526_043_325_730_549_762,
        "{} runs, {} vias",
        runs.len(),
        vias.len()
    );
}

#[test]
fn the_estimate_counts_the_overflow_a_route_must_cross() {
    // The cost of the refinement stage on 40 by 30 GCells and 3 layers, every layer of columns
    // 19 and 20 full: a net from column 5 to column 34 must cross one overflowed edge, which
    // costs 4096 free steps. The distance to the aim alone counts free steps only, so the search
    // would take every node of its area below the price of the crossing; the estimate on the
    // plane counts the crossing. The cost is that of an independent Dijkstra.
    let g = grid(40, 30, 3, &[]);
    let nt = g.tiles().len();
    let demand = DemandMap::new(3, nt);
    for l in 0..3 {
        for y in 0..30 {
            for x in [19, 20] {
                demand.add(l, g.tiles().index(x, y), 1000);
            }
        }
    }
    let cost = sc_route::cost::RefineCost::new(&LogisticCost::new(0.0, 1.0, 20));
    let c = DpCtx {
        grid: &g,
        cost: &cost,
        demand: Some(&demand),
        history: None,
        pin_layer: -1,
        own: None,
        z: false,
    };
    let u = MazeUnits::new(&g, &cost);
    let (a, b) = ((5, 15), (34, 15));
    let bx = MazeBox::around(&[a, b], 10, &g);
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    let stats = route_net(
        &c,
        &u,
        (bx, 10),
        &[a, b],
        &mut MazeWork::default(),
        &mut runs,
        &mut vias,
    );
    let got = route_cost(&c, &u, &runs, &vias, [a, b]);
    assert_eq!(got, dijkstra(&c, &u, bx, a, b));
    assert!(got > 4096 * 16, "the route crosses the wall: {got}");
    // The area is the whole grid, 1200 GCells on 3 layers. The search gives up after as many
    // nodes as the area has GCells, then searches again with the estimate of the plane and takes
    // little more than the path of about 30 steps; with the distance alone it takes another
    // 1276 nodes. The plane takes at most its GCells.
    let search = stats.pops - stats.estimate_pops;
    assert!(search < 1200 + 200, "{stats:?}");
    assert!(stats.estimate_pops <= 1200, "{stats:?}");
}
