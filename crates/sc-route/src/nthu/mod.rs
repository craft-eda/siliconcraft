//! The 2D negotiation stage of NTHU-Route 3.0 (`route.global.engine` `nthu`): the nets are
//! routed on a plane whose capacity is summed per direction over the layers, by rip-up and
//! reroute of one two-pin segment at a time, then handed to the layers.
//!
//! Stages, in order:
//! 1. The trees of the estimate become two-pin segments ([`Net`]) on the plane, whose edges
//!    hold the capacity of every layer of their direction ([`plane`]).
//! 2. The initial stage: each segment on the cheaper of its two L shapes, smaller boxes first.
//! 3. The main stage: up to `route.global.nthu_iterations` iterations; each checks every
//!    segment at its own turn in the order of the congested regions and reroutes the ones whose
//!    path crosses an overflowed edge then, the rest of the net a free source and sink; the
//!    box margin starts at `route.global.nthu_box` and grows by 1 per iteration; after each
//!    iteration the two-pin set of each changed net is rebuilt from the edges it occupies. The
//!    stage ends at overflow zero, when the overflow in tracks falls to
//!    `route.global.nthu_switch`, or at a plateau: the least overflow fell by less than
//!    `route.global.nthu_plateau` of its value over the last half of the iterations ([`plateau`]),
//!    judged only from the iteration where the cost of a bend is 0 ([`plane::bend_cost`]).
//! 4. The refinement stage: at most `route.global.nthu_refine_iterations` iterations; each
//!    checks the segments that cross overflow, the most overflow and then the larger box first,
//!    at the cost of 1 per full edge, by monotonic routing and then the maze in a box that
//!    starts at `route.global.nthu_refine_box` and grows by `route.global.nthu_refine_expand`,
//!    then rebuilds the two-pin sets of the nets it changed. It ends earlier after
//!    `route.global.nthu_refine_patience` iterations without a lower overflow.
//! 5. The layer assignment (`assign.rs`), which gives the routes and the demand of the 3D grid.
//!
//! **Parallelism.** The trees (the estimate), the plane's inputs and the parts of an iteration
//! that depend on no commit order run in parallel (`par.rs`): the cost and history of every edge,
//! the list of the segments and its order, the scan for the edges of a congested region, the
//! tables of the regions, the segments of a region and their order, the list of the refinement
//! stage, and the rebuild of the two-pin sets (the sets and their changes per net, then the
//! cost of the touched edges). The reroute of the segments of an iteration is serial (each
//! reads the demand the earlier ones left), as are the growth of the regions (a rectangle that
//! covers the tile of a later edge skips it), the sums of the region tables (floats, built by
//! one recurrence), the overflow scan (a float sum in edge order), the apply of the rebuild
//! (the edges a net gains or loses) and the layer assignment. The regions of a group are found
//! on the plane the groups before it left. The result does not depend on the thread count. The
//! serial part grows with the design: a known departure, named on the design page.
//!
//! **Memory.** The plane holds 2 edges per tile (capacity 8 bytes, demand 4, history 4, cost
//! 8), 6 search states per tile (16 bytes each: 3 for the search from the sources, 3 for the
//! search from the sinks), 4 bytes per tile for the sinks and per segment its route tiles (4
//! bytes each); it is sized by the design, as the demand map is.

pub mod assign;
mod par;
pub mod plane;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_kernel::{Job, try_map};

use crate::codes::NET_COUNT;
use crate::grid::{DemandMap, GIdx};
use crate::negotiate::{IterStat, MainEnd, MazeStore, NegotiationReport, Stop};
use crate::router::PatternRouter;
use plane::{Faults, Net, Plane, Tile, Tp};

/// The engine of `route.global`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Engine {
    /// 3D rip-up and reroute of whole nets by maze ([`crate::negotiate`]).
    #[default]
    Maze,
    /// The 2D negotiation of NTHU-Route 3.0 with a layer assignment after it.
    Nthu,
    /// The pattern routing of `InstantGR` on a GPU ([`crate::instantgr`]).
    Instantgr,
}

/// The settings of the stage (knobs `route.global.nthu_*`).
#[derive(Clone, Copy, Debug)]
pub struct NthuSettings {
    /// The most iterations of the main stage.
    pub iterations: u32,
    /// The overflow in tracks at or below which the main stage ends.
    pub switch_tracks: f64,
    /// The box margin of iteration 1, in `GCell`s.
    pub box_base: usize,
    /// The most iterations of the refinement stage.
    pub refine_iterations: u32,
    /// The box margin of the first iteration of the refinement stage, in `GCell`s.
    pub refine_box: usize,
    /// The growth of the box margin per iteration of the refinement stage, in `GCell`s.
    pub refine_expand: usize,
    /// The share of the least overflow at half the iterations by which it must fall over the
    /// other half for the main stage to go on, 0 for none.
    pub plateau: f64,
    /// The iterations of the refinement stage without a lower overflow after which it ends, 0
    /// for none.
    pub patience: u32,
}

/// Whether the least overflow fell by less than `share` of its value over the last half of the
/// iterations: `floor[j]` is the least overflow after `j` iterations (`floor[0]` the initial
/// stage), so there are `floor.len() - 1` iterations. A rule on ratios, so the same on a design
/// of any size.
#[must_use]
pub fn plateau(floor: &[f64], share: f64) -> bool {
    let k = floor.len() - 1;
    if share <= 0.0 || k < 2 {
        return false;
    }
    let then = floor[k / 2];
    then - floor[k] < share * then
}

/// Appends the overflow after an iteration to `floor`, the least overflow after each iteration.
pub fn push_floor(floor: &mut Vec<f64>, tracks: f64) {
    let last = floor.last().copied().unwrap_or(f64::INFINITY);
    floor.push(tracks.min(last));
}

/// The count of refinement iterations without a lower overflow.
#[derive(Clone, Copy, Debug)]
pub struct Idle {
    least: f64,
    idle: u32,
}

impl Idle {
    /// The count at the overflow `tracks` of the state the main stage left.
    #[must_use]
    pub fn new(tracks: f64) -> Idle {
        Idle {
            least: tracks,
            idle: 0,
        }
    }

    /// Counts an iteration that ended at `tracks`: a lower overflow than the least so far resets
    /// the count, any other raises it.
    pub fn step(&mut self, tracks: f64) {
        if tracks < self.least {
            (self.least, self.idle) = (tracks, 0);
        } else {
            self.idle += 1;
        }
    }

    /// Whether `patience` iterations in a row gave no lower overflow; 0 never stalls.
    #[must_use]
    pub fn stalled(&self, patience: u32) -> bool {
        patience > 0 && self.idle >= patience
    }
}

/// The net of a tree: the nodes by `GCell` with the pins first (distinct `GCell`s), the edges
/// between distinct `GCell`s once, as segments with no route yet. A net with fewer than two
/// pin `GCell`s needs none.
fn net_of(cells: &[(GIdx, GIdx)], edges: &[[u32; 2]], pins: usize, nx: usize) -> Net {
    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
    let tile = |c: (GIdx, GIdx)| (usize::from(c.1) * nx + usize::from(c.0)) as Tile;
    let mut nodes: Vec<Tile> = Vec::new();
    let mut of = vec![0_usize; cells.len()];
    let mut place = |k: usize, c: (GIdx, GIdx), nodes: &mut Vec<Tile>| {
        let t = tile(c);
        of[k] = nodes.iter().position(|&n| n == t).unwrap_or_else(|| {
            nodes.push(t);
            nodes.len() - 1
        });
    };
    for (k, &c) in cells.iter().enumerate().take(pins.min(cells.len())) {
        place(k, c, &mut nodes);
    }
    let npins = nodes.len();
    if npins < 2 {
        return Net::default();
    }
    for (k, &c) in cells.iter().enumerate().skip(pins) {
        place(k, c, &mut nodes);
    }
    // Merging nodes of one `GCell` can close a cycle; a segment that joins two nodes already
    // joined is left out, so the segments form a tree on the nodes.
    let mut root: Vec<usize> = (0..nodes.len()).collect();
    let find = |root: &mut Vec<usize>, mut x: usize| {
        while root[x] != x {
            root[x] = root[root[x]];
            x = root[x];
        }
        x
    };
    let mut tps: Vec<Tp> = Vec::new();
    for &[a, b] in edges {
        let (a, b) = (of[a as usize], of[b as usize]);
        let (ra, rb) = (find(&mut root, a), find(&mut root, b));
        if ra == rb {
            continue;
        }
        root[ra] = rb;
        tps.push(Tp {
            a,
            b,
            route: Vec::new(),
        });
    }
    Net { npins, nodes, tps }
}

fn stat(k: u32, o: &plane::Overflow, rerouted: u64, refine: bool, pitch: u64) -> IterStat {
    let unit = f64::from(1_u32 << TRACK_FRAC_BITS);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "tracks of overflow in the units of the report"
    )]
    IterStat {
        iteration: k,
        overflow: (o.tracks * unit) as i128,
        overflowed: o.edges,
        max_overflow: (o.max * unit) as i64,
        demand: o.wire * pitch,
        refine,
        rerouted,
        ..IterStat::default()
    }
}

/// The main stage: the iterations from the plane as the initial stage left it, with `o` its
/// overflow, until none is left, the threshold or the plateau. Returns the iterations run, what
/// ended the stage (`None` when it ran to its bound or had nothing to do) and the overflow.
fn main_stage(
    plane: &mut Plane,
    job: &Job,
    live: &Live,
    s: &NthuSettings,
    pitch: u64,
    iters: &mut Vec<IterStat>,
    mut o: plane::Overflow,
) -> Result<(u32, Option<MainEnd>, plane::Overflow), Diagnostic> {
    let mut main_end = None;
    let mut ran = 0_u32;
    let mut floor = vec![o.tracks];
    for it in 1..=s.iterations {
        if o.edges == 0 {
            break;
        }
        let _iteration = live.phase("iteration");
        let dexp = s.box_base + (it as usize - 1);
        let r = {
            let _maze = live.phase("maze");
            plane.iterate(it, dexp)
        };
        {
            let _merge = live.phase("merge");
            plane.rebuild(&r.dirty)?;
        }
        ran = it;
        o = {
            let _scan = live.phase("scan");
            plane.overflow()
        };
        iters.push(stat(it, &o, r.rerouted, false, pitch));
        job.charge(r.rerouted.saturating_add(1))?;
        if o.edges > 0 && o.tracks <= s.switch_tracks {
            main_end = Some(MainEnd::Threshold);
            break;
        }
        push_floor(&mut floor, o.tracks);
        // The cost of a bend falls over the first iterations and pushes the overflow up when it
        // reaches 0, so the plateau is judged only once the schedule has settled.
        if o.edges > 0 && plane::bend_cost(it) == 0.0 && plateau(&floor, s.plateau) {
            main_end = Some(MainEnd::Plateau);
            break;
        }
    }
    Ok((ran, main_end, o))
}

impl PatternRouter {
    /// The 2D stage in place of the maze stage of [`PatternRouter::negotiate`]: the plane, the
    /// stages of the module docs, the layer assignment, the routes in the maze store and the
    /// demand in `cur`.
    ///
    /// # Errors
    /// A spent budget or a cancel.
    pub(crate) fn negotiate_nthu(
        &mut self,
        job: &Job,
        live: &Live,
        main_end_hook: &mut dyn FnMut(&MazeStore, &[u8]),
    ) -> Result<(), Diagnostic> {
        let (staged, end_after_main) = (self.stages.keep_tries, self.stages.end_after_main);
        if self.stages.start_refine {
            return Err(Diagnostic::new(
                NET_COUNT,
                "the nthu engine keeps a 2D plane and cannot start at the refinement stage",
            ));
        }
        let neg = self.p.negotiation.clone();
        let s = neg.nthu;
        let grid = &self.p.grid;
        let nt = grid.tiles().len();
        let (mut plane, pitch) = self.build_plane()?;
        plane.initial();
        let o = plane.overflow();
        let mut iters = vec![stat(0, &o, 0, false, pitch)];
        let (ran, mut main_end, mut o) =
            main_stage(&mut plane, job, live, &s, pitch, &mut iters, o)?;
        if o.edges > 0 && main_end.is_none() {
            main_end = Some(MainEnd::Bound);
        }
        if staged && o.edges > 0 {
            // The routes of the plane as the main stage leaves it, on layers.
            let at = DemandMap::new(grid.layers(), nt);
            let store = assign::assign(&self.p.grid, &plane, self.p.pin_layer, &at, self.p.window)?;
            main_end_hook(&store, &[]);
        }
        let mut k = ran;
        let mut idle = Idle::new(o.tracks);
        for r in 0..s.refine_iterations {
            if o.edges == 0 || end_after_main || idle.stalled(s.patience) {
                break;
            }
            k += 1;
            let _iteration = live.phase("iteration");
            let dexp = s.refine_box + s.refine_expand * r as usize;
            let round = {
                let _maze = live.phase("maze");
                plane.refine(dexp)?
            };
            o = {
                let _scan = live.phase("scan");
                plane.overflow()
            };
            iters.push(stat(k, &o, round.rerouted, true, pitch));
            job.charge(round.rerouted.saturating_add(1))?;
            idle.step(o.tracks);
        }
        // Whether the loop ended on the patience or on its last iteration.
        let stalled = o.edges > 0 && idle.stalled(s.patience);
        let cur = DemandMap::new(grid.layers(), nt);
        self.maze = assign::assign(&self.p.grid, &plane, self.p.pin_layer, &cur, self.p.window)?;
        self.cur = cur;
        self.cur.check()?;
        let (scan, _) = self.scan(None)?;
        let vias = self.totals()?.vias;
        iters.push(IterStat {
            iteration: k + 1,
            overflow: scan.overflow,
            overflowed: scan.overflowed,
            max_overflow: scan.max,
            demand: scan.demand,
            vias,
            refine: !end_after_main,
            ..IterStat::default()
        });
        let best = u32::try_from(iters.len() - 1).unwrap_or(u32::MAX);
        let stop = if scan.overflowed == 0 {
            Stop::Clean
        } else if stalled {
            Stop::Stall
        } else {
            Stop::Bound
        };
        self.report = Some(NegotiationReport {
            iterations: iters,
            best,
            stop,
            main_end: if stop == Stop::Clean { None } else { main_end },
            engine: Engine::Nthu,
        });
        Ok(())
    }
    /// The plane of the nets the router holds (the capacity of the layers of a direction summed
    /// per edge, the trees of the estimate as segments) and the length of a tile in DBU, which
    /// the report counts the wire length of the plane in.
    fn build_plane(&self) -> Result<(Plane, u64), Diagnostic> {
        let grid = &self.p.grid;
        let (nx, ny) = (grid.tiles().nx(), grid.tiles().ny());
        let nt = nx * ny;
        let cap = grid.cap();
        let (mut hcap, mut vcap) = (vec![0.0_f64; nt], vec![0.0_f64; nt]);
        let unit = f64::from(1_u32 << TRACK_FRAC_BITS);
        for l in 0..grid.layers() {
            let sum = if grid.horizontal(l) {
                &mut hcap
            } else {
                &mut vcap
            };
            for (t, c) in sum.iter_mut().enumerate() {
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let tile = t as sc_grid::Tile;
                *c += f64::from(cap.tracks(l, tile)) / unit;
            }
        }
        // The wire length of the plane is in tiles; the report counts DBU, as the 3D scan does.
        let [ax, ay] = grid.tiles().axis();
        let pitch = u64::try_from(ax.len(0).min(ay.len(0))).unwrap_or(1);
        let ids: Vec<usize> = (0..self.nets.div_ceil(crate::router::NET_GRAIN)).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut out = Vec::new();
            let mut cells = Vec::new();
            let lo = c * crate::router::NET_GRAIN;
            for net in lo..(lo + crate::router::NET_GRAIN).min(self.nets) {
                out.push(
                    self.with_first(net, &mut cells, |t, _| net_of(t.cells, t.edges, t.pins, nx)),
                );
            }
            Ok(out)
        })?;
        let nets: Vec<Net> = parts.into_iter().flatten().collect();
        Ok((
            Plane::new(nx, ny, &hcap, &vcap, nets, Faults::default()),
            pitch,
        ))
    }
}
