//! The detour graph of a net for the second stage of the `instantgr` engine, after
//! `net::generate_detours` of the published source of `InstantGR` (Xiao and others, TCAD
//! 2026; BSD-3-Clause, `src/database_cuda.hpp`; the notice is in `THIRD_PARTY.md`).
//!
//! The graph offers the device more shapes per tree edge than the two L shapes of the first
//! stage, and it lets a run of tree nodes on one congested row or column move sideways as a
//! whole:
//!
//! - An edge whose ends share no row or column gets the two L shapes and up to 9 Z shapes in
//!   each direction.
//! - A tree edge is congested when a `GCell` under it holds more demand than capacity on some
//!   layer. Nodes joined by congested edges along one row or column form a region. Each node
//!   of a region gets copies ("mirrors") on up to 9 other rows or columns, chosen so that the
//!   wires that then lead to the region grow by at most 15% of its length; the mirrors of one
//!   row or column are chained, so the route can take the whole region there. The ends of an
//!   edge with a congested L shape each start a region of their own.
//!
//! A node of the graph has child slots, one per child of its tree node; a mirror of a node
//! with a pin has one more, for the pin itself. Each parent link names the slot it is a
//! candidate for.

/// The share of the length of a region by which the wires to it may grow (`ratio` of the
/// source).
const DISPLACE: f32 = 0.15;
/// The most rows or columns a region is offered on each side together (`num_tracks`).
const TRACKS: i32 = 9;
/// One more than the most Z shapes of an edge per direction.
const Z_SHAPES: i32 = 10;
/// No tree node.
const NONE: u32 = u32::MAX;

/// Where the plane is congested: per `GCell` the count of congested `GCell`s before it on its
/// row and on its column.
pub(crate) struct View {
    ny: usize,
    /// At `x * ny + y`: the congested cells `(x', y)` with `x' < x`.
    row: Vec<u32>,
    /// At `x * ny + y`: the congested cells `(x, y')` with `y' < y`.
    col: Vec<u32>,
}

impl View {
    /// `worst` has per cell `x * ny + y` the most demand over the capacity among the layers.
    pub(crate) fn new(worst: &[f32], nx: usize, ny: usize) -> View {
        let mut row = vec![0; nx * ny];
        let mut col = vec![0; nx * ny];
        for x in 0..nx {
            for y in 0..ny {
                let at = x * ny + y;
                if x + 1 < nx {
                    row[at + ny] = row[at] + u32::from(worst[at] > 0.0);
                }
                if y + 1 < ny {
                    col[at + 1] = col[at] + u32::from(worst[at] > 0.0);
                }
            }
        }
        View { ny, row, col }
    }

    fn at(&self, x: i32, y: i32) -> usize {
        usize::try_from(x).unwrap_or(0) * self.ny + usize::try_from(y).unwrap_or(0)
    }

    /// Whether a cell of row `y` from `x0` up to but not with `x1` is congested.
    fn along_x(&self, y: i32, x0: i32, x1: i32) -> bool {
        self.row[self.at(x0.max(x1), y)] > self.row[self.at(x0.min(x1), y)]
    }

    /// Whether a cell of column `x` from `y0` up to but not with `y1` is congested.
    fn along_y(&self, x: i32, y0: i32, y1: i32) -> bool {
        self.col[self.at(x, y0.max(y1))] > self.col[self.at(x, y0.min(y1))]
    }
}

/// The detour graph of one net.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Dag {
    /// The nodes as device cells; the root first.
    pub(crate) nodes: Vec<i32>,
    /// The child slots of each node.
    pub(crate) slots: Vec<i32>,
    /// The first parent of each node and the parent count at the end.
    pub(crate) par_start: Vec<i32>,
    /// The parents: earlier nodes.
    pub(crate) parents: Vec<i32>,
    /// The slot of the parent that each link is a candidate for.
    pub(crate) par_slot: Vec<i32>,
    /// The `GCell`s at the ends of the links, ascending.
    pub(crate) points: Vec<i32>,
}

/// The tree of a net as the graph is built from it.
pub(crate) struct Tree<'a> {
    /// The `GCell`s of the nodes as `x * ny + y`.
    pub(crate) pos: &'a [i32],
    /// The device layer of each node, `layers` for a node without a pin.
    pub(crate) layer: &'a [i32],
    /// The neighbours of each node.
    pub(crate) adj: &'a [Vec<u32>],
}

struct Build {
    dag: Dag,
    xy: Vec<(i32, i32)>,
    plane: i32,
    yn: i32,
    /// The layer of a node without a pin.
    free: i32,
}

impl Build {
    fn create(&mut self, layer: i32, x: i32, y: i32, slots: usize) -> u32 {
        let d = &mut self.dag;
        d.nodes.push(layer * self.plane + x * self.yn + y);
        d.slots.push(int(slots));
        d.par_start.push(int(d.parents.len()));
        self.xy.push((x, y));
        u32::try_from(d.nodes.len() - 1).unwrap_or(NONE)
    }

    /// Makes the newest node a candidate for slot `slot` of `parent`.
    fn connect(&mut self, parent: u32, slot: usize) {
        let (px, py) = self.xy[parent as usize];
        let (cx, cy) = self.xy[self.xy.len() - 1];
        let d = &mut self.dag;
        d.points.push(cx * self.yn + cy);
        d.points.push(px * self.yn + py);
        d.parents.push(int(parent as usize));
        d.par_slot.push(int(slot));
    }

    /// A node without a pin with one slot, a candidate for slot `slot` of `parent`.
    fn bend(&mut self, parent: u32, slot: usize, x: i32, y: i32) -> u32 {
        let n = self.create(self.free, x, y, 1);
        self.connect(parent, slot);
        n
    }
}

fn int(v: usize) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// The regions of one direction: 0 for nodes joined along a row, moved to other rows; 1 for
/// nodes joined along a column, moved to other columns.
struct Regions {
    /// The region of each node as a node of it, towards the first node of the region; -1 for
    /// none.
    of: Vec<i32>,
    /// Per first node of a region: the extent of the region along its row or column.
    range: Vec<(i32, i32)>,
    /// Per first node of a region: the rows or columns of what the region connects to.
    stems: Vec<Vec<i32>>,
}

impl Regions {
    fn find(&mut self, x: u32) -> i32 {
        if x == NONE || self.of[x as usize] < 0 {
            return -1;
        }
        let mut r = self.of[x as usize];
        while self.of[usize::try_from(r).unwrap_or(0)] != r {
            r = self.of[usize::try_from(r).unwrap_or(0)];
        }
        self.of[x as usize] = r;
        r
    }

    fn grow(&mut self, region: i32, stem: i32, along: i32) {
        let r = usize::try_from(region).unwrap_or(0);
        self.stems[r].push(stem);
        self.range[r].0 = self.range[r].0.min(along);
        self.range[r].1 = self.range[r].1.max(along);
    }

    fn displace(&self, region: usize, at: i32) -> i64 {
        self.stems[region]
            .iter()
            .map(|&p| i64::from((p - at).abs()))
            .sum()
    }

    /// The rows or columns offered to the region whose first node is on `original`, without
    /// `original`; `bound` is the count of rows or columns of the grid.
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "a length in GCells, far below 2^24"
    )]
    fn places(&self, region: usize, original: i32, bound: i32) -> Vec<i32> {
        let len = self.range[region].1 - self.range[region].0;
        let most = i64::from((DISPLACE * len as f32) as i32);
        let base = self.displace(region, original);
        let (mut low, mut high) = (original, original);
        while low > 0 && self.displace(region, low - 1) - base <= most {
            low -= 1;
        }
        // The source asks for the place below the one it is about to take.
        while high + 1 < bound && self.displace(region, high - 1) - base <= most {
            high += 1;
        }
        let mut step = 1;
        while (original - low) / (step + 1) + (high - original) / (step + 1) >= TRACKS {
            step += 1;
        }
        low = original - (original - low) / step * step;
        high = original + (high - original) / step * step;
        (0..=(high - low) / step)
            .map(|k| low + k * step)
            .filter(|&p| p != original)
            .collect()
    }
}

/// The node the graph hangs from: the last one a breadth-first walk from all leaves reaches
/// (`select_root_net` of the source).
fn root_of(adj: &[Vec<u32>]) -> u32 {
    let mut queue: std::collections::VecDeque<(u32, u32)> = adj
        .iter()
        .enumerate()
        .filter(|(_, a)| a.len() == 1)
        .map(|(i, _)| (u32::try_from(i).unwrap_or(NONE), NONE))
        .collect();
    let mut seen = vec![false; adj.len()];
    let mut last = 0;
    while let Some((x, from)) = queue.pop_front() {
        last = x;
        if std::mem::replace(&mut seen[x as usize], true) {
            continue;
        }
        queue.extend(
            adj[x as usize]
                .iter()
                .filter(|&&e| e != from)
                .map(|&e| (e, x)),
        );
    }
    last
}

/// Finds the regions of the tree from `root` down (`markCongestion` of the source).
fn regions(t: &Tree<'_>, view: &View, root: u32, yn: i32, free: i32) -> [Regions; 2] {
    let xy = |n: u32| (t.pos[n as usize] / yn, t.pos[n as usize] % yn);
    let mut reg = [0, 1].map(|dir| Regions {
        of: vec![-1; t.pos.len()],
        range: (0..t.pos.len())
            .map(|n| {
                let (x, y) = xy(u32::try_from(n).unwrap_or(0));
                let along = if dir == 1 { y } else { x };
                (along, along)
            })
            .collect(),
        stems: (0..t.pos.len())
            .map(|n| {
                let (x, y) = xy(u32::try_from(n).unwrap_or(0));
                if t.layer[n] < free {
                    vec![if dir == 1 { x } else { y }]
                } else {
                    Vec::new()
                }
            })
            .collect(),
    });
    // (node, parent, next neighbour): the walk of the source, a child at a time.
    let mut stack: Vec<(u32, u32, usize)> = vec![(root, NONE, 0)];
    while let Some(top) = stack.last_mut() {
        let (x, par) = (top.0, top.1);
        let (cx, cy) = xy(x);
        if let Some(&e) = t.adj[x as usize].get(top.2) {
            top.2 += 1;
            if e == par {
                continue;
            }
            let (ex, ey) = xy(e);
            // 1: the edge is straight and congested; 2: an L shape of it is.
            let (dir, kind) = if ex == cx {
                (1, u8::from(view.along_y(cx, cy, ey)))
            } else if ey == cy {
                (0, u8::from(view.along_x(cy, cx, ex)))
            } else if view.along_y(cx, cy, ey) || view.along_y(ex, cy, ey) {
                (1, 2)
            } else if view.along_x(cy, cx, ex) || view.along_x(ey, cx, ex) {
                (0, 2)
            } else {
                (0, 0)
            };
            let r = &mut reg[dir];
            let own = |n: u32| i32::try_from(n).unwrap_or(-1);
            if kind == 1 {
                let target = if x == root {
                    if r.of[e as usize] < 0 {
                        r.of[e as usize] = own(e);
                    }
                    r.find(e)
                } else {
                    if r.of[x as usize] < 0 {
                        r.of[x as usize] = own(x);
                    }
                    r.find(x)
                };
                r.of[e as usize] = target;
                let tr = usize::try_from(target).unwrap_or(0);
                if x != root && tr != e as usize {
                    let moved = r.stems[e as usize].clone();
                    r.stems[tr].extend(moved);
                }
                let of_e = r.range[e as usize];
                r.range[tr].0 = r.range[tr].0.min(of_e.0);
                r.range[tr].1 = r.range[tr].1.max(of_e.1);
            } else if kind == 2 {
                if x != root && r.of[x as usize] < 0 {
                    r.of[x as usize] = own(x);
                }
                if r.of[e as usize] < 0 {
                    r.of[e as usize] = own(e);
                }
            }
            stack.push((e, x, 0));
            continue;
        }
        // Every child is done: what a region meets at its border.
        for (dir, r) in reg.iter_mut().enumerate() {
            let x_region = r.find(x);
            for &e in t.adj[x as usize].iter().filter(|&&e| e != par) {
                let (ex, ey) = xy(e);
                let e_region = r.find(e);
                if x_region == e_region {
                    continue;
                }
                if x_region >= 0 {
                    let (stem, along) = if dir == 1 { (ex, ey) } else { (ey, ex) };
                    r.grow(x_region, stem, along);
                }
                if e_region >= 0 {
                    let (stem, along) = if dir == 1 { (cx, cy) } else { (cy, cx) };
                    r.grow(e_region, stem, along);
                }
            }
        }
        stack.pop();
    }
    reg
}

/// What a tree node hands to its children.
struct Frame {
    x: u32,
    par: u32,
    /// The graph node of the parent, and the slot of it that this node fills.
    par_node: u32,
    slot: usize,
    /// The mirrors of the parent and their rows or columns, per direction.
    mirrors: std::rc::Rc<[Vec<u32>; 2]>,
    places: std::rc::Rc<[Vec<i32>; 2]>,
}

/// A tree node below the root while its part of the graph is built.
struct Spot {
    x: u32,
    cx: i32,
    cy: i32,
    layer: i32,
    /// The neighbours in the tree: one more than the children.
    degree: usize,
}

type Sides<T> = [Vec<T>; 2];

/// The mirrors of the tree node `at` per direction, and their rows or columns: those of its
/// region, each a candidate below the mirror of the parent on the same row or column, or
/// below the parent itself for the first node of a region.
fn mirrors_of(
    b: &mut Build,
    reg: &mut [Regions; 2],
    f: &Frame,
    at: &Spot,
    (xn, yn): (i32, i32),
) -> (Sides<u32>, Sides<i32>) {
    let (px, py) = b.xy[f.par_node as usize];
    let mut mirrors = [Vec::new(), Vec::new()];
    let mut places = [Vec::new(), Vec::new()];
    for (dir, r) in reg.iter_mut().enumerate() {
        let Ok(first) = usize::try_from(r.find(at.x)) else {
            continue;
        };
        let starts = first == at.x as usize;
        places[dir] = if starts {
            let (original, bound) = if dir == 1 { (at.cx, xn) } else { (at.cy, yn) };
            r.places(first, original, bound)
        } else {
            f.places[dir].clone()
        };
        for (k, &place) in places[dir].iter().enumerate() {
            let (mx, my) = if dir == 1 {
                (place, at.cy)
            } else {
                (at.cx, place)
            };
            if !starts {
                let Some(&above) = f.mirrors[dir].get(k) else {
                    continue;
                };
                b.create(b.free, mx, my, at.degree - 1);
                b.connect(above, f.slot);
            } else if mx != px && my != py {
                let corner = b.bend(f.par_node, f.slot, px, my);
                b.bend(f.par_node, f.slot, mx, py);
                b.create(b.free, mx, my, at.degree - 1);
                b.connect(corner + 1, 0);
                b.connect(corner, 0);
            } else {
                b.create(b.free, mx, my, at.degree - 1);
                b.connect(f.par_node, f.slot);
            }
            mirrors[dir].push(u32::try_from(b.xy.len() - 1).unwrap_or(NONE));
        }
    }
    (mirrors, places)
}

/// The graph node of the tree node `at` itself, a candidate below its parent (over the
/// corners of both L shapes and over the Z shapes where they share no row or column) and
/// below the mirrors of a parent whose region ends here.
fn node_of(b: &mut Build, reg: &mut [Regions; 2], f: &Frame, at: &Spot) -> u32 {
    let (px, py) = b.xy[f.par_node as usize];
    let (cx, cy) = (at.cx, at.cy);
    let mut before = Vec::new();
    let mut direct = Vec::new();
    if px != cx && py != cy {
        before.push(b.bend(f.par_node, f.slot, px, cy));
        before.push(b.bend(f.par_node, f.slot, cx, py));
        for along_y in [false, true] {
            let len = if along_y {
                (py - cy).abs()
            } else {
                (px - cx).abs()
            };
            let shapes = Z_SHAPES.min(len);
            for d in 1..shapes {
                let (ax, ay, bx, by) = if along_y {
                    let y = (py * d + cy * (shapes - d)) / shapes;
                    (px, y, cx, y)
                } else {
                    let x = (px * d + cx * (shapes - d)) / shapes;
                    (x, py, x, cy)
                };
                let near = b.bend(f.par_node, f.slot, ax, ay);
                before.push(b.bend(near, 0, bx, by));
            }
        }
    }
    for (dir, r) in reg.iter_mut().enumerate() {
        let par_region = r.find(f.par);
        if par_region < 0 || r.find(at.x) == par_region {
            continue;
        }
        for &m in &f.mirrors[dir] {
            let (mx, my) = b.xy[m as usize];
            if mx != cx && my != cy {
                before.push(b.bend(m, f.slot, mx, cy));
                before.push(b.bend(m, f.slot, cx, my));
            } else {
                direct.push(m);
            }
        }
    }
    let node = b.create(at.layer, cx, cy, at.degree - 1);
    if px == cx || py == cy {
        b.connect(f.par_node, f.slot);
    }
    for &n in &before {
        b.connect(n, 0);
    }
    for &m in &direct {
        b.connect(m, f.slot);
    }
    node
}

/// The detour graph of the tree `t` on a grid of `nx` by `ny` `GCell`s (`dfs_detours` of the
/// source).
pub(crate) fn dag(t: &Tree<'_>, view: &View, nx: usize, ny: usize, layers: usize) -> Dag {
    let (xn, yn, free) = (int(nx), int(ny), int(layers));
    let root = root_of(t.adj);
    let mut reg = regions(t, view, root, yn, free);
    let mut b = Build {
        dag: Dag::default(),
        xy: Vec::new(),
        plane: xn * yn,
        yn,
        free,
    };
    let mut stack = vec![Frame {
        x: root,
        par: NONE,
        par_node: NONE,
        slot: 0,
        mirrors: std::rc::Rc::new([Vec::new(), Vec::new()]),
        places: std::rc::Rc::new([Vec::new(), Vec::new()]),
    }];
    while let Some(f) = stack.pop() {
        let at = Spot {
            x: f.x,
            cx: t.pos[f.x as usize] / yn,
            cy: t.pos[f.x as usize] % yn,
            layer: t.layer[f.x as usize],
            degree: t.adj[f.x as usize].len(),
        };
        let (node, mirrors, places) = if f.x == root {
            let node = b.create(at.layer, at.cx, at.cy, at.degree);
            (node, [Vec::new(), Vec::new()], [Vec::new(), Vec::new()])
        } else {
            let (mirrors, places) = mirrors_of(&mut b, &mut reg, &f, &at, (xn, yn));
            let node = node_of(&mut b, &mut reg, &f, &at);
            // A mirror of a node with a pin reaches the pin through a slot of its own.
            if at.layer < free {
                for &m in mirrors.iter().flatten() {
                    b.create(at.layer, at.cx, at.cy, 0);
                    b.dag.slots[m as usize] = int(at.degree);
                    b.connect(m, at.degree - 1);
                }
            }
            (node, mirrors, places)
        };
        let mirrors = std::rc::Rc::new(mirrors);
        let places = std::rc::Rc::new(places);
        let children: Vec<u32> = t.adj[f.x as usize]
            .iter()
            .copied()
            .filter(|&e| e != f.par)
            .collect();
        for (slot, &e) in children.iter().enumerate().rev() {
            stack.push(Frame {
                x: e,
                par: f.x,
                par_node: node,
                slot,
                mirrors: mirrors.clone(),
                places: places.clone(),
            });
        }
    }
    let mut d = b.dag;
    d.par_start.push(int(d.parents.len()));
    d.points.sort_unstable();
    d.points.dedup();
    d
}

#[cfg(test)]
mod tests;
