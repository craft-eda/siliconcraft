//! The pattern dynamic program: hand-computed costs, demand and lengths, and the minimum
//! against brute force over every pattern and layer.

use craft_core::geom::Rect;
use sc_route::cost::LogisticCost;
use sc_route::grid::{DemandMap, RouteGrid};
use sc_route::pattern::{
    DpCtx, EdgeRec, L_HV, L_VH, LOCAL, LayerAssign, LengthWork, NetLengths, OwnDemand, PatternDp,
    STRAIGHT, Scratch, Z_HVH, Z_VHV, add_lengths, for_demand, net_lengths, net_vias, route_cost,
};

use crate::common::{Owned, ctx, flat_cost, grid, pt};

fn route(c: &DpCtx<'_>, net: &Owned) -> (u64, Vec<EdgeRec>) {
    let mut out = Vec::new();
    let cost = PatternDp.assign(c, &net.tree(), &mut Scratch::default(), &mut out);
    (cost, out)
}

fn rec(kind: u8, layers: [u8; 3], bend: u16) -> EdgeRec {
    EdgeRec { kind, layers, bend }
}

/// A two-pin net from GCell (0, 0) to (2, 2) on a 3 by 3 grid with met-like layers 0
/// (horizontal) and 1 (vertical), pins one layer below layer 0.
#[test]
fn an_l_costs_its_length_one_via_per_bend_and_the_pin_stacks() {
    let g = grid(3, 3, 2, &[]);
    let cost = flat_cost(10);
    let c = ctx(&g, &cost, -1, false);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 250)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &net);
    // 400 DBU of wire, at 1 per DBU; vias: the stack at the driver from -1 to 0 (1), the bend
    // from 0 to 1 (1), the stack at the sink from -1 to 1 (2): 4 vias of 10. In 1/256.
    assert_eq!(total, 256 * (400 + 4 * 10));
    // Both L shapes cost the same; the tie goes to horizontal first.
    assert_eq!(recs, vec![rec(L_HV, [0, 1, 1], 0)]);
    assert_eq!(route_cost(&c, &net.tree(), &recs), total);
    assert_eq!(net_vias(&net.tree(), &recs, -1), 4);
    // The demand: layer 0 along row 0 from x 50 to 250, layer 1 along column 2 from y 50 to
    // 250, split at the GCell edges.
    let mut d = Vec::new();
    for_demand(&g, &net.tree(), &recs, &mut Vec::new(), |l, t, len| {
        d.push((l, t, len));
    });
    assert_eq!(d, vec![(0, 1, 100), (0, 2, 100), (1, 5, 100), (1, 8, 100)]);
}

#[test]
fn the_pin_stack_decides_the_layer_of_a_straight_edge() {
    // Layers 0 H, 1 V, 2 H. A straight horizontal edge can go on 0 or 2; with pins below 0 the
    // stacks make 2 cost 2 * 2 vias more.
    let g = grid(3, 1, 3, &[]);
    let cost = flat_cost(10);
    let c = ctx(&g, &cost, -1, false);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 30)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(STRAIGHT, [0, 0, 0], 0)]);
    assert_eq!(total, 256 * (200 + 2 * 10));
    // The cross part inside the GCells goes to the lowest vertical layer.
    let mut len = vec![0; 3];
    add_lengths(
        &g,
        &recs[0],
        (net.nodes[0], net.cells[0]),
        (net.nodes[1], net.cells[1]),
        &mut len,
    );
    assert_eq!(len, vec![200, 20, 0]);
    // Blocking layer 0 over the middle GCell (no free track: 1 + 4 / 2 = 3 times the cost
    // there) moves the edge to layer 2 when the extra vias cost less than 200 DBU.
    let blocked = vec![vec![Rect::new(pt(100, 0), pt(200, 100))]];
    let g = grid(3, 1, 3, &blocked);
    let cost = LogisticCost::new(4.0, 8.0, 10);
    let c = ctx(&g, &cost, -1, false);
    let (_, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(STRAIGHT, [2, 2, 2], 0)]);
}

#[test]
fn a_long_wire_pays_for_the_stack_to_a_cheaper_layer_and_a_short_one_does_not() {
    // Layers 0 H, 1 V, 2 H. Wire costs half more on layer 0 than on layer 2, so moving a
    // straight edge up saves half its length and costs two stacks of two vias of 50: it pays
    // above four edges (400 DBU, centre to centre). A pin off the centre counts as its centre.
    let g = grid(6, 1, 3, &[]);
    let cost = flat_cost(50).with_layer_extra(vec![128, 64, 0]);
    let c = ctx(&g, &cost, -1, false);
    // One edge stays low: 1.5 * 100 + 2 vias.
    let short = Owned::new(&g, vec![pt(90, 50), pt(110, 50)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &short);
    assert_eq!(recs, vec![rec(STRAIGHT, [0, 0, 0], 0)]);
    assert_eq!(total, 384 * 100 + 256 * 2 * 50);
    assert_eq!(route_cost(&c, &short.tree(), &recs), total);
    // Four edges are the tie, which goes to the lowest layer.
    let tie = Owned::new(&g, vec![pt(50, 50), pt(450, 50)], vec![[0, 1]], 2);
    assert_eq!(route(&c, &tie).1, vec![rec(STRAIGHT, [0, 0, 0], 0)]);
    // Five edges go up: 500 of plain wire and 6 vias.
    let long = Owned::new(&g, vec![pt(10, 50), pt(590, 50)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &long);
    assert_eq!(recs, vec![rec(STRAIGHT, [2, 2, 2], 0)]);
    assert_eq!(total, 256 * 500 + 256 * 6 * 50);
    // Without the term the same wire stays low.
    let plain = flat_cost(50);
    let c = ctx(&g, &plain, -1, false);
    assert_eq!(route(&c, &long).1, vec![rec(STRAIGHT, [0, 0, 0], 0)]);
}

#[test]
fn a_local_edge_has_no_demand_and_its_wire_on_the_lowest_layers() {
    let g = grid(2, 2, 2, &[]);
    let cost = flat_cost(10);
    let c = ctx(&g, &cost, 0, false);
    let net = Owned::new(&g, vec![pt(10, 10), pt(60, 90)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(LOCAL, [0, 0, 0], 0)]);
    // Pins on layer 0, the edge on layer 0: no via, no grid wire.
    assert_eq!(total, 0);
    let mut d = 0;
    for_demand(&g, &net.tree(), &recs, &mut Vec::new(), |_, _, _| d += 1);
    assert_eq!(d, 0);
    let mut len = vec![0; 2];
    add_lengths(
        &g,
        &recs[0],
        (net.nodes[0], net.cells[0]),
        (net.nodes[1], net.cells[1]),
        &mut len,
    );
    assert_eq!(len, vec![50, 80]);
}

#[test]
fn an_l_turns_away_from_a_blocked_gcell() {
    // Layer 0 (horizontal) blocked in GCell (1, 0): the horizontal-first L pays the
    // congestion there, the vertical-first L does not.
    let blocked = vec![vec![Rect::new(pt(100, 0), pt(200, 100))]];
    let g = grid(3, 3, 2, &blocked);
    let cost = LogisticCost::new(4.0, 8.0, 10);
    let c = ctx(&g, &cost, -1, false);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 250)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(L_VH, [1, 0, 0], 0)]);
    assert_eq!(route_cost(&c, &net.tree(), &recs), total);
}

#[test]
fn a_z_leaves_when_both_ls_are_blocked() {
    // 4 by 3 GCells; layer 1 (vertical) blocked in columns 0 and 3, so both L shapes from
    // (0, 0) to (3, 2) need a blocked vertical leg; a Z with its middle leg in column 1 or 2
    // needs none. The tie goes to the lower column.
    let blocked = vec![
        vec![],
        vec![
            Rect::new(pt(0, 0), pt(100, 300)),
            Rect::new(pt(300, 0), pt(400, 300)),
        ],
    ];
    let g = grid(4, 3, 2, &blocked);
    let cost = LogisticCost::new(4.0, 8.0, 10);
    let net = Owned::new(&g, vec![pt(50, 50), pt(350, 250)], vec![[0, 1]], 2);
    let (_, recs) = route(&ctx(&g, &cost, -1, false), &net);
    assert!(matches!(recs[0].kind, L_HV | L_VH), "{recs:?}");
    let c = ctx(&g, &cost, -1, true);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(Z_HVH, [0, 1, 0], 1)]);
    // 300 + 200 DBU of wire, vias 1 + 1 + 1 + 1.
    assert_eq!(total, 256 * (500 + 4 * 10));
    assert_eq!(route_cost(&c, &net.tree(), &recs), total);
    // The demand of the Z, one GCell of wire per edge: row 0 from column 0 to 1, row 2 from
    // column 1 to 3, column 1 from row 0 to 2.
    let mut d = Vec::new();
    for_demand(&g, &net.tree(), &recs, &mut Vec::new(), |l, t, len| {
        d.push((l, t, len));
    });
    assert_eq!(
        d,
        vec![
            (0, 1, 100),
            (0, 10, 100),
            (0, 11, 100),
            (1, 5, 100),
            (1, 9, 100)
        ]
    );
}

#[test]
fn the_demand_raises_the_cost_the_rip_up_pass_sees() {
    // A full row 0 on layer 0 (10 tracks of 100 DBU in each GCell) turns the L.
    let g = grid(3, 3, 2, &[]);
    let cost = LogisticCost::new(4.0, 8.0, 10);
    let d = DemandMap::new(2, 9);
    for t in 0..3 {
        d.add(0, t, 1000);
    }
    let mut c = ctx(&g, &cost, -1, false);
    c.demand = Some(&d);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 250)], vec![[0, 1]], 2);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs, vec![rec(L_VH, [1, 0, 0], 0)]);
    assert_eq!(route_cost(&c, &net.tree(), &recs), total);
}

/// A small fixed-seed generator.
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

/// Every route of one tree edge on `g`: every pattern that fits the two GCells and every
/// layer of the right direction for each leg.
fn candidates(g: &RouteGrid, a: (u16, u16), b: (u16, u16), z: bool) -> Vec<EdgeRec> {
    let nl = g.layers();
    let dir = |h: bool| -> Vec<u8> {
        (0..nl)
            .filter(|&l| g.horizontal(l) == h)
            .map(|l| u8::try_from(l).unwrap())
            .collect()
    };
    let (hs, vs) = (dir(true), dir(false));
    let mut out = Vec::new();
    if a == b {
        for l in 0..nl {
            let l = u8::try_from(l).unwrap();
            out.push(rec(LOCAL, [l; 3], 0));
        }
        return out;
    }
    if a.1 == b.1 || a.0 == b.0 {
        for &l in if a.1 == b.1 { &hs } else { &vs } {
            out.push(rec(STRAIGHT, [l; 3], 0));
        }
        return out;
    }
    for &h in &hs {
        for &v in &vs {
            out.push(rec(L_HV, [h, v, v], 0));
            out.push(rec(L_VH, [v, h, h], 0));
        }
    }
    if z {
        for (kind, (lo, hi), first, mid) in [
            (Z_HVH, (a.0.min(b.0), a.0.max(b.0)), &hs, &vs),
            (Z_VHV, (a.1.min(b.1), a.1.max(b.1)), &vs, &hs),
        ] {
            for m in lo + 1..hi {
                for &x in first {
                    for &y in mid {
                        for &w in first {
                            out.push(rec(kind, [x, y, w], m));
                        }
                    }
                }
            }
        }
    }
    out
}

/// The least [`route_cost`] over every combination of edge routes.
fn brute(c: &DpCtx<'_>, net: &Owned) -> u64 {
    let cand: Vec<Vec<EdgeRec>> = net
        .edges
        .iter()
        .map(|e| {
            candidates(
                c.grid,
                net.cells[e[0] as usize],
                net.cells[e[1] as usize],
                c.z,
            )
        })
        .collect();
    let mut idx = vec![0; cand.len()];
    let mut best = u64::MAX;
    loop {
        let recs: Vec<EdgeRec> = idx.iter().zip(&cand).map(|(&i, c)| c[i]).collect();
        best = best.min(route_cost(c, &net.tree(), &recs));
        let mut k = 0;
        loop {
            if k == idx.len() {
                return best;
            }
            idx[k] += 1;
            if idx[k] < cand[k].len() {
                break;
            }
            idx[k] = 0;
            k += 1;
        }
    }
}

#[test]
fn the_program_finds_the_least_cost_of_every_pattern_and_layer() {
    let mut rng = Rng(20_261_106);
    for case in 0..120 {
        let nl = 2 + usize::try_from(rng.below(3)).unwrap();
        // Random blockages on random layers, and a random demand.
        let mut blocked = vec![Vec::new(); nl];
        for _ in 0..rng.below(4) {
            let l = usize::try_from(rng.below(nl as u64)).unwrap();
            let x = i32::try_from(rng.below(4)).unwrap() * 100;
            let y = i32::try_from(rng.below(4)).unwrap() * 100;
            blocked[l].push(Rect::new(pt(x, y), pt(x + 100, y + 100)));
        }
        let g = grid(4, 4, nl, &blocked);
        let d = DemandMap::new(nl, 16);
        for _ in 0..rng.below(6) {
            let l = usize::try_from(rng.below(nl as u64)).unwrap();
            let t = usize::try_from(rng.below(16)).unwrap();
            d.add(l, t, i64::try_from(rng.below(1500)).unwrap());
        }
        let cost = LogisticCost::new(4.0, 1.0, rng.below(60)).with_layer_extra(
            (0..g.layers())
                .map(|_| u32::try_from(rng.below(128)).unwrap())
                .collect(),
        );
        let mut c = ctx(
            &g,
            &cost,
            -1 + i32::try_from(rng.below(2)).unwrap(),
            rng.below(2) == 1,
        );
        c.demand = Some(&d);
        // A tree: a driver, a Steiner point and two sinks, or a two-pin net.
        let mut p = || {
            pt(
                i32::try_from(rng.below(400)).unwrap(),
                i32::try_from(rng.below(400)).unwrap(),
            )
        };
        let net = if case % 3 == 0 {
            Owned::new(&g, vec![p(), p()], vec![[0, 1]], 2)
        } else {
            Owned::new(
                &g,
                vec![p(), p(), p(), p()],
                vec![[0, 3], [3, 1], [3, 2]],
                3,
            )
        };
        let (total, recs) = route(&c, &net);
        assert_eq!(route_cost(&c, &net.tree(), &recs), total, "case {case}");
        assert_eq!(total, brute(&c, &net), "case {case}: {recs:?}");
    }
}

/// The lengths of a net with records `recs`.
fn lengths(g: &RouteGrid, net: &Owned, recs: &[EdgeRec], pin_layer: i32) -> NetLengths {
    let mut l = NetLengths::default();
    net_lengths(
        g,
        &net.tree(),
        recs,
        pin_layer,
        &mut l,
        &mut LengthWork::default(),
    );
    l
}

/// Two tree edges from (50, 50): an L to (250, 250) along row 0 then up column 2, and a
/// straight edge to (250, 30) along row 0. Both run on layer 0 over row 0 from x 50 to 250:
/// that wire is one wire, in the demand, the length and the length between `GCell` centres.
#[test]
fn a_piece_two_tree_edges_share_counts_once() {
    let g = grid(3, 3, 2, &[]);
    let net = Owned::new(
        &g,
        vec![pt(50, 50), pt(250, 250), pt(250, 30)],
        vec![[0, 1], [0, 2]],
        3,
    );
    let recs = vec![rec(L_HV, [0, 1, 1], 0), rec(STRAIGHT, [0, 0, 0], 0)];
    let mut d = Vec::new();
    for_demand(&g, &net.tree(), &recs, &mut Vec::new(), |l, t, len| {
        d.push((l, t, len));
    });
    assert_eq!(d, vec![(0, 1, 100), (0, 2, 100), (1, 5, 100), (1, 8, 100)]);
    let l = lengths(&g, &net, &recs, -1);
    // Layer 0: row 0 once (200); the cross part of the straight edge inside GCell (2, 0), 20
    // on the lowest vertical layer, with the column (200).
    assert_eq!(l.length, vec![200, 220]);
    // Between GCell centres: row 0 from column 0 to 2, column 2 from row 0 to 2.
    assert_eq!(l.grid, vec![200, 200]);
    assert_eq!(l.grid_length(), 400);
    // Row 0 ends at the bend and at the pin of node 2: no via inside it. One run per layer.
    assert_eq!(l.runs, 2);
    // Stacks: node 0 from -1 to 0 (1), node 1 from -1 to 1 (2), node 2 from -1 to 0 (1); the
    // bend 1.
    assert_eq!(l.vias, 5);
    // A via level belongs to the layer it reaches from below: layer 0 has the three stacks'
    // first levels, layer 1 the second level of node 1's stack and the bend.
    assert_eq!(l.via_layers, vec![3, 2]);
    // The tree edges one by one count row 0 twice.
    let mut sum = vec![0; 2];
    for (e, r) in net.edges.iter().zip(&recs) {
        let (p, q) = (e[0] as usize, e[1] as usize);
        add_lengths(
            &g,
            r,
            (net.nodes[p], net.cells[p]),
            (net.nodes[q], net.cells[q]),
            &mut sum,
        );
    }
    assert_eq!(sum, vec![400, 220]);
}

/// A chain from column 0 to column 4 on layer 0 through a middle node in column 2. With a pin
/// there, its stack meets layer 0 inside the run and splits it; through a Steiner point no
/// via meets the layer and the run is one.
#[test]
fn a_run_is_split_where_a_via_of_the_net_meets_its_layer() {
    let g = grid(5, 1, 2, &[]);
    let recs = vec![rec(STRAIGHT, [0, 0, 0], 0), rec(STRAIGHT, [0, 0, 0], 0)];
    let nodes = vec![pt(50, 50), pt(450, 50), pt(250, 50)];
    let pin_in_middle = Owned::new(&g, nodes.clone(), vec![[0, 2], [2, 1]], 3);
    let l = lengths(&g, &pin_in_middle, &recs, -1);
    assert_eq!((l.grid_length(), l.runs, l.vias), (400, 2, 3));
    let steiner = Owned::new(&g, nodes, vec![[0, 2], [2, 1]], 2);
    let l = lengths(&g, &steiner, &recs, -1);
    assert_eq!((l.grid_length(), l.runs, l.vias), (400, 1, 2));
    // A Z from (50, 50) to (450, 250) on a 5 by 3 grid with its middle in column 2: three
    // runs, and the bend vias do not split them (they sit at the ends).
    let g = grid(5, 3, 2, &[]);
    let z = Owned::new(&g, vec![pt(50, 50), pt(450, 250)], vec![[0, 1]], 2);
    let l = lengths(&g, &z, &[rec(Z_HVH, [0, 1, 0], 2)], -1);
    assert_eq!(l.grid, vec![400, 200]);
    assert_eq!(l.runs, 3);
    // A pin stack that reaches a layer above a run does not split a run on another layer:
    // pins on layer 0 and an L on layers 0 and 1, the stack at node 0 is empty.
    let g = grid(3, 3, 2, &[]);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 250)], vec![[0, 1]], 2);
    let l = lengths(&g, &net, &[rec(L_HV, [0, 1, 1], 0)], 0);
    assert_eq!((l.runs, l.vias), (2, 2));
    // Pins on layer 0: the stack at node 1 is empty, the bend and the stack at node 1 are the
    // levels to layer 1, and node 0 has none: one level each on layer 1.
    assert_eq!(l.via_layers, vec![0, 2]);
}

/// A net that is routed again in place does not meet its own old route: the demand of that
/// route is left out of what the costs see, tile by tile, and nothing else is.
#[test]
fn a_net_routed_again_in_place_does_not_meet_its_own_demand() {
    let g = grid(3, 3, 2, &[]);
    let cost = LogisticCost::new(4.0, 1.0, 20);
    let tiles = g.tiles().len();
    let mut c = ctx(&g, &cost, -1, false);
    let free = c.unit(0, 4);
    // The least demand that costs the most the cost model charges at all, and half of it.
    let top = c.unit_at(0, 4, u32::MAX);
    let full = (1_u32..=100_000)
        .map(|k| k * 250)
        .find(|&d| c.unit_at(0, 4, d) == top)
        .unwrap();
    let demand = DemandMap::new(2, tiles);
    demand.add(0, 4, i64::from(full));
    c.demand = Some(&demand);
    let loaded = c.unit(0, 4);
    assert!(
        loaded > free,
        "{loaded} against {free}: the demand must cost"
    );
    let own = OwnDemand::new(tiles, [(0, 4, i64::from(full))]);
    c.own = Some(&own);
    assert_eq!(c.unit(0, 4), free);
    // Part of the demand is the own route, the rest is another net's.
    let part = OwnDemand::new(tiles, [(0, 4, i64::from(full / 2))]);
    c.own = Some(&part);
    let some = c.unit(0, 4);
    assert!(some > free && some < loaded, "{free} < {some} < {loaded}");
    // Another tile and another layer are not touched by the own demand of this one.
    demand.add(1, 4, i64::from(full));
    c.own = Some(&own);
    assert!(c.unit(1, 4) > free);
}
