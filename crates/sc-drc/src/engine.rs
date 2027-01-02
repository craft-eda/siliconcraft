//! The engine: shapes, their polygons and the region index, built once and changed by edits.
//!
//! Build: the shapes are sorted by (layer, owner, rectangle) with the stable parallel sort; each
//! run of one layer and owner is split into polygons (touching rectangles, union-find over bins
//! of the box of the run) and each polygon gets its geometry ([`crate::poly::build`]); the runs
//! are processed in parallel in tasks of about equal shape count and the polygons numbered in
//! run order, so polygon numbers do not depend on the thread count. A first pass finds the groups
//! of shapes, a second writes the polygons into slots of one list sized by the groups, and the
//! index items are written in place by tasks into one list, so no list is copied or joined. The
//! serial part is the list of tasks. A cut
//! layer keeps every cut as its own polygon (equal cuts of one owner become one), the rule of
//! the reference checker (`TritonRoute`). Memory: the shapes, the polygons and the index.
//!
//! Edits ([`Engine::edit`]) remove and add shapes. The polygons of the touched (layer, owner)
//! runs that meet the edit are built again from their remaining shapes plus the new ones; the
//! old polygons are dropped and the new ones appended, with their index items in the added
//! list of the index. The polygons of the runs are built in parallel and numbered in run order;
//! the serial part is the index items. The work is that of the polygons touched, never the
//! design.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use craft_api::diag::Diagnostic;
use craft_core::dsu::Dsu;
use craft_core::geom::{Point, Rect};
use craft_core::mask::Mask;
use craft_kernel::{for_chunks_mut, for_ranges_mut, map_range, sort_by_key, try_map};

use crate::codes::POLYGON_TOO_LARGE;
use crate::index::{Index, Item, ItemKind, meets};
use crate::poly::{self, Geom, Piece};
use crate::rules::Tech;
use crate::shape::{Owner, Scope, Shape};
use craft_db::library::LayerKind;

/// A polygon: the touching shapes of one owner on one layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Poly {
    /// The layer.
    pub layer: u16,
    /// The owner.
    pub owner: Owner,
    /// Its shapes.
    pub shapes: Vec<u32>,
    /// Its geometry. For a polygon that is too large ([`Poly::exact`] false) only the maximal
    /// rectangles are set: its shapes.
    pub geom: Geom,
    /// The bounding box.
    pub bbox: Rect,
    /// The point that owns its shape rules in a region: the lower left corner of its first
    /// maximal rectangle.
    pub anchor: Point,
    /// True when a shape of it is in the scope.
    pub active: bool,
    /// False when the geometry was too large to build.
    pub exact: bool,
    /// False once an edit replaced it.
    pub alive: bool,
}

/// The engine.
#[derive(Clone, Debug)]
pub struct Engine {
    /// The rules, shared: a caller that builds many small engines keeps one `Tech`.
    pub tech: Arc<Tech>,
    /// The scope.
    pub scope: Scope,
    /// Every shape, removed ones included.
    pub shapes: Vec<Shape>,
    /// False for removed shapes.
    pub shape_alive: Vec<bool>,
    /// The number of shapes that are not removed: kept by `edit`.
    pub live_shapes: usize,
    /// The polygon of each shape.
    pub shape_poly: Vec<u32>,
    /// Every polygon, replaced ones included.
    pub polys: Vec<Poly>,
    /// The region index.
    pub index: Index,
    /// The area the index covers.
    pub area: Rect,
    /// Where a local engine is complete; `None` for an engine of every shape.
    cover: Option<Arc<Cover>>,
}

/// The rectangles in which a local engine holds every polygon that has a shape there, and the
/// queries that went beyond them.
#[derive(Debug, Default)]
struct Cover {
    rects: Vec<Rect>,
    escaped: Mutex<Vec<Rect>>,
}

/// The items per task of the parallel scans.
const GRAIN: usize = 1 << 16;

/// The cost per task of the polygon build, in shapes: tasks of about this cost (a larger unit
/// stays whole), many more than threads so that work stealing evens out the tail.
const COST_GRAIN: u64 = 1 << 12;

/// The lists joined in order, copied in parallel; `fill` is any value of the type.
pub(crate) fn join_lists<T: Copy + Send + Sync>(lists: &[Vec<T>], fill: T) -> Vec<T> {
    let mut starts = Vec::with_capacity(lists.len());
    let mut n = 0;
    for l in lists {
        starts.push(n);
        n += l.len();
    }
    let mut out = vec![fill; n];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        let mut k = starts.partition_point(|&s| s <= start) - 1;
        for (i, v) in chunk.iter_mut().enumerate() {
            while start + i - starts[k] >= lists[k].len() {
                k += 1;
            }
            *v = lists[k][start + i - starts[k]];
        }
    });
    out
}

/// Consecutive ranges of `costs` of about [`COST_GRAIN`] each.
fn balanced(costs: impl Iterator<Item = u64>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let (mut start, mut sum, mut n) = (0, 0u64, 0);
    for (i, c) in costs.enumerate() {
        sum += c.max(1);
        n = i + 1;
        if sum >= COST_GRAIN {
            out.push((start, n));
            start = n;
            sum = 0;
        }
    }
    if start < n {
        out.push((start, n));
    }
    out
}

/// The content of a lock; a poisoned lock holds its data still.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "a run has fewer than 2^32 shapes; bin indexes are clamped to 2^30"
)]
/// The polygons of one run of shapes (one layer and owner): groups of shape indexes, each
/// sorted, in the order of their first shape.
pub(crate) fn components(shapes: &[Shape], run: &[u32], cut: bool) -> Vec<Vec<u32>> {
    if cut {
        let mut v: Vec<u32> = run.to_vec();
        v.sort_by_key(|&i| (shapes[i as usize].rect, i));
        let mut out: Vec<Vec<u32>> = Vec::new();
        for i in v {
            match out.last_mut() {
                Some(g) if shapes[g[0] as usize].rect == shapes[i as usize].rect => g.push(i),
                _ => out.push(vec![i]),
            }
        }
        out.sort_by_key(|g| g[0]);
        return out;
    }
    let n = run.len();
    let mut parent: Dsu = Dsu::new(n);
    let rect_of = |k: u32| shapes[run[k as usize] as usize].rect;
    if n <= 32 {
        for a in 0..n as u32 {
            for b in a + 1..n as u32 {
                if meets(rect_of(a), rect_of(b)) {
                    parent.union(a, b);
                }
            }
        }
    } else {
        // Bins over the box of the run, about one shape per bin; shapes that meet share a bin.
        let mut bbox = rect_of(0);
        for k in 1..n as u32 {
            bbox = bbox.union(&rect_of(k));
        }
        let (w, h) = (bbox.width().max(1), bbox.height().max(1));
        #[allow(
            clippy::cast_precision_loss,
            clippy::cast_possible_truncation,
            reason = "a bin side, any value works"
        )]
        let side = (((w as f64) * (h as f64) / n as f64).sqrt() as i64).max(1);
        let cols = (w / side + 1).min(1 << 15);
        let rows = (h / side + 1).min(1 << 15);
        let (sx, sy) = ((w / cols).max(1) + 1, (h / rows).max(1) + 1);
        let mut keys: Vec<(u32, u32)> = Vec::with_capacity(n * 2);
        for k in 0..n as u32 {
            let r = rect_of(k);
            let cx = |x: i32| ((i64::from(x) - i64::from(bbox.lo.x)) / sx).clamp(0, cols - 1);
            let cy = |y: i32| ((i64::from(y) - i64::from(bbox.lo.y)) / sy).clamp(0, rows - 1);
            for y in cy(r.lo.y)..=cy(r.hi.y) {
                for x in cx(r.lo.x)..=cx(r.hi.x) {
                    keys.push(((y * cols + x) as u32, k));
                }
            }
        }
        keys.sort_unstable();
        let mut a = 0;
        while a < keys.len() {
            let mut b = a + 1;
            while b < keys.len() && keys[b].0 == keys[a].0 {
                b += 1;
            }
            for i in a..b {
                for j in i + 1..b {
                    if meets(rect_of(keys[i].1), rect_of(keys[j].1)) {
                        parent.union(keys[i].1, keys[j].1);
                    }
                }
            }
            a = b;
        }
    }
    let mut groups: Vec<(u32, Vec<u32>)> = Vec::new();
    let mut slot: Vec<u32> = vec![u32::MAX; n];
    for k in 0..n as u32 {
        let r = parent.find(k);
        if slot[r as usize] == u32::MAX {
            slot[r as usize] = groups.len() as u32;
            groups.push((k, Vec::new()));
        }
        groups[slot[r as usize] as usize].1.push(run[k as usize]);
    }
    groups.into_iter().map(|(_, g)| g).collect()
}

/// The polygon of one group of shapes, and the warning when it is too large.
fn make_poly(
    shapes: &[Shape],
    group: Vec<u32>,
    scope: Scope,
    cut: bool,
) -> (Poly, Option<Diagnostic>) {
    let first = shapes[group[0] as usize];
    let rects: Vec<(Rect, bool)> = group
        .iter()
        .map(|&i| {
            let s = shapes[i as usize];
            (s.rect, !scope.active(s.class))
        })
        .collect();
    let active = rects.iter().any(|r| !r.1);
    let mut bbox = rects[0].0;
    for r in &rects {
        bbox = bbox.union(&r.0);
    }
    let fallback = |rects: &[(Rect, bool)]| {
        let mut m: Vec<Piece> = rects
            .iter()
            .map(|&(rect, fixed)| Piece { rect, fixed })
            .collect();
        m.sort_unstable();
        m.dedup_by(|a, b| {
            a.rect == b.rect && {
                b.fixed &= a.fixed;
                true
            }
        });
        Geom {
            area: 0,
            maxrects: m,
            ..Geom::default()
        }
    };
    let (geom, exact, warn) = if cut {
        (fallback(&rects), true, None)
    } else {
        match poly::build(&rects) {
            Ok(g) if !g.maxrects.is_empty() => (g, true, None),
            Ok(_) => (fallback(&rects), false, None),
            Err(cells) => (
                fallback(&rects),
                false,
                Some(Diagnostic::new(
                    POLYGON_TOO_LARGE,
                    format!(
                        "the {} shapes of {:?} on layer {} that touch need {cells} grid cells; checked as rectangles",
                        rects.len(),
                        first.owner,
                        first.layer
                    ),
                )),
            ),
        }
    };
    let anchor = geom.maxrects.first().map_or(bbox.lo, |p| p.rect.lo);
    (
        Poly {
            layer: first.layer,
            owner: first.owner,
            shapes: group,
            geom,
            bbox,
            anchor,
            active,
            exact,
            alive: true,
        },
        warn,
    )
}

/// The number of index items of polygon `p`.
fn poly_item_count(p: &Poly) -> usize {
    p.geom.maxrects.len() + p.geom.loops.iter().map(Vec::len).sum::<usize>()
}

/// The index items of polygon `p` numbered `id`, in order.
#[allow(
    clippy::cast_possible_truncation,
    reason = "list lengths are below 2^32"
)]
fn poly_items(p: &Poly, id: u32, mut emit: impl FnMut(Item)) {
    for (k, m) in p.geom.maxrects.iter().enumerate() {
        emit(Item {
            layer: p.layer,
            rect: m.rect,
            kind: ItemKind::MaxRect(id, k as u32),
        });
    }
    for (li, l) in p.geom.loops.iter().enumerate() {
        for (k, e) in l.iter().enumerate() {
            let (a, b) = e.ends();
            emit(Item {
                layer: p.layer,
                rect: Rect { lo: a, hi: b },
                kind: ItemKind::Edge(id, li as u32, k as u32),
            });
        }
    }
}

impl Engine {
    /// The engine of `shapes` under `tech` and `scope`, and the warnings `DRC0102`.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn build(
        tech: impl Into<Arc<Tech>>,
        shapes: Vec<Shape>,
        scope: Scope,
    ) -> Result<(Engine, Vec<Diagnostic>), Diagnostic> {
        let (e, warns) = Self::build_keyed(tech, shapes, scope)?;
        Ok((e, warns.into_iter().map(|w| w.1).collect()))
    }

    /// [`Engine::build`], each warning with the number of its polygon, in polygon order.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn build_keyed(
        tech: impl Into<Arc<Tech>>,
        shapes: Vec<Shape>,
        scope: Scope,
    ) -> Result<(Engine, Vec<(u32, Diagnostic)>), Diagnostic> {
        Self::build_in(tech, shapes, scope, None)
    }

    /// [`Engine::build_keyed`] with the area the index covers given: a local engine whose
    /// shapes reach far beyond the region of interest (long polygons) puts its bins over that
    /// region, not over the box of the shapes. A shape outside the area lies in the edge bins,
    /// so every query stays exact.
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::too_many_lines,
        reason = "shape counts are below 2^32; the stages of the build in order"
    )]
    pub fn build_in(
        tech: impl Into<Arc<Tech>>,
        shapes: Vec<Shape>,
        scope: Scope,
        area: Option<Rect>,
    ) -> Result<(Engine, Vec<(u32, Diagnostic)>), Diagnostic> {
        let tech = tech.into();
        let mut order: Vec<u32> = (0..shapes.len() as u32).collect();
        sort_by_key(&mut order, |&i| {
            let s = &shapes[i as usize];
            (s.layer, s.owner, s.rect, i)
        });
        let key = |i: usize| {
            let x = &shapes[order[i] as usize];
            (x.layer, x.owner)
        };
        // Run starts, found in parallel in fixed chunks.
        let idx: Vec<(usize, usize)> = (0..order.len())
            .step_by(GRAIN)
            .map(|a| (a, (a + GRAIN).min(order.len())))
            .collect();
        let starts = try_map(&idx, |_, &(a, b)| {
            Ok((a..b)
                .filter(|&i| i == 0 || key(i) != key(i - 1))
                .collect::<Vec<_>>())
        })?;
        let starts: Vec<usize> = starts.into_iter().flatten().collect();
        let runs: Vec<(usize, usize)> = starts
            .iter()
            .enumerate()
            .map(|(k, &a)| (a, starts.get(k + 1).copied().unwrap_or(order.len())))
            .collect();
        let is_cut = |l: u16| {
            tech.layers
                .get(l as usize)
                .is_some_and(|t| t.kind == LayerKind::Cut)
        };
        // The polygons of each run and their geometry, in two passes over tasks of runs of about
        // equal shape count: the groups of shapes (cheap), then the polygons written into
        // slots of one list sized by the groups, so no list of polygons is copied or joined.
        let chunks = balanced(runs.iter().map(|&(a, b)| (b - a) as u64));
        let groups = try_map(&chunks, |_, &(a, b)| {
            let mut out: Vec<Vec<u32>> = Vec::new();
            for &(s, e) in &runs[a..b] {
                let run = &order[s..e];
                let cut = is_cut(shapes[run[0] as usize].layer);
                out.extend(components(&shapes, run, cut));
            }
            Ok(Mutex::new(out))
        })?;
        drop(order);
        let mut bounds = vec![0usize];
        for g in &groups {
            bounds.push(bounds[bounds.len() - 1] + lock(g).len());
        }
        let total = bounds[bounds.len() - 1];
        let blank = Poly {
            layer: 0,
            owner: shapes.first().map_or(Owner::Net(0), |s| s.owner),
            shapes: Vec::new(),
            geom: Geom::default(),
            bbox: Rect::default(),
            anchor: Point::default(),
            active: false,
            exact: true,
            alive: false,
        };
        let mut polys: Vec<Poly> = map_range(total, |_| blank.clone());
        let warn_slots: Vec<Mutex<Vec<(u32, Diagnostic)>>> =
            chunks.iter().map(|_| Mutex::new(Vec::new())).collect();
        for_ranges_mut(&mut polys, &bounds, |k, slots| {
            let mine = std::mem::take(&mut *lock(&groups[k]));
            for (j, (slot, g)) in slots.iter_mut().zip(mine).enumerate() {
                let cut = is_cut(shapes[g[0] as usize].layer);
                let (p, w) = make_poly(&shapes, g, scope, cut);
                *slot = p;
                lock(&warn_slots[k]).extend(w.map(|w| ((bounds[k] + j) as u32, w)));
            }
        });
        drop(groups);
        let warns: Vec<(u32, Diagnostic)> = warn_slots
            .into_iter()
            .flat_map(|w| w.into_inner().unwrap_or_else(PoisonError::into_inner))
            .collect();
        // The polygon of each shape: every shape is in one polygon, one writer per entry.
        let owner_of: Vec<AtomicU32> = map_range(shapes.len(), |_| AtomicU32::new(0));
        let ranges: Vec<(usize, usize)> = (0..polys.len())
            .step_by(GRAIN)
            .map(|a| (a, (a + GRAIN).min(polys.len())))
            .collect();
        try_map(&ranges, |_, &(a, b)| {
            for (k, p) in polys[a..b].iter().enumerate() {
                for &s in &p.shapes {
                    owner_of[s as usize].store((a + k) as u32, Ordering::Relaxed);
                }
            }
            Ok(())
        })?;
        let shape_poly: Vec<u32> = map_range(shapes.len(), |i| owner_of[i].load(Ordering::Relaxed));
        drop(owner_of);
        let boxes = try_map(&idx, |_, &(a, b)| {
            Ok(shapes[a.min(shapes.len())..b.min(shapes.len())]
                .iter()
                .map(|s| s.rect)
                .reduce(|x, y| x.union(&y)))
        })?;
        let area = area.unwrap_or_else(|| {
            boxes
                .into_iter()
                .flatten()
                .reduce(|a, b| a.union(&b))
                .unwrap_or_default()
        });
        let items = Self::items_of(&shapes, &polys);
        let index = Index::build(items, area, &tech.bin_floors())?;
        let n = shapes.len();
        Ok((
            Engine {
                tech,
                scope,
                shapes,
                shape_alive: vec![true; n],
                live_shapes: n,
                shape_poly,
                polys,
                index,
                area,
                cover: None,
            },
            warns,
        ))
    }

    /// The index items: the shapes, then the items of the live polygons in polygon order. The
    /// list is written in place by tasks of about equal cost, each into its own slice.
    #[allow(clippy::cast_possible_truncation, reason = "counts below 2^32")]
    fn items_of(shapes: &[Shape], polys: &[Poly]) -> Vec<Item> {
        let chunks = balanced(polys.iter().map(|p| p.shapes.len() as u64));
        let counts = map_range(chunks.len(), |k| {
            polys[chunks[k].0..chunks[k].1]
                .iter()
                .filter(|p| p.alive)
                .map(poly_item_count)
                .sum::<usize>()
        });
        let mut bounds: Vec<usize> = (0..=shapes.len().div_ceil(GRAIN))
            .map(|k| (k * GRAIN).min(shapes.len()))
            .collect();
        let n_shape_tasks = bounds.len() - 1;
        let mut at = shapes.len();
        for c in &counts {
            at += c;
            bounds.push(at);
        }
        let blank = Item {
            layer: 0,
            rect: Rect::default(),
            kind: ItemKind::Shape(0),
        };
        let mut items = map_range(at, |_| blank);
        for_ranges_mut(&mut items, &bounds, |k, slice| {
            if k < n_shape_tasks {
                let a = k * GRAIN;
                for (j, out) in slice.iter_mut().enumerate() {
                    let s = &shapes[a + j];
                    *out = Item {
                        layer: s.layer,
                        rect: s.rect,
                        kind: ItemKind::Shape((a + j) as u32),
                    };
                }
            } else {
                let (a, b) = chunks[k - n_shape_tasks];
                let mut w = slice.iter_mut();
                for (j, p) in polys[a..b].iter().enumerate() {
                    if p.alive {
                        poly_items(p, (a + j) as u32, |it| {
                            if let Some(o) = w.next() {
                                *o = it;
                            }
                        });
                    }
                }
            }
        });
        items
    }

    /// Removes the shapes `remove` (indexes) and adds `add`; returns the indexes of the new
    /// shapes, the region the edit changed (the old and new polygons and the shapes) and the
    /// warnings `DRC0102` of the new polygons. A removed index that is not a live shape is
    /// skipped.
    pub fn edit(
        &mut self,
        remove: &[u32],
        add: &[Shape],
    ) -> (Vec<u32>, Option<Rect>, Vec<Diagnostic>) {
        let (ids, dirty, warns) = self.edit_keyed(remove, add);
        (ids, dirty, warns.into_iter().map(|w| w.1).collect())
    }

    /// [`Engine::edit`], each warning with the number of its polygon.
    pub fn edit_keyed(
        &mut self,
        remove: &[u32],
        add: &[Shape],
    ) -> (Vec<u32>, Option<Rect>, Vec<(u32, Diagnostic)>) {
        let (ids, rects, warns) = self.edit_rects(remove, add);
        let hull = rects.into_iter().reduce(|a, b| a.union(&b));
        (ids, hull, warns)
    }

    /// [`Engine::edit_keyed`] with the changed region as the list of rectangles it is the hull
    /// of (the removed and added shapes, the boxes of the old and new polygons). One call with
    /// the edits of several places equals the calls one after the other in the shapes (the new
    /// shapes are numbered in the order of `add`) and in the polygons (rebuilt whole from the
    /// same shapes); only the numbers of the polygons may differ.
    #[allow(clippy::cast_possible_truncation, reason = "counts below 2^32")]
    pub fn edit_rects(
        &mut self,
        remove: &[u32],
        add: &[Shape],
    ) -> (Vec<u32>, Vec<Rect>, Vec<(u32, Diagnostic)>) {
        let mut dirty: Vec<Rect> = Vec::new();
        let mut touched: BTreeSet<u32> = BTreeSet::new();
        for &s in remove {
            if self.shape_alive.get(s as usize) == Some(&true) {
                self.shape_alive[s as usize] = false;
                self.live_shapes -= 1;
                touched.insert(self.shape_poly[s as usize]);
                dirty.push(self.shapes[s as usize].rect);
            }
        }
        // The polygons that a new shape meets are found before any new shape is indexed: the
        // visitor looks at the maximal rectangles of the polygons only, so the shapes of this
        // batch are no use to it, and visiting an index that grows with the batch costs the
        // batch size squared (a batch of millions of shapes did not finish in hours).
        for sh in add {
            self.index.visit(sh.layer, sh.rect, |it| {
                if let ItemKind::MaxRect(p, _) = it.kind {
                    let q = &self.polys[p as usize];
                    if q.alive && q.owner == sh.owner {
                        touched.insert(p);
                    }
                }
                ControlFlow::Continue(())
            });
        }
        let mut new_ids = Vec::with_capacity(add.len());
        for sh in add {
            let id = self.shapes.len() as u32;
            self.shapes.push(*sh);
            self.shape_alive.push(true);
            self.live_shapes += 1;
            self.shape_poly.push(u32::MAX);
            new_ids.push(id);
            dirty.push(sh.rect);
            self.index.add(Item {
                layer: sh.layer,
                rect: sh.rect,
                kind: ItemKind::Shape(id),
            });
        }
        let mut pool: Vec<u32> = new_ids.clone();
        for &p in &touched {
            let q = &mut self.polys[p as usize];
            q.alive = false;
            let b = q.bbox;
            pool.extend(q.shapes.iter().copied());
            dirty.push(b);
        }
        pool.retain(|&s| self.shape_alive[s as usize]);
        pool.sort_unstable_by_key(|&i| {
            let s = &self.shapes[i as usize];
            (s.layer, s.owner, s.rect, i)
        });
        pool.dedup();
        let mut warns = Vec::new();
        // The runs of one layer and owner, their polygons built in parallel (a pure function of
        // the shapes), then numbered and indexed in run order.
        let mut runs: Vec<(usize, usize)> = Vec::new();
        let mut a = 0;
        while a < pool.len() {
            let key = |i: u32| (self.shapes[i as usize].layer, self.shapes[i as usize].owner);
            let mut b = a + 1;
            while b < pool.len() && key(pool[b]) == key(pool[a]) {
                b += 1;
            }
            runs.push((a, b));
            a = b;
        }
        let (shapes, tech, scope) = (&self.shapes, &self.tech, self.scope);
        let built = try_map(&runs, |_, &(a, b)| {
            let layer = shapes[pool[a] as usize].layer;
            let cut = tech
                .layers
                .get(layer as usize)
                .is_some_and(|t| t.kind == LayerKind::Cut);
            Ok(components(shapes, &pool[a..b], cut)
                .into_iter()
                .map(|g| make_poly(shapes, g, scope, cut))
                .collect::<Vec<_>>())
        })
        .unwrap_or_default(); // The task returns no error.
        for run in built {
            for (p, w) in run {
                let id = self.polys.len() as u32;
                warns.extend(w.map(|w| (id, w)));
                for &s in &p.shapes {
                    self.shape_poly[s as usize] = id;
                }
                dirty.push(p.bbox);
                poly_items(&p, id, |it| self.index.add(it));
                self.polys.push(p);
            }
        }
        (new_ids, dirty, warns)
    }

    /// Builds the index again from the live shapes and polygons, folding the edits in.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn compact(&mut self) -> Result<(), Diagnostic> {
        let mut items = Self::items_of(&self.shapes, &self.polys);
        items.retain(|it| match it.kind {
            ItemKind::Shape(s) => self.shape_alive[s as usize],
            _ => true,
        });
        // The area given at the build stays: shapes that reach far (rails) must not stretch the bins.
        let area = self.area;
        self.index = Index::build(items, area, &self.tech.bin_floors())?;
        Ok(())
    }

    /// Declares that the engine holds every polygon that has a shape meeting one of `rects`,
    /// whole; from then on the queries that reach beyond them are recorded
    /// ([`Engine::escaped`]). A local engine built from such polygons is exact for a check
    /// whose queries all stay inside `rects`.
    pub fn set_cover(&mut self, rects: Vec<Rect>) {
        self.cover = Some(Arc::new(Cover {
            rects,
            escaped: Mutex::new(Vec::new()),
        }));
    }

    /// The query rectangles since [`Engine::set_cover`] that no cover rectangle contains,
    /// sorted.
    #[must_use]
    pub fn escaped(&self) -> Vec<Rect> {
        let mut v = self
            .cover
            .as_ref()
            .map(|c| lock(&c.escaped).clone())
            .unwrap_or_default();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Visits the items on `layer` that meet `q`, noting a query beyond the cover.
    fn visit(&self, layer: u16, q: Rect, f: impl FnMut(&Item) -> ControlFlow<()>) {
        if let Some(c) = &self.cover
            && !c.rects.iter().any(|r| {
                r.lo.x <= q.lo.x && r.lo.y <= q.lo.y && q.hi.x <= r.hi.x && q.hi.y <= r.hi.y
            })
        {
            lock(&c.escaped).push(q);
        }
        self.index.visit(layer, q, f);
    }

    /// Calls `f` with every live maximal rectangle on `layer` that meets `q`: (polygon, index,
    /// piece), in the order of [`Engine::maxrects`].
    pub fn for_maxrects(&self, layer: u16, q: Rect, mut f: impl FnMut(u32, u32, Piece)) {
        self.visit(layer, q, |it| {
            if let ItemKind::MaxRect(p, k) = it.kind
                && self.polys[p as usize].alive
            {
                f(p, k, self.polys[p as usize].geom.maxrects[k as usize]);
            }
            ControlFlow::Continue(())
        });
    }

    /// Calls `f` with every live shape on `layer` that meets `q`, by index; `f` stops the walk
    /// by returning `Break`.
    pub fn for_shapes(&self, layer: u16, q: Rect, mut f: impl FnMut(u32) -> ControlFlow<()>) {
        self.visit(layer, q, |it| match it.kind {
            ItemKind::Shape(s) if self.shape_alive[s as usize] => f(s),
            _ => ControlFlow::Continue(()),
        });
    }

    /// Calls `f` with every live boundary edge on `layer` that meets `q`: (polygon, loop,
    /// index).
    pub fn for_edges(&self, layer: u16, q: Rect, mut f: impl FnMut(u32, u32, u32)) {
        self.visit(layer, q, |it| {
            if let ItemKind::Edge(p, l, k) = it.kind
                && self.polys[p as usize].alive
            {
                f(p, l, k);
            }
            ControlFlow::Continue(())
        });
    }

    /// The live maximal rectangles on `layer` that meet `q`: (polygon, index, piece).
    #[must_use]
    pub fn maxrects(&self, layer: u16, q: Rect) -> Vec<(u32, u32, Piece)> {
        let mut out = Vec::new();
        self.for_maxrects(layer, q, |p, k, m| out.push((p, k, m)));
        out
    }

    /// The shapes with a mask on `layer` that meet `q`, of the polygons with a maximal
    /// rectangle there: polygon, rectangle and mask, in polygon and shape order. The maximal
    /// rectangles of a polygon have no mask; a caller that marks by mask reads these too.
    #[must_use]
    pub fn masked_shapes(&self, layer: u16, q: Rect) -> Vec<(u32, Rect, Mask)> {
        let mut polys: Vec<u32> = Vec::new();
        self.for_maxrects(layer, q, |p, _, _| polys.push(p));
        polys.sort_unstable();
        polys.dedup();
        let mut out = Vec::new();
        for p in polys {
            for &s in &self.polys[p as usize].shapes {
                let s = &self.shapes[s as usize];
                if s.mask.is_some() && crate::index::meets(s.rect, q) {
                    out.push((p, s.rect, s.mask));
                }
            }
        }
        out
    }

    /// The live shapes on `layer` that meet `q`, by index.
    #[must_use]
    pub fn shapes_in(&self, layer: u16, q: Rect) -> Vec<u32> {
        let mut out = Vec::new();
        self.for_shapes(layer, q, |s| {
            out.push(s);
            ControlFlow::Continue(())
        });
        out
    }

    /// The live boundary edges on `layer` that meet `q`: (polygon, loop, index).
    #[must_use]
    pub fn edges_in(&self, layer: u16, q: Rect) -> Vec<(u32, u32, u32)> {
        let mut out = Vec::new();
        self.for_edges(layer, q, |p, l, k| out.push((p, l, k)));
        out
    }
}
