//! The flows of the repair besides the grid of clips, and the growth of the clips: the rules of
//! the detailed router of the reference flow, from its implementation in `OpenROAD` at the
//! pinned commit (`src/drt/src/dr/FlexDR.cpp`, `FlexDRFlow.cpp`, `FlexDR_maze.cpp`;
//! `docs/references.toml` key `openroad-drt-dr`).
//!
//! - [`FlowState`]: which flow an iteration runs (`FlexDRFlow::determineNextFlow`). With at most
//!   [`STUBBORN_MAX_MARKERS`] violations left and a row that does not rip every net, an iteration
//!   after one that changed something runs the clips of the guides, the next the stubborn clips,
//!   and then none until the row changes or an iteration changes something.
//! - [`ClipGrowth`]: the size of the clips of the rows that do not rip every net grows by 2 per
//!   iteration in which a clip was congested and falls by 0.2 otherwise (`FlexDR::main`).
//! - [`congested`]: the congestion of one clip, from the crossings of its edges
//!   (`FlexDRWorker::identifyCongestionLevel`).
//! - [`guide_boxes`], [`merge_same_direction`]: the clips of the guides flow
//!   (`FlexDR::guideTilesFlow`, `getOffGuideWorkerBoxes`).
//! - [`merge_markers`], [`expand_markers`], [`COST_FACTORS`]: the clips of the stubborn flow
//!   (`stubborn_tiles::mergeBoxes`, `expandBoxes`, `FlexDR::stubbornTilesFlow`).
//! - [`worker_batches`], [`best_per_id`]: which clips run together and which result of a worker
//!   is kept (`getWorkerBatchesBoxes`).
//!
//! Every function is a pure function over the data it is given, so the clips of a flow can be
//! built and run in parallel; the order of every list is the order of the reference.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use craft_core::geom::{Point, Rect};

use super::GWire;
use super::prep::cell_of;
use super::strategy::Row;

/// The most violations at which the flows of the guides and the stubborn clips run
/// (`STUBBORN_FLOW_VIOLATION_THRESHOLD`, `FlexDR.h`).
pub const STUBBORN_MAX_MARKERS: usize = 100;
/// The most the clips of a row grow (`MAX_CLIPSIZE_INCREASE`, `drt-global.h`).
pub const MAX_CLIP_GROWTH: u32 = 18;
/// The share of crossed tracks at which a clip is congested (`CONGESTION_THRESHOLD`,
/// `drt-global.h`).
pub const CONGESTION_THRESHOLD: f32 = 0.4;
/// The lowest routing layer (0 is the lowest) whose crossings count for the congestion of a clip
/// (`if (z < 4) continue;` in `identifyCongestionLevel`). The index counts every routing layer of
/// the technology from its lowest one, as the grid of the reference does whatever its routing
/// range is: the layers of the range count from the number of technology routing layers below it.
pub const CONGESTION_MIN_LAYER: usize = 4;
/// The iterations whose clips measure their congestion (`getDRIter() >= 7 && <= 30`).
pub const CONGESTION_ITERATIONS: std::ops::RangeInclusive<u32> = 7..=30;
/// The size of a clip of the stubborn flow in `GCell`s, less one (`6 - box.dx()`).
const STUBBORN_SPAN: i32 = 6;
/// The most a cluster of markers spans in `GCell`s, less one (`merge_box.dx() > 4`).
const MERGE_SPAN: i32 = 4;
/// The distance two clips of one batch keep, in DBU (`MTSAFEDIST`, `drt-global.h`).
pub const BATCH_DISTANCE: i32 = 2000;
/// The factors the shape cost and the marker cost take in the stubborn flow, in the order the
/// reference builds its workers: the cost, half of it, twice it (`stubbornTilesFlow`).
pub const COST_FACTORS: [(Factor, Factor); 9] = [
    (Factor::One, Factor::One),
    (Factor::One, Factor::Half),
    (Factor::One, Factor::Twice),
    (Factor::Half, Factor::One),
    (Factor::Half, Factor::Half),
    (Factor::Half, Factor::Twice),
    (Factor::Twice, Factor::One),
    (Factor::Twice, Factor::Half),
    (Factor::Twice, Factor::Twice),
];

/// A factor of a cost.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Factor {
    /// The cost.
    One,
    /// Half of it, rounded down (integer division).
    Half,
    /// Twice it.
    Twice,
}

impl Factor {
    /// The cost with the factor.
    #[must_use]
    pub fn of(self, cost: u32) -> u32 {
        match self {
            Self::One => cost,
            Self::Half => cost / 2,
            Self::Twice => cost.saturating_mul(2),
        }
    }
}

/// The flow of an iteration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The clips of the grid of the row.
    Optimization,
    /// The clips of the guides that meet a violation.
    Guides,
    /// The clips around the clusters of violations, each with nine pairs of costs.
    Stubborn,
    /// Nothing runs.
    Skip,
}

impl Flow {
    /// The name of the flow, as the report spells it.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Optimization => "optimization",
            Self::Guides => "guides tiles",
            Self::Stubborn => "stubborn tiles",
            Self::Skip => "skip",
        }
    }
}

/// The columns of a row that the flow compares between two iterations (`SearchRepairArgs`
/// without its size and offset).
type Key = (u32, u32, u32, u32, u64, super::strategy::RipUp);

fn key_of(row: &Row) -> Key {
    (
        row.maze_end_iter,
        row.drc_cost,
        row.marker_cost,
        row.fixed_cost,
        row.decay.to_bits(),
        row.mode,
    )
}

/// The state that picks the flow of each iteration (`FlexDRFlow`).
#[derive(Clone, Debug)]
pub struct FlowState {
    current: Flow,
    effective: bool,
    last: Option<Key>,
}

impl Default for FlowState {
    fn default() -> Self {
        Self::new()
    }
}

impl FlowState {
    /// The state before the first iteration: the last iteration counts as effective.
    #[must_use]
    pub fn new() -> FlowState {
        FlowState {
            current: Flow::Optimization,
            effective: true,
            last: None,
        }
    }

    /// The flow of the iteration of `row` with `violations` left (`determineNextFlow`).
    pub fn next(&mut self, violations: usize, row: &Row) -> Flow {
        self.current =
            if violations > STUBBORN_MAX_MARKERS || row.mode == super::strategy::RipUp::All {
                Flow::Optimization
            } else if self.effective || self.last != Some(key_of(row)) {
                Flow::Guides
            } else if self.current == Flow::Guides {
                Flow::Stubborn
            } else {
                Flow::Skip
            };
        self.last = Some(key_of(row));
        self.current
    }

    /// The state as plain values for a saved row: the flow code and whether the last iteration
    /// was effective. The row the state was last asked for is not in it; the loader gives it.
    #[must_use]
    pub fn parts(&self) -> (u8, bool) {
        let code = match self.current {
            Flow::Optimization => 0,
            Flow::Guides => 1,
            Flow::Stubborn => 2,
            Flow::Skip => 3,
        };
        (code, self.effective)
    }

    /// The state after the iteration of `last` (`None` before the first), from [`Self::parts`].
    /// `None` for a flow code that is none.
    #[must_use]
    pub fn from_parts((code, effective): (u8, bool), last: Option<&Row>) -> Option<FlowState> {
        let current = match code {
            0 => Flow::Optimization,
            1 => Flow::Guides,
            2 => Flow::Stubborn,
            3 => Flow::Skip,
            _ => return None,
        };
        Some(FlowState {
            current,
            effective,
            last: last.map(key_of),
        })
    }

    /// Records whether the last iteration of the guides or the stubborn flow changed the count
    /// of a clip it wrote back (`setLastIterationEffective`). The other flows leave it as it was.
    pub fn set_effective(&mut self, effective: bool) {
        self.effective = effective;
    }
}

/// The growth of the clips of the rows that do not rip every net.
#[derive(Clone, Copy, Debug, Default)]
pub struct ClipGrowth {
    /// `clipSizeInc_`.
    inc: f32,
    /// `increaseClipsize_`.
    increase: bool,
}

impl ClipGrowth {
    /// The state as plain values for a saved row: the bits of the increment and the flag.
    #[must_use]
    pub fn parts(self) -> (u32, bool) {
        (self.inc.to_bits(), self.increase)
    }

    /// The state of [`Self::parts`].
    #[must_use]
    pub fn from_parts((inc, increase): (u32, bool)) -> ClipGrowth {
        ClipGrowth {
            inc: f32::from_bits(inc),
            increase,
        }
    }

    /// The size of the clips of the iteration of `row`. Call it once per iteration, before the
    /// clips run.
    pub fn size(&mut self, row: &Row) -> u32 {
        if row.mode == super::strategy::RipUp::All {
            return row.size;
        }
        if self.increase {
            self.inc += 2.0;
        } else {
            self.inc = (self.inc - 0.2f32).max(0.0);
        }
        // `round` of C++ rounds halves away from zero, as `f32::round` does.
        #[allow(
            clippy::cast_sign_loss,
            clippy::cast_possible_truncation,
            reason = "the value is at least 0 and small"
        )]
        let grown = (self.inc.round() as u32).min(MAX_CLIP_GROWTH);
        row.size + grown
    }

    /// An iteration of the optimization flow starts: no clip was congested yet.
    pub fn start(&mut self) {
        self.increase = false;
    }

    /// A clip of the iteration was congested.
    pub fn note(&mut self, congested: bool) {
        self.increase |= congested;
    }
}

/// A net of a clip that crosses the edge of the clip on a layer, in the direction of the layer:
/// the access points of the boundary pins of the clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Crossing {
    /// The net, any number that is the same for the same net.
    pub net: u32,
    /// The routing layer, 0 the lowest.
    pub layer: usize,
    /// The crossing is at the high edge of the clip (the top for a layer of vertical wires, the
    /// right for one of horizontal wires), not at the low edge.
    pub high: bool,
}

/// Whether a clip is congested: the nets that cross both of its edges count their crossings per
/// layer (the layers from [`CONGESTION_MIN_LAYER`] up, `below` routing layers of the technology
/// lying under the range of `tracks`) and a layer is congested when the share of
/// its tracks that the crossings of one edge take is [`CONGESTION_THRESHOLD`] or more.
/// `tracks[l]` is the number of tracks the clip holds across the wires of layer `l` (the width of
/// the clip over the pitch, rounded down), `None` for a layer without tracks. A layer with no
/// tracks and crossings is congested (the share is infinite), one with none is not (the share is
/// not a number), as the division of the reference does.
#[must_use]
pub fn congested(crossings: &[Crossing], tracks: &[Option<u32>], below: usize) -> bool {
    let mut low: BTreeSet<u32> = BTreeSet::new();
    let mut high: BTreeSet<u32> = BTreeSet::new();
    for c in crossings {
        if c.high { &mut high } else { &mut low }.insert(c.net);
    }
    let both: BTreeSet<u32> = low.intersection(&high).copied().collect();
    let mut at_low = vec![0u32; tracks.len()];
    let mut at_high = vec![0u32; tracks.len()];
    for c in crossings {
        if c.layer + below < CONGESTION_MIN_LAYER
            || c.layer >= tracks.len()
            || !both.contains(&c.net)
        {
            continue;
        }
        if c.high {
            at_high[c.layer] += 1;
        } else {
            at_low[c.layer] += 1;
        }
    }
    for (l, t) in tracks.iter().enumerate() {
        let Some(t) = t else {
            continue;
        };
        #[allow(
            clippy::cast_precision_loss,
            reason = "counts of tracks, far below 2^24; the division is that of the reference"
        )]
        let share = |n: u32| n as f32 / *t as f32;
        let worst = share(at_low[l]).max(share(at_high[l]));
        if worst >= CONGESTION_THRESHOLD {
            return true;
        }
    }
    false
}

/// Whether two rectangles share a point (edges touching count, as `odb::Rect::intersects`).
fn meet(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

fn merged(a: Rect, b: Rect) -> Rect {
    Rect {
        lo: Point {
            x: a.lo.x.min(b.lo.x),
            y: a.lo.y.min(b.lo.y),
        },
        hi: Point {
            x: a.hi.x.max(b.hi.x),
            y: a.hi.y.max(b.hi.y),
        },
    }
}

/// The rectangle of a straight run of the guide of a net: the `GCell`s of `wire` on its layer.
#[must_use]
pub fn guide_rect(xs: &[i32], ys: &[i32], horizontal: bool, wire: GWire) -> Rect {
    let (_, line, lo, hi) = wire;
    let (lo, hi, line) = (usize::from(lo), usize::from(hi), usize::from(line));
    if horizontal {
        Rect {
            lo: Point {
                x: xs[lo],
                y: ys[line],
            },
            hi: Point {
                x: xs[hi + 1],
                y: ys[line + 1],
            },
        }
    } else {
        Rect {
            lo: Point {
                x: xs[line],
                y: ys[lo],
            },
            hi: Point {
                x: xs[line + 1],
                y: ys[hi + 1],
            },
        }
    }
}

/// A violation as the guides flow sees it: its rectangle and, per net that owns it and has a
/// guide, the rectangles of the guide.
#[derive(Clone, Debug)]
pub struct GuideMarker {
    /// The rectangle of the violation.
    pub rect: Rect,
    /// The guide of each owner that has one.
    pub guides: Vec<Vec<Rect>>,
}

/// The clips of the guides flow before they are merged, in the order of the violations: for each
/// violation the rectangles of the guides of its owners that meet it, and, when an owner has a
/// guide but none of them meets it (the route left its guide), the rectangles of `off_guide`
/// (`guideTilesFlow`).
#[must_use]
pub fn guide_boxes(markers: &[GuideMarker], off_guide: impl Fn(usize) -> Vec<Rect>) -> Vec<Rect> {
    let mut out = Vec::new();
    for (i, m) in markers.iter().enumerate() {
        let mut covered = false;
        for g in &m.guides {
            for r in g {
                if meet(*r, m.rect) {
                    out.push(*r);
                    covered = true;
                }
            }
        }
        if !m.guides.is_empty() && !covered {
            out.extend(off_guide(i));
        }
    }
    out
}

/// The direction of a rectangle (`odb::Rect::getDir`): vertical when it is taller than wide.
fn vertical(r: Rect) -> bool {
    r.hi.x - r.lo.x < r.hi.y - r.lo.y
}

/// Merges the rectangles of the same direction that meet, in the order of the reference: the
/// first rectangle takes the first later one it meets and starts again, until none is left
/// (`guideTilesFlow`).
#[must_use]
pub fn merge_same_direction(mut boxes: Vec<Rect>) -> Vec<Rect> {
    let mut i = 0;
    while i < boxes.len() {
        let mut j = i + 1;
        while j < boxes.len() {
            if vertical(boxes[i]) == vertical(boxes[j]) && meet(boxes[i], boxes[j]) {
                boxes[i] = merged(boxes[i], boxes[j]);
                boxes.remove(j);
                j = i + 1;
            } else {
                j += 1;
            }
        }
        i += 1;
    }
    boxes
}

/// The clip around a path segment of a net that the guide does not cover: the `GCell`s of the
/// segment, one more at each end along its direction (`segmentBox`). `a` and `b` are its ends.
#[must_use]
pub fn segment_box(xs: &[i32], ys: &[i32], a: Point, b: Point, is_vertical: bool) -> Rect {
    let (nx, ny) = (xs.len() - 1, ys.len() - 1);
    let cx = |v: i32| usize::from(cell_of(xs, v));
    let cy = |v: i32| usize::from(cell_of(ys, v));
    let (mut x0, mut x1) = (cx(a.x.min(b.x)), cx(a.x.max(b.x)));
    let (mut y0, mut y1) = (cy(a.y.min(b.y)), cy(a.y.max(b.y)));
    if is_vertical {
        y0 = y0.saturating_sub(1);
        y1 = (y1 + 1).min(ny - 1);
    } else {
        x0 = x0.saturating_sub(1);
        x1 = (x1 + 1).min(nx - 1);
    }
    Rect {
        lo: Point {
            x: xs[x0],
            y: ys[y0],
        },
        hi: Point {
            x: xs[x1 + 1],
            y: ys[y1 + 1],
        },
    }
}

/// A box of `GCell`s, both corners included. It orders by its low corner and then its high
/// corner, as `odb::Rect` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GBox {
    /// The first column.
    pub x0: i32,
    /// The first row.
    pub y0: i32,
    /// The last column.
    pub x1: i32,
    /// The last row.
    pub y1: i32,
}

impl GBox {
    fn dx(self) -> i32 {
        self.x1 - self.x0
    }

    fn dy(self) -> i32 {
        self.y1 - self.y0
    }

    fn merge(self, o: GBox) -> GBox {
        GBox {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }
}

/// Merges the boxes of the violations into clusters (`stubborn_tiles::mergeBoxes`): the first box
/// takes the first later box that keeps the cluster within 5 by 5 `GCell`s, and the search starts
/// again, until none merges.
#[must_use]
pub fn merge_markers(boxes: &[GBox]) -> Vec<GBox> {
    let mut v = boxes.to_vec();
    loop {
        let mut again = false;
        'outer: for i in 0..v.len() {
            for j in i + 1..v.len() {
                let m = v[i].merge(v[j]);
                if m.dx() > MERGE_SPAN || m.dy() > MERGE_SPAN {
                    continue;
                }
                v[i] = m;
                v.remove(j);
                again = true;
                break 'outer;
            }
        }
        if !again {
            return v;
        }
    }
}

/// The side an expansion grows to.
#[derive(Clone, Copy)]
enum Side {
    East,
    West,
    North,
    South,
}

/// The `GCell`s the boxes hold, by owner. Only the `GCell`s of boxes take space.
#[derive(Default)]
struct Occupied(BTreeMap<(i32, i32), usize>);

impl Occupied {
    fn fill(&mut self, b: GBox, id: usize) {
        for x in b.x0..=b.x1 {
            for y in b.y0..=b.y1 {
                self.0.insert((x, y), id);
            }
        }
    }

    fn other(&self, b: GBox, id: usize) -> bool {
        (b.x0..=b.x1).any(|x| (b.y0..=b.y1).any(|y| self.0.get(&(x, y)).is_some_and(|&o| o != id)))
    }

    /// Grows `b` a `GCell` at a time towards `side`, at most `most` `GCell`s, and stops before a
    /// `GCell` of another box or the first column or row (`expandBox`). Returns how many it grew.
    fn expand(&self, b: &mut GBox, id: usize, side: Side, most: i32) -> i32 {
        let mut t = *b;
        for i in 1..=most {
            match side {
                Side::East => t.x1 += 1,
                Side::West => {
                    if t.x0 == 0 {
                        return i - 1;
                    }
                    t.x0 -= 1;
                }
                Side::North => t.y1 += 1,
                Side::South => {
                    if t.y0 == 0 {
                        return i - 1;
                    }
                    t.y0 -= 1;
                }
            }
            if self.other(t, id) {
                return i - 1;
            }
            *b = t;
        }
        most
    }
}

/// One expansion of a box that waits (`stubborn_tiles::Wavefront`). The heap pops the one whose
/// box has the fewest expansions done, then the lowest box, then the lowest amounts.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Wave {
    id: usize,
    done: usize,
    east: i32,
    west: i32,
    north: i32,
    south: i32,
}

impl Wave {
    fn key(&self) -> (usize, usize, i32, i32, i32, i32) {
        (
            self.done, self.id, self.east, self.west, self.north, self.south,
        )
    }
}

impl Ord for Wave {
    fn cmp(&self, o: &Self) -> Ordering {
        o.key().cmp(&self.key())
    }
}

impl PartialOrd for Wave {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// Grows each cluster to the clips of 7 by 7 `GCell`s it can run in (`stubborn_tiles::expandBoxes`):
/// the cluster centred, and the cluster at one side with the free `GCell`s all on the other side,
/// for each of the four sides, so up to five boxes per cluster. No box takes a `GCell` of
/// another cluster or of the boxes made for it. The sets are in the order of the clusters.
#[must_use]
pub fn expand_markers(clusters: &[GBox]) -> Vec<BTreeSet<GBox>> {
    let mut grid = Occupied::default();
    for (id, b) in clusters.iter().enumerate() {
        grid.fill(*b, id);
    }
    let mut sets: Vec<BTreeSet<GBox>> = Vec::with_capacity(clusters.len());
    let mut heap: BinaryHeap<Wave> = BinaryHeap::new();
    for (id, &c) in clusters.iter().enumerate() {
        let mut b = c;
        let horizontal = STUBBORN_SPAN - b.dx();
        let vertical = STUBBORN_SPAN - b.dy();
        let east = grid.expand(&mut b, id, Side::East, horizontal / 2);
        let west = grid.expand(&mut b, id, Side::West, horizontal - east);
        let north = grid.expand(&mut b, id, Side::North, vertical / 2);
        let south = grid.expand(&mut b, id, Side::South, vertical - north);
        let wave = |east, west, north, south| Wave {
            id,
            done: 1,
            east,
            west,
            north,
            south,
        };
        heap.push(wave(0, horizontal, north, south));
        heap.push(wave(horizontal, 0, north, south));
        heap.push(wave(east, west, 0, vertical));
        heap.push(wave(east, west, vertical, 0));
        sets.push(BTreeSet::from([b]));
        grid.fill(b, id);
    }
    while let Some(mut w) = heap.pop() {
        if sets[w.id].len() != w.done {
            w.done = sets[w.id].len();
            heap.push(w);
            continue;
        }
        let mut b = clusters[w.id];
        grid.expand(&mut b, w.id, Side::East, w.east);
        grid.expand(&mut b, w.id, Side::West, w.west);
        grid.expand(&mut b, w.id, Side::North, w.north);
        grid.expand(&mut b, w.id, Side::South, w.south);
        sets[w.id].insert(b);
        grid.fill(b, w.id);
    }
    sets
}

/// The batches of workers that run together: a worker joins the first batch none of whose
/// workers lies within `bloat` of it (`getWorkerBatchesBoxes`). A worker is the hull of its
/// boxes, each grown by `bloat`. The batches hold worker numbers, in the order of the workers.
#[must_use]
pub fn worker_batches(workers: &[Vec<Rect>], bloat: i32) -> Vec<Vec<usize>> {
    let hulls: Vec<Option<Rect>> = workers
        .iter()
        .map(|boxes| {
            boxes
                .iter()
                .map(|r| Rect {
                    lo: Point {
                        x: r.lo.x - bloat,
                        y: r.lo.y - bloat,
                    },
                    hi: Point {
                        x: r.hi.x + bloat,
                        y: r.hi.y + bloat,
                    },
                })
                .reduce(merged)
        })
        .collect();
    let mut batches: Vec<Vec<usize>> = Vec::new();
    for (i, h) in hulls.iter().enumerate() {
        let Some(h) = h else {
            continue;
        };
        let fit = batches.iter_mut().find(|batch| {
            batch
                .iter()
                .all(|&j| hulls[j].is_none_or(|other| !meet(*h, other)))
        });
        match fit {
            Some(b) => b.push(i),
            None => batches.push(vec![i]),
        }
    }
    batches
}

/// Per worker number, the index of its result with the fewest violations; of equal ones the
/// first. `results` holds (worker number, violations) per result, in the order they were made.
/// The list is in the order of the worker numbers.
#[must_use]
pub fn best_per_id(results: &[(usize, usize)]) -> Vec<(usize, usize)> {
    let mut best: BTreeMap<usize, (usize, usize)> = BTreeMap::new();
    for (k, &(id, n)) in results.iter().enumerate() {
        match best.get(&id) {
            Some(&(_, m)) if n >= m => {}
            _ => {
                best.insert(id, (k, n));
            }
        }
    }
    best.into_iter().map(|(id, (k, _))| (id, k)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detailed::strategy::TABLE;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    fn b(x0: i32, y0: i32, x1: i32, y1: i32) -> GBox {
        GBox { x0, y0, x1, y1 }
    }

    impl GBox {
        fn cell(x: i32, y: i32) -> GBox {
            GBox {
                x0: x,
                y0: y,
                x1: x,
                y1: y,
            }
        }
    }

    // `FlexDRFlow.cpp:11-28`.
    #[test]
    fn the_flow_follows_the_count_the_mode_and_whether_the_last_iteration_changed_something() {
        let mut s = FlowState::new();
        // More than 100 violations, or a row that rips every net: the grid.
        assert_eq!(s.next(101, &TABLE[3]), Flow::Optimization);
        assert_eq!(s.next(100, &TABLE[17]), Flow::Optimization);
        // The last iteration counts as effective at the start: guides.
        let mut s = FlowState::new();
        assert_eq!(s.next(100, &TABLE[3]), Flow::Guides);
        // It changed nothing and the row is as before (rows 3 and 4 differ in the offset only):
        // stubborn, then nothing.
        s.set_effective(false);
        assert_eq!(s.next(100, &TABLE[4]), Flow::Stubborn);
        assert_eq!(s.next(100, &TABLE[5]), Flow::Skip);
        assert_eq!(s.next(100, &TABLE[6]), Flow::Skip);
        // A row with other costs (row 10) starts again with the guides.
        assert_eq!(s.next(100, &TABLE[10]), Flow::Guides);
        assert_eq!(s.next(100, &TABLE[11]), Flow::Stubborn);
        // A change in the last iteration starts the guides whatever the row.
        s.set_effective(true);
        assert_eq!(s.next(100, &TABLE[12]), Flow::Guides);
        assert_eq!(s.next(100, &TABLE[13]), Flow::Guides);
        s.set_effective(false);
        assert_eq!(s.next(100, &TABLE[14]), Flow::Stubborn);
        // The grid does not change what the last iteration was: after it, the state is as before.
        assert_eq!(s.next(101, &TABLE[15]), Flow::Optimization);
        assert_eq!(s.next(100, &TABLE[16]), Flow::Skip);
    }

    #[test]
    fn rows_that_differ_in_size_and_offset_only_are_the_same_args() {
        // Rows 3 to 9 differ in the offset only; row 17 is the same costs with another mode.
        let mut s = FlowState::new();
        s.next(10, &TABLE[3]);
        s.set_effective(false);
        for (k, row) in TABLE.iter().enumerate().take(10).skip(4) {
            let want = if k == 4 { Flow::Stubborn } else { Flow::Skip };
            assert_eq!(s.next(10, row), want, "{k}");
        }
        // The decay is a column of the args: row 40 differs from row 39 in it (and in the costs).
        assert_ne!(key_of(&TABLE[39]), key_of(&TABLE[40]));
        assert_eq!(key_of(&TABLE[3]), key_of(&TABLE[9]));
    }

    // `FlexDR.cpp:2189-2198`.
    #[test]
    fn the_clips_grow_by_two_per_congested_iteration_fall_by_a_fifth_and_stop_at_eighteen() {
        let mut g = ClipGrowth::default();
        let row = TABLE[7];
        // Nothing congested: stays at the size of the row.
        g.start();
        assert_eq!(g.size(&row), 7);
        // One congested iteration: +2.
        g.note(true);
        assert_eq!(g.size(&row), 9);
        // Not congested after: 1.8 and 1.6 round to 2, 1.4 down to 0.6 round to 1 (halves go
        // away from zero), 0.4 and below to 0, and the value does not go below 0.
        g.start();
        let sizes: Vec<u32> = (0..10).map(|_| g.size(&row)).collect();
        assert_eq!(sizes, [9, 9, 8, 8, 8, 8, 8, 7, 7, 7]);
        // Congested forever: 2, 4, ..., 18, then the cap.
        let mut g = ClipGrowth::default();
        let mut last = 0;
        for k in 1..=12 {
            g.note(true);
            last = g.size(&row);
            assert_eq!(last, 7 + (2 * k).min(18), "{k}");
        }
        assert_eq!(last, 25);
    }

    #[test]
    fn a_row_that_rips_every_net_keeps_its_size_and_leaves_the_growth_as_it_was() {
        let mut g = ClipGrowth::default();
        g.note(true);
        assert_eq!(g.size(&TABLE[17]), 7);
        assert_eq!(g.size(&TABLE[25]), 5);
        assert_eq!(g.size(&TABLE[33]), 3);
        // The growth did not change: the next row of another mode takes its first step.
        assert_eq!(g.size(&TABLE[26]), 7 + 2);
    }

    // `FlexDR_maze.cpp:1793-1893`.
    #[test]
    fn a_clip_is_congested_when_the_nets_that_cross_both_edges_take_forty_percent_of_a_layer() {
        let x = |net, layer, high| Crossing { net, layer, high };
        let tracks = vec![Some(10); 8];
        // Four nets cross both edges of layer 5: 4 / 10 = 0.4.
        let mut v = Vec::new();
        for n in 0..4 {
            v.push(x(n, 5, false));
            v.push(x(n, 5, true));
        }
        assert!(congested(&v, &tracks, 0));
        // Three: 0.3.
        v.retain(|c| c.net < 3);
        assert!(!congested(&v, &tracks, 0));
        // A net that crosses one edge only does not count.
        for n in 10..20 {
            v.push(x(n, 5, false));
        }
        assert!(!congested(&v, &tracks, 0));
        // Layers below the fifth do not count.
        let mut low = Vec::new();
        for n in 0..10 {
            low.push(x(n, 3, false));
            low.push(x(n, 3, true));
        }
        assert!(!congested(&low, &tracks, 0));
        // One edge is enough once the net crosses both, on any layer: the net crosses both edges
        // of layer 2 and the layer 6 edge counts, four of them.
        let mut mixed = Vec::new();
        for n in 0..4 {
            mixed.push(x(n, 2, false));
            mixed.push(x(n, 2, true));
            mixed.push(x(n, 6, false));
        }
        assert!(congested(&mixed, &tracks, 0));
        // A layer without tracks is skipped.
        let none = vec![None; 8];
        assert!(!congested(&v, &none, 0));
    }

    #[test]
    fn the_layers_below_the_range_count_for_the_lowest_congested_layer() {
        let x = |net, layer, high| Crossing { net, layer, high };
        let tracks = vec![Some(10); 6];
        let on = |layer| {
            let mut v = Vec::new();
            for n in 0..4 {
                v.push(x(n, layer, false));
                v.push(x(n, layer, true));
            }
            v
        };
        // Four nets cross both edges of a layer: 0.4 of its tracks. With the range at the bottom
        // of the technology the fifth layer counts and the fourth does not.
        assert!(congested(&on(4), &tracks, 0));
        assert!(!congested(&on(3), &tracks, 0));
        // With one routing layer below the range the fourth layer of the range is the fifth of
        // the technology, and the third is not.
        assert!(congested(&on(3), &tracks, 1));
        assert!(!congested(&on(2), &tracks, 1));
    }

    #[test]
    fn a_layer_with_no_track_is_congested_with_a_crossing_and_not_without() {
        let tracks = [None, None, None, None, Some(0), Some(0)];
        let c = |l| Crossing {
            net: 1,
            layer: l,
            high: false,
        };
        let h = |l| Crossing {
            net: 1,
            layer: l,
            high: true,
        };
        // 0 / 0 is not a number: not congested.
        assert!(!congested(&[c(0), h(0)], &tracks, 0));
        // 1 / 0 is infinite.
        assert!(congested(&[c(5), h(0)], &tracks, 0));
        assert!(!congested(&[c(5)], &tracks, 0));
        assert!(congested(&[c(5), h(5)], &tracks, 0));
    }

    #[test]
    fn the_iterations_that_measure_congestion_are_seven_to_thirty() {
        assert!(!CONGESTION_ITERATIONS.contains(&6));
        assert!(CONGESTION_ITERATIONS.contains(&7));
        assert!(CONGESTION_ITERATIONS.contains(&30));
        assert!(!CONGESTION_ITERATIONS.contains(&31));
    }

    // `FlexDR.cpp:1252-1296` (guideTilesFlow).
    #[test]
    fn the_clips_of_the_guides_are_those_that_meet_a_violation_and_a_marker_off_its_guides_takes_the_boxes_of_its_route()
     {
        let m = |rect, guides| GuideMarker { rect, guides };
        let markers = [
            // Meets the second of two guides.
            m(
                r(500, 500, 600, 600),
                vec![vec![r(0, 0, 400, 400), r(400, 400, 1000, 1000)]],
            ),
            // The guide is elsewhere: off guide.
            m(r(5000, 5000, 5100, 5100), vec![vec![r(0, 0, 400, 400)]]),
            // No owner has a guide: nothing.
            m(r(9000, 9000, 9100, 9100), vec![]),
            // Touching at the edge counts.
            m(r(1000, 0, 1100, 100), vec![vec![r(0, 0, 1000, 1000)]]),
        ];
        let got = guide_boxes(&markers, |i| {
            assert_eq!(i, 1);
            vec![r(4000, 4000, 6000, 6000)]
        });
        assert_eq!(
            got,
            [
                r(400, 400, 1000, 1000),
                r(4000, 4000, 6000, 6000),
                r(0, 0, 1000, 1000)
            ]
        );
    }

    #[test]
    fn guide_boxes_of_one_direction_that_meet_merge_in_order_and_those_of_the_other_direction_do_not()
     {
        // Two horizontal that touch, one vertical that meets both, one far.
        let a = r(0, 0, 100, 50);
        let b2 = r(100, 0, 200, 50);
        let v = r(100, 0, 150, 300);
        let far = r(1000, 0, 1100, 50);
        let got = merge_same_direction(vec![a, v, b2, far]);
        assert_eq!(got, [r(0, 0, 200, 50), v, far]);
        // A square is horizontal (`getDir`: vertical only when taller than wide).
        let sq = r(0, 0, 50, 50);
        let got = merge_same_direction(vec![sq, r(50, 0, 100, 10)]);
        assert_eq!(got, [r(0, 0, 100, 50)]);
        let tall = r(0, 0, 50, 51);
        let got = merge_same_direction(vec![tall, r(50, 0, 100, 10)]);
        assert_eq!(got.len(), 2);
    }

    #[test]
    fn the_box_of_a_segment_gets_a_gcell_more_at_each_end_along_its_direction() {
        let xs = [0, 100, 200, 300, 400];
        let ys = [0, 100, 200, 300, 400];
        // A vertical segment in column 1 over rows 1 to 2: rows 0 to 3.
        let g = segment_box(
            &xs,
            &ys,
            Point { x: 150, y: 150 },
            Point { x: 150, y: 250 },
            true,
        );
        assert_eq!(g, r(100, 0, 200, 400));
        // A horizontal one at the edge: the first column stays, the last grows to the grid.
        let g = segment_box(
            &xs,
            &ys,
            Point { x: 50, y: 250 },
            Point { x: 350, y: 250 },
            false,
        );
        assert_eq!(g, r(0, 200, 400, 300));
    }

    // `FlexDR.cpp:985-1013` (`mergeBoxes`).
    #[test]
    fn markers_merge_into_clusters_of_at_most_five_by_five_gcells() {
        // Five cells in a row (dx = 4) merge; a sixth (dx = 5) does not.
        let cells: Vec<GBox> = (0..6).map(|x| GBox::cell(x, 0)).collect();
        let got = merge_markers(&cells);
        assert_eq!(got, [b(0, 0, 4, 0), GBox::cell(5, 0)]);
        // The first box takes the first later box that fits, then starts again.
        let got = merge_markers(&[GBox::cell(0, 0), GBox::cell(9, 9), GBox::cell(3, 3)]);
        assert_eq!(got, [b(0, 0, 3, 3), GBox::cell(9, 9)]);
        // Far apart: nothing merges.
        assert_eq!(
            merge_markers(&[GBox::cell(0, 0), GBox::cell(5, 5)]),
            [GBox::cell(0, 0), GBox::cell(5, 5)]
        );
    }

    // `FlexDR.cpp:1087-1126` (`expandBoxes`).
    #[test]
    fn a_marker_in_free_space_gets_the_centred_box_and_one_box_per_side_of_seven_by_seven() {
        let sets = expand_markers(&[GBox::cell(10, 10)]);
        // Centred: 3 on each side. Sides: all 6 on one side.
        let want: BTreeSet<GBox> = BTreeSet::from([
            b(7, 7, 13, 13),
            b(4, 7, 10, 13),
            b(10, 7, 16, 13),
            b(7, 4, 13, 10),
            b(7, 10, 13, 16),
        ]);
        assert_eq!(sets, [want]);
        for s in &sets[0] {
            assert_eq!((s.dx(), s.dy()), (6, 6));
        }
    }

    #[test]
    fn a_box_stops_at_the_die_edge_and_at_the_cells_of_another_cluster() {
        // At the corner the centred box keeps what the edge leaves (3 cells east and north: the
        // west and south share is not given to the other side), and the other boxes take the
        // amounts of the waves: all six to one side with the centred amount on the other axis,
        // or none on it.
        let sets = expand_markers(&[GBox::cell(0, 0)]);
        let want: BTreeSet<GBox> = BTreeSet::from([
            b(0, 0, 3, 3),
            b(0, 0, 0, 3),
            b(0, 0, 6, 3),
            b(0, 0, 3, 0),
            b(0, 0, 3, 6),
        ]);
        assert_eq!(sets, [want]);
        assert!(sets[0].iter().all(|s| s.x0 >= 0 && s.y0 >= 0));
        // A cluster two cells to the east: the box of the first cannot take its cells.
        let sets = expand_markers(&[GBox::cell(10, 10), GBox::cell(12, 10)]);
        for b0 in &sets[0] {
            assert!(b0.x1 < 12 || b0.y1 < 10 || b0.y0 > 10, "{b0:?}");
        }
        for b1 in &sets[1] {
            assert!(b1.x0 > 10 || b1.y1 < 10 || b1.y0 > 10, "{b1:?}");
        }
        // The centred box of the first: east it can grow one cell (11), west it takes the rest.
        assert!(sets[0].contains(&b(5, 7, 11, 13)));
    }

    #[test]
    fn a_cluster_of_five_wide_grows_one_cell_each_way_and_the_other_sides_do_not_add_a_box() {
        // dx = 4: horizontal expand 2, vertical 6.
        let sets = expand_markers(&[b(10, 10, 14, 10)]);
        let want: BTreeSet<GBox> = BTreeSet::from([
            b(9, 7, 15, 13),
            b(8, 7, 14, 13),
            b(10, 7, 16, 13),
            b(9, 4, 15, 10),
            b(9, 10, 15, 16),
        ]);
        assert_eq!(sets, [want]);
    }

    // `FlexDR.cpp:1146-1153`.
    #[test]
    fn the_stubborn_flow_runs_nine_pairs_of_costs_in_the_order_of_the_reference() {
        let row = TABLE[26];
        let pairs: Vec<(u32, u32)> = COST_FACTORS
            .iter()
            .map(|(d, m)| (d.of(row.drc_cost), m.of(row.marker_cost)))
            .collect();
        assert_eq!(
            pairs,
            [
                (64, 64),
                (64, 32),
                (64, 128),
                (32, 64),
                (32, 32),
                (32, 128),
                (128, 64),
                (128, 32),
                (128, 128)
            ]
        );
        // Integer division.
        assert_eq!(Factor::Half.of(9), 4);
    }

    // `FlexDR.cpp:1056-1085` (`getWorkerBatchesBoxes`).
    #[test]
    fn workers_join_the_first_batch_none_of_whose_workers_is_within_the_distance() {
        let w = |x: i32| vec![r(x, 0, x + 100, 100)];
        // 100 wide, bloated by 1000 on each side: workers 3000 apart do not meet, 2000 apart do
        // (the bloated hulls touch at 2100 - 2000 = 100 > ... they overlap).
        let batches = worker_batches(&[w(0), w(2100), w(3000), w(10_000)], 1000);
        // 0 and 2100: hulls [-1000,1100] and [1100,3200] touch (closed): second batch.
        // 3000: hull [2000, 4100] meets 2100's, not 0's... it fits batch 0 only if it misses
        // worker 0: [-1000,1100] vs [2000,4100] do not meet.
        assert_eq!(batches, [vec![0, 2, 3], vec![1]]);
    }

    #[test]
    fn a_worker_is_the_hull_of_its_boxes() {
        // Worker 0 has two boxes far apart; worker 1 lies between them.
        let batches = worker_batches(
            &[
                vec![r(0, 0, 100, 100), r(9000, 0, 9100, 100)],
                vec![r(4000, 0, 4100, 100)],
            ],
            10,
        );
        assert_eq!(batches, [vec![0], vec![1]]);
    }

    #[test]
    fn the_best_result_of_a_worker_has_the_fewest_violations_and_the_first_wins_a_tie() {
        // (worker, violations) in the order the results were made.
        let got = best_per_id(&[(0, 5), (0, 3), (1, 4), (0, 3), (1, 4), (1, 9)]);
        assert_eq!(got, [(0, 1), (1, 2)]);
    }
}
