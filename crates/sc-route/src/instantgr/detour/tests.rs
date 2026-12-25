//! The detour graph on small trees.

use super::*;

/// The graph of a path of pins on layer 0 through the `GCell`s `at`, on a grid of `nx` by
/// `ny` with 3 layers, where the `GCell`s `full` are congested.
fn path(at: &[(i32, i32)], full: &[(i32, i32)], nx: usize, ny: usize) -> Dag {
    let yn = int(ny);
    let pos: Vec<i32> = at.iter().map(|&(x, y)| x * yn + y).collect();
    let layer = vec![0; at.len()];
    let adj: Vec<Vec<u32>> = (0..at.len())
        .map(|i| {
            let i = u32::try_from(i).unwrap_or(0);
            let mut a = Vec::new();
            if i > 0 {
                a.push(i - 1);
            }
            if (i as usize) + 1 < at.len() {
                a.push(i + 1);
            }
            a
        })
        .collect();
    let mut worst = vec![0.0; nx * ny];
    for &(x, y) in full {
        worst[usize::try_from(x * yn + y).unwrap_or(0)] = 1.0;
    }
    dag(
        &Tree {
            pos: &pos,
            layer: &layer,
            adj: &adj,
        },
        &View::new(&worst, nx, ny),
        nx,
        ny,
        3,
    )
}

/// The `GCell`s of the nodes as (x, y, has a pin).
fn cells(d: &Dag, nx: usize, ny: usize) -> Vec<(i32, i32, bool)> {
    let (plane, yn) = (int(nx * ny), int(ny));
    d.nodes
        .iter()
        .map(|&n| (n % plane / yn, n % yn, n / plane < 3))
        .collect()
}

/// What the device asks of a graph: the root alone has no parent, a parent is an earlier
/// node on the row or column of the node, and its slot exists.
fn well_formed(d: &Dag, nx: usize, ny: usize) {
    let at = cells(d, nx, ny);
    assert_eq!(d.par_start.len(), d.nodes.len() + 1);
    assert_eq!(d.slots.len(), d.nodes.len());
    for i in 0..d.nodes.len() {
        let (a, b) = (
            usize::try_from(d.par_start[i]).unwrap(),
            usize::try_from(d.par_start[i + 1]).unwrap(),
        );
        assert_eq!(i == 0, a == b, "node {i}");
        for k in a..b {
            let p = usize::try_from(d.parents[k]).unwrap();
            assert!(p < i, "node {i} parent {p}");
            assert!(d.par_slot[k] < d.slots[p], "node {i} parent {p}");
            assert!(at[p].0 == at[i].0 || at[p].1 == at[i].1, "node {i}");
        }
    }
}

#[test]
fn the_view_counts_the_congested_gcells_under_a_wire_without_its_far_end() {
    let mut worst = vec![0.0; 12];
    worst[4 + 1] = 0.5; // (1, 1) on a grid of 3 by 4
    let v = View::new(&worst, 3, 4);
    assert!(v.along_x(1, 0, 2));
    assert!(v.along_x(1, 2, 0));
    assert!(v.along_x(1, 1, 2));
    assert!(!v.along_x(1, 0, 1));
    assert!(!v.along_x(0, 0, 2));
    assert!(v.along_y(1, 0, 3));
    assert!(v.along_y(1, 1, 2));
    assert!(!v.along_y(1, 0, 1));
    assert!(!v.along_y(1, 2, 3));
    assert!(!v.along_y(2, 0, 3));
}

#[test]
fn an_edge_off_any_congestion_gets_both_l_shapes_and_the_z_shapes_between_its_ends() {
    // The walk from the leaves ends at the first node, the root. The edge spans 3 columns
    // and 2 rows: two columns and one row lie strictly between its ends.
    let d = path(&[(0, 0), (3, 2)], &[], 8, 8);
    well_formed(&d, 8, 8);
    assert_eq!(
        cells(&d, 8, 8),
        vec![
            (0, 0, true),
            // The corners of the L shapes.
            (0, 2, false),
            (3, 0, false),
            // The Z shapes with a column between the ends: on the row of the root, then of
            // the pin.
            (2, 0, false),
            (2, 2, false),
            (1, 0, false),
            (1, 2, false),
            // The Z shape with the row between.
            (0, 1, false),
            (3, 1, false),
            (3, 2, true),
        ]
    );
    assert_eq!(d.slots, vec![1, 1, 1, 1, 1, 1, 1, 1, 1, 0]);
    // The pin is a candidate behind each corner and behind the far node of each Z shape.
    assert_eq!(d.parents[d.parents.len() - 5..], [1, 2, 4, 6, 8]);
    assert_eq!(d.par_slot, vec![0; d.parents.len()]);
    // A straight edge is one link.
    let d = path(&[(0, 0), (0, 5)], &[], 8, 8);
    assert_eq!(cells(&d, 8, 8), vec![(0, 0, true), (0, 5, true)]);
    assert_eq!(d.parents, vec![0]);
    assert_eq!(d.points, vec![0, 5]);
}

#[test]
fn a_congested_column_of_the_tree_is_offered_on_the_columns_beside_it_as_a_whole() {
    // Three pins on column 4, 30 rows apart in all, with congestion under both edges. The
    // root is the last pin; the two others are one region. Its three connections are on
    // column 4, so a column one away adds 3 to their wires and 15% of 30 allows 4: column 3,
    // and by the rule of the source columns 5 to 7.
    let at = [(4, 0), (4, 15), (4, 30)];
    let d = path(&at, &[(4, 7), (4, 22)], 10, 32);
    well_formed(&d, 10, 32);
    let c = cells(&d, 10, 32);
    assert_eq!(c[0], (4, 30, true));
    assert_eq!(c.len(), 27);
    let columns = [3, 5, 6, 7];
    for (k, &x) in columns.iter().enumerate() {
        // From the root: a corner on its column, one on its row, then the mirror.
        assert_eq!(
            c[1 + 3 * k..4 + 3 * k],
            [(4, 15, false), (x, 30, false), (x, 15, false)]
        );
        // The mirror of the middle pin has a slot for the pin below and one for its own pin.
        assert_eq!(d.slots[3 + 3 * k], 2);
        // The mirror of the first pin hangs below it, with a slot for its pin only.
        assert_eq!(c[18 + k], (x, 0, false));
        assert_eq!(d.slots[18 + k], 1);
        let link = usize::try_from(d.par_start[18 + k]).unwrap();
        assert_eq!(d.parents[link], int(3 + 3 * k));
        assert_eq!(d.par_slot[link], 0);
    }
    // The middle pin itself, then its copy below each mirror.
    assert_eq!(c[13], (4, 15, true));
    assert_eq!(c[14..18], [(4, 15, true); 4]);
    assert_eq!(c[22], (4, 0, true));
    assert_eq!(c[23..27], [(4, 0, true); 4]);
    // No congestion: the tree alone.
    let plain = path(&at, &[], 10, 32);
    assert_eq!(
        cells(&plain, 10, 32),
        vec![(4, 30, true), (4, 15, true), (4, 0, true)]
    );
    // A region too short for its connections to grow stays where it is: 15% of 12 is 1.
    let short = path(&[(4, 0), (4, 6), (4, 12)], &[(4, 3), (4, 9)], 10, 32);
    assert_eq!(short.nodes.len(), 3);
}

#[test]
fn a_node_reached_through_a_congested_l_shape_gets_mirrors_and_its_child_hangs_below_them() {
    // The edge from the root (0, 20) to (6, 10) has a congested column; the node (6, 10)
    // starts a region of its own and its child (6, 0) is outside it.
    let d = path(&[(6, 0), (6, 10), (0, 20)], &[(6, 15)], 12, 24);
    well_formed(&d, 12, 24);
    let c = cells(&d, 12, 24);
    assert_eq!(c[0], (0, 20, true));
    // The last node is the leaf; it is a candidate behind the node above it and behind
    // each of its mirrors, directly where they share its column and over a corner else.
    let leaf = d.nodes.len() - 1;
    assert_eq!(c[leaf], (6, 0, true));
    let mirrors = c
        .iter()
        .filter(|&&(_, y, pin)| y == 10 && !pin)
        .filter(|&&(x, _, _)| x != 0 && x != 6)
        .count();
    assert!(mirrors > 0);
    let links = usize::try_from(d.par_start[leaf + 1] - d.par_start[leaf]).unwrap();
    assert!(links > 1, "{links}");
}
