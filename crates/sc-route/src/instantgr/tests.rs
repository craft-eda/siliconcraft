//! The host side of the engine without a device: trees per `GCell`, batches and the routes.

use super::*;

#[test]
fn nodes_of_one_gcell_merge_and_an_edge_that_closes_a_cycle_is_dropped() {
    // Pins in (0, 0), (2, 0) and (2, 2); two Steiner nodes share (2, 0) with a pin. On a grid
    // of 3 rows a cell is `x * 3 + y`.
    let cells = [(0, 0), (2, 0), (2, 2), (2, 0), (2, 0)];
    // The edge (2, 0)-(2, 2) twice through different nodes, and a long edge that closes the
    // triangle.
    let edges = [[0, 3], [3, 4], [4, 2], [1, 2], [0, 2]];
    // The pin in (2, 0) is on layer 1.
    let t = cell_tree(&cells, &edges, &[0, 1, 2], 3).unwrap_or_default();
    assert_eq!(t.pos, vec![0, 6, 8]);
    assert_eq!(t.layer, vec![0, 1, 2]);
    // Two pins in one GCell: the node is on the higher layer.
    let both = [(0, 0), (2, 0), (2, 0)];
    let t2 = cell_tree(&both, &[[0, 1], [1, 2]], &[0, 1, 4], 3).unwrap_or_default();
    assert_eq!(t2.layer, vec![0, 4]);
    assert_eq!(t.adj, vec![vec![1], vec![0, 2], vec![1]]);
    assert_eq!(t.hpwl, 4);
    // A net inside one GCell has no tree.
    assert_eq!(cell_tree(&[(1, 1), (1, 1)], &[[0, 1]], &[0, 0], 3), None);
    // A Steiner node alone in its GCell is a node without a pin.
    let t = cell_tree(&[(0, 0), (2, 2), (0, 2)], &[[0, 2], [2, 1]], &[0, 0], 3).unwrap_or_default();
    assert_eq!(t.pos, vec![0, 2, 8]);
    assert_eq!(t.layer, vec![0, -1, 0]);
}

fn two_pin(a: (GIdx, GIdx), b: (GIdx, GIdx), ny: usize) -> CellTree {
    cell_tree(&[a, b], &[[0, 1]], &[0, 3], ny).unwrap_or_default()
}

#[test]
fn a_batch_holds_no_two_nets_whose_shapes_could_share_a_gcell() {
    let ny = 8;
    let trees = [
        two_pin((0, 0), (3, 3), ny),
        // Its node (2, 2) is inside the box of the first but on none of its L shapes; its
        // corner (2, 3) is on one.
        two_pin((2, 2), (5, 3), ny),
        // Far from both.
        two_pin((6, 6), (7, 7), ny),
        // Its node (4, 0) is beside the corner (3, 0) of the first.
        two_pin((4, 0), (4, 1), ny),
    ];
    let b = batches(8, ny, &[0, 1, 2, 3], &trees);
    assert_eq!(b, vec![vec![0, 2], vec![1, 3]]);
    // The order decides: the second net first, and the first no longer fits beside it.
    let b = batches(8, ny, &[1, 0, 2, 3], &trees);
    assert_eq!(b, vec![vec![1, 2, 3], vec![0]]);
}

#[test]
fn the_flat_trees_follow_the_batches_with_parents_before_children() {
    let ny = 4;
    // A path (0, 0) - (0, 2) - (3, 2) whose middle node has no pin, and a two-pin net.
    let path =
        cell_tree(&[(0, 0), (3, 2), (0, 2)], &[[0, 2], [2, 1]], &[0, 9], ny).unwrap_or_default();
    let trees = [path, two_pin((1, 1), (2, 1), ny)];
    // Device layer 0 is layer 1 of the grid, and the device has 3 layers.
    let f = Flat::new(vec![7, 9], &trees, &[vec![1], vec![0]], 16, 1, 3, 8);
    assert_eq!(f.order, vec![1, 0]);
    assert_eq!(f.batch_start, vec![0, 1, 2]);
    assert_eq!(f.node_start, vec![0, 2, 5]);
    // A pin of layer 0, below the device, is on device layer 0; one of layer 3 on device
    // layer 2 (cell + 32); one of layer 9, above the device, on its top layer; the node
    // without a pin on layer 3 (cell + 48).
    assert_eq!(f.nodes, vec![5, 9 + 32, 0, 2 + 48, 14 + 32]);
    assert_eq!(f.parents, vec![-1, 0, -1, 0, 1]);
    // A net of two pins and three nodes writes at most 25 entries: one slot of 27.
    assert_eq!(f.pin_start, vec![0, 2, 4]);
    assert_eq!(f.owner, vec![7, 9]);
}

#[test]
fn the_routes_of_the_device_become_runs_and_vias_on_the_layers_of_the_grid() {
    // A 4 by 4 grid, device layer 0 is layer 1 of the grid. A cell is `l * 16 + x * 4 + y`.
    let cell = |l: i32, x: i32, y: i32| l * 16 + x * 4 + y;
    let r = [
        // A via stack over two levels at (0, 0).
        cell(0, 0, 0),
        cell(2, 0, 0),
        // A row on device layer 0 from x = 3 to 0, given backwards.
        cell(0, 3, 1),
        cell(0, 0, 1),
        // Two columns of device layer 1 that touch: one run.
        cell(1, 2, 0),
        cell(1, 2, 2),
        cell(1, 2, 2),
        cell(1, 2, 3),
        // A piece inside one cell is no wire.
        cell(1, 1, 1),
        cell(1, 1, 1),
    ];
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    wires_of(&r, 4, 4, 1, &mut runs, &mut vias);
    assert_eq!(
        runs,
        vec![
            GridRun {
                layer: 1,
                line: 1,
                lo: 0,
                hi: 3
            },
            GridRun {
                layer: 2,
                line: 2,
                lo: 0,
                hi: 3
            },
        ]
    );
    assert_eq!(
        vias,
        vec![
            GVia {
                layer: 1,
                x: 0,
                y: 0
            },
            GVia {
                layer: 2,
                x: 0,
                y: 0
            }
        ]
    );
}
