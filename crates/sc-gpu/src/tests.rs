//! The input check without a device, and the kernels on a device (ignored by default).

use super::*;

/// A 3 by 3 grid of two layers, layer 0 along x, one track per edge.
struct Case {
    weight: Vec<f64>,
    len: Vec<i32>,
    cap: Vec<f32>,
    pin_start: Vec<i32>,
    order: Vec<i32>,
    batch_start: Vec<u32>,
    node_start: Vec<i32>,
    nodes: Vec<i32>,
    parents: Vec<i32>,
}

impl Case {
    /// `nets` equal nets from cell (0, 0) to cell (2, 2), pins on layer 0, a batch each.
    fn new(nets: i32) -> Case {
        let count = usize::try_from(nets).unwrap_or(0);
        Case {
            weight: vec![10.0; 2],
            len: vec![1; 2],
            cap: vec![1.0; 18],
            pin_start: (0..=nets).map(|n| 2 * n).collect(),
            order: (0..nets).collect(),
            batch_start: (0..=nets).map(i32::cast_unsigned).collect(),
            node_start: (0..=nets).map(|n| 2 * n).collect(),
            nodes: [0, 8].repeat(count),
            parents: [-1, 0].repeat(count),
        }
    }

    fn grid(&self) -> PatternGrid<'_> {
        PatternGrid {
            layers: 2,
            nx: 3,
            ny: 3,
            first_along_x: true,
            unit_wire: 1.0,
            unit_via: 1.0,
            overflow_weight: &self.weight,
            x_len: &self.len,
            y_len: &self.len,
            capacity: &self.cap,
        }
    }

    fn nets(&self) -> PatternNets<'_> {
        PatternNets {
            pin_start: &self.pin_start,
            order: &self.order,
            batch_start: &self.batch_start,
            node_start: &self.node_start,
            nodes: &self.nodes,
            parents: &self.parents,
        }
    }
}

fn refused(c: &Case) -> String {
    match check(&c.grid(), &c.nets()) {
        Err(GpuError::Invalid(s)) => s,
        other => format!("{other:?}"),
    }
}

#[test]
fn the_check_takes_a_valid_case_and_gives_the_most_nodes_of_a_batch() {
    let c = Case::new(3);
    assert_eq!(check(&c.grid(), &c.nets()), Ok(2));
}

#[test]
fn the_check_refuses_every_input_that_would_leave_a_buffer() {
    let mut c = Case::new(2);
    c.nodes[1] = 27; // layer 3 of a grid whose nodes end with layer 2
    assert_eq!(refused(&c), "a node outside the grid");
    let mut c = Case::new(2);
    c.nodes[1] = -1;
    assert_eq!(refused(&c), "a node outside the grid");
    let mut c = Case::new(2);
    c.parents[1] = 1; // itself
    assert_eq!(
        refused(&c),
        "a parent that is not an earlier node of the net"
    );
    let mut c = Case::new(2);
    c.parents[2] = 0; // the root of the second net
    assert_eq!(
        refused(&c),
        "a parent that is not an earlier node of the net"
    );
    let mut c = Case::new(2);
    c.order[1] = 0;
    assert_eq!(refused(&c), "a net twice in the order");
    let mut c = Case::new(2);
    c.order[1] = 2;
    assert_eq!(refused(&c), "a net id outside the nets");
    let mut c = Case::new(2);
    c.cap.pop();
    assert_eq!(refused(&c), "a grid array of the wrong length");
    let mut c = Case::new(2);
    c.batch_start = vec![0, 1];
    assert_eq!(refused(&c), "batch_start does not span the order");
    let mut c = Case::new(2);
    c.batch_start = vec![0, 2, 2];
    assert_eq!(refused(&c), "an empty batch");
    // One pin holds 27 entries: a tree of 4 nodes writes up to 33.
    let mut c = Case::new(1);
    c.pin_start = vec![0, 1];
    c.node_start = vec![0, 4];
    c.nodes = vec![0, 8, 2, 6];
    c.parents = vec![-1, 0, 1, 2];
    assert_eq!(
        refused(&c),
        "a tree with more nodes than its route buffer holds"
    );
}

#[test]
fn the_check_refuses_more_layers_than_the_kernels_hold() {
    let c = Case::new(1);
    let mut g = c.grid();
    g.layers = MAX_LAYERS + 1;
    assert!(matches!(check(&g, &c.nets()), Err(GpuError::Invalid(_))));
}

type Triples = Vec<(i32, i32, i32)>;

/// The wires of net `n` as (layer, from, to) and its via stacks as (cell, from, to layer).
fn pieces(r: &PatternRoutes, n: usize) -> (Triples, Triples) {
    let at = 2 * n * ROUTE_PER_PIN;
    let used = usize::try_from(r.routes[at]).unwrap_or(0);
    let (mut wires, mut vias) = (Vec::new(), Vec::new());
    for p in r.routes[at + 1..at + used].chunks(2) {
        let (a, b) = (p[0], p[1]);
        if a / 9 == b / 9 {
            wires.push((a / 9, a % 9, b % 9));
        } else {
            vias.push((a % 9, a / 9, b / 9));
        }
    }
    (wires, vias)
}

#[test]
#[ignore = "needs a device and a build with SC_NVCC"]
fn the_second_net_takes_the_other_l_because_the_first_filled_its_edges() {
    // Both layers hold one track per edge. Layer 0 runs along x, so an L from (0, 0) to
    // (2, 2) is a row on layer 0 and a column on layer 1. The first net meets no demand; the
    // second pays the overflow of the first net's edges on its L and takes the other one.
    let c = Case::new(2);
    let r = pattern_route(0, &c.grid(), &c.nets()).unwrap_or_else(|e| panic!("{e}"));
    assert!((r.wire_length - 8.0).abs() < 1e-9, "{}", r.wire_length);
    let (first, _) = pieces(&r, 0);
    let (second, _) = pieces(&r, 1);
    assert_eq!(first.len(), 2);
    assert_eq!(second.len(), 2);
    let cells = |w: &[(i32, i32, i32)]| {
        let mut v: Vec<(i32, i32, i32)> = w.to_vec();
        v.sort_unstable();
        v
    };
    assert_ne!(cells(&first), cells(&second));
    // No edge holds two wires: the overflow cost is that of full edges only, exp(0) each.
    let full = 8.0 * 10.0;
    assert!(r.overflow_cost >= full, "{}", r.overflow_cost);
    assert!(
        r.overflow_cost < full + 12.0 * 10.0 * 0.7,
        "{}",
        r.overflow_cost
    );
    // One net alone, twice: the same routes.
    let one = Case::new(1);
    let a = pattern_route(0, &one.grid(), &one.nets()).unwrap_or_else(|e| panic!("{e}"));
    let b = pattern_route(0, &one.grid(), &one.nets()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(a, b);
    assert_eq!(pieces(&a, 0), pieces(&r, 0));
}

/// Three equal nets from cell (2, 0) to cell (2, 4) of a 5 by 5 grid of two layers, layer 0
/// along x, one track per edge, pins on layer 0, a batch each: the first stage has only the
/// column on layer 1 for each. A cell is `x * 5 + y`.
struct Column {
    weight: Vec<f64>,
    len: Vec<i32>,
    cap: Vec<f32>,
}

const COLUMN_PINS: [i32; 4] = [0, 2, 4, 6];
const COLUMN_BATCHES: [u32; 4] = [0, 1, 2, 3];
const COLUMN_NODES: [i32; 6] = [10, 14, 10, 14, 10, 14];
const COLUMN_PARENTS: [i32; 6] = [-1, 0, -1, 0, -1, 0];

impl Column {
    fn new() -> Column {
        Column {
            weight: vec![10.0; 2],
            len: vec![1; 4],
            cap: vec![1.0; 50],
        }
    }

    fn grid(&self) -> PatternGrid<'_> {
        PatternGrid {
            layers: 2,
            nx: 5,
            ny: 5,
            first_along_x: true,
            unit_wire: 1.0,
            unit_via: 1.0,
            overflow_weight: &self.weight,
            x_len: &self.len,
            y_len: &self.len,
            capacity: &self.cap,
        }
    }
}

fn column_nets() -> PatternNets<'static> {
    PatternNets {
        pin_start: &COLUMN_PINS,
        order: &[0, 1, 2],
        batch_start: &COLUMN_BATCHES,
        node_start: &COLUMN_PINS,
        nodes: &COLUMN_NODES,
        parents: &COLUMN_PARENTS,
    }
}

/// The detour graph of one such net: the root (2, 0); the other pin (2, 4), a candidate for
/// the slot of the root itself and through the nodes (1, 0) and (1, 4), which have no pin
/// (layer 2, cell + 50).
fn column_detour(nets: &[i32]) -> DetourNets<'_> {
    DetourNets {
        nets,
        node_start: &[0, 4],
        nodes: &[10, 5 + 50, 9 + 50, 14],
        slots: &[1, 1, 1, 0],
        parent_start: &[0, 0, 1, 2, 4],
        parents: &[0, 1, 0, 2],
        parent_slot: &[0, 0, 0, 0],
    }
}

fn detour_refused(d: &DetourNets<'_>) -> String {
    match check_detour(d, 2, 5, 5, &mut [0; 3], 1, 3) {
        Err(GpuError::Invalid(s)) => s,
        Ok(_) => "taken".into(),
        Err(e) => format!("{e:?}"),
    }
}

#[test]
fn the_detour_check_orders_the_nodes_by_depth_and_refuses_what_would_leave_a_buffer() {
    let nets = [2];
    let d = column_detour(&nets);
    let f = check_detour(&d, 2, 5, 5, &mut [0; 3], 1, 3).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(f.net, vec![2; 4]);
    assert_eq!(f.slot_start, vec![0, 1, 2, 3, 3]);
    // The pin (2, 4) is below (1, 4), which is below (1, 0): depth 3, not the 1 of its
    // link to the root.
    assert_eq!(f.level, vec![0, 1, 2, 3]);
    assert_eq!(f.level_start, vec![0, 1, 2, 3, 4]);

    let mut later = d;
    later.parents = &[1, 1, 0, 2];
    assert_eq!(
        detour_refused(&later),
        "a parent that is not an earlier node of the net"
    );
    let mut slot = d;
    slot.parent_slot = &[0, 0, 1, 0];
    assert_eq!(
        detour_refused(&slot),
        "a slot that the parent does not have"
    );
    let mut apart = d;
    apart.nodes = &[10, 5 + 50, 8 + 50, 14];
    assert_eq!(
        detour_refused(&apart),
        "a node that shares no row or column with its parent"
    );
    let mut outside = d;
    outside.nodes = &[10, 5 + 50, 9 + 50, 75];
    assert_eq!(
        detour_refused(&outside),
        "a node of a detour graph outside the grid"
    );
    let mut wide = d;
    wide.slots = &[9, 1, 1, 0];
    assert_eq!(
        detour_refused(&wide),
        "a node with 9 slots, the kernels hold 8"
    );
    let mut orphan = d;
    orphan.parent_start = &[0, 0, 0, 2, 4];
    assert_eq!(
        detour_refused(&orphan),
        "the first node of a net, and no other, is without a parent"
    );
    assert_eq!(
        detour_refused(&column_detour(&[3])),
        "a net id outside the nets"
    );
    // The same net in a second batch of one round.
    let mut seen = [0; 3];
    assert!(check_detour(&d, 2, 5, 5, &mut seen, 1, 3).is_ok());
    assert!(matches!(
        check_detour(&d, 2, 5, 5, &mut seen, 1, 3),
        Err(GpuError::Invalid(s)) if s == "a net twice in a detour batch"
    ));
    assert!(check_detour(&d, 2, 5, 5, &mut seen, 2, 3).is_ok());
}

/// The wires of net `n` of the column case as (layer, from, to), ascending.
fn column_wires(r: &PatternRoutes, n: usize) -> Triples {
    let at = 2 * n * ROUTE_PER_PIN;
    let used = usize::try_from(r.routes[at]).unwrap_or(0);
    let mut wires: Triples = r.routes[at + 1..at + used]
        .chunks(2)
        .filter(|p| p[0] / 25 == p[1] / 25)
        .map(|p| (p[0] / 25, p[0] % 25, p[1] % 25))
        .collect();
    wires.sort_unstable();
    wires
}

#[test]
#[ignore = "needs a device and a build with SC_NVCC"]
fn the_second_stage_moves_a_net_off_a_full_column_onto_the_free_one_beside_it() {
    let c = Column::new();
    let open = || {
        let mut s = Session::open(0, &c.grid(), &column_nets()).unwrap_or_else(|e| panic!("{e}"));
        s.pattern().unwrap_or_else(|e| panic!("{e}"));
        s
    };
    // The first stage: every net the column of its pins on layer 1, the cells 10 to 14.
    let first = open().finish().unwrap_or_else(|e| panic!("{e}"));
    for n in 0..3 {
        assert_eq!(column_wires(&first, n), vec![(1, 10, 14)]);
    }
    // Each net crosses the 4 edges of the column, which hold 3 wires on 1 track.
    let mut s = open();
    let view = s.congestion(0, 3).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(view.over, vec![1, 1, 1]);
    assert_eq!(s.congestion(0, 4).map(|v| v.over), Ok(vec![0, 0, 0]));
    assert!((view.worst[11] - 2.0).abs() < 1e-6, "{}", view.worst[11]);
    assert!(view.worst[2].abs() < 1e-6, "{}", view.worst[2]);
    // The last net again: the column beside is free, and two more edges of wire cost less
    // than a third wire on four full edges.
    let nets = [2];
    s.detour(&column_detour(&nets))
        .unwrap_or_else(|e| panic!("{e}"));
    let second = s.finish().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(column_wires(&second, 0), vec![(1, 10, 14)]);
    assert_eq!(column_wires(&second, 1), vec![(1, 10, 14)]);
    assert_eq!(
        column_wires(&second, 2),
        vec![(0, 5, 10), (0, 9, 14), (1, 5, 9)]
    );
    assert!(
        (second.wire_length - 14.0).abs() < 1e-9,
        "{}",
        second.wire_length
    );
    assert!(second.overflow_cost < first.overflow_cost);
    // A net with the graph of its tree alone keeps the column: the root and the pin.
    let mut s = open();
    s.detour(&DetourNets {
        nets: &nets,
        node_start: &[0, 2],
        nodes: &[10, 14],
        slots: &[1, 0],
        parent_start: &[0, 0, 1],
        parents: &[0],
        parent_slot: &[0],
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(
        s.finish().map(|r| column_wires(&r, 2)),
        Ok(vec![(1, 10, 14)])
    );
}
