//! The shape store and the check by tiles: a full check without one engine of every shape.
//!
//! The store keeps every shape once (32 bytes), the polygon of each shape (4 bytes, the least
//! shape of its polygon, so it does not depend on any order), the shapes of the polygons with
//! more than one shape (8 bytes per such shape) and a bin index of the shapes (4 bytes per
//! bin a shape touches, [`Bins`]). It holds no polygon geometry and no maximal rectangle.
//!
//! Polygons: shapes of one owner and layer that touch form one polygon (on a cut layer, equal
//! rectangles of one owner), the rule of [`crate::engine`]. The pairs that touch are found per
//! bin in parallel and joined by a lock-free union-find that always links the larger root under
//! the smaller one, so the root of a polygon is its least shape whatever the order of the
//! unions. A pair of shapes that share a bin is looked at in every bin they share; there is no
//! serial union.
//!
//! The check ([`check_tiled`]) cuts the layout into windows by shape count
//! ([`Store::windows`]; the same k-d split as [`crate::partition`]). Per window it gathers the
//! shapes of every polygon with a shape within [`Store::halo`] of the window, whole, builds a
//! local [`Engine`] of them and keeps the violations whose owning point lies in the window.
//! Whole polygons keep the area and shape rules exact (the maximal rectangles, slices and
//! loops of a polygon are those of the whole polygon). A query of a rule that reaches past the
//! gathered region (a marker along a long parallel run) is recorded by the local engine; the
//! polygons there are added and the window is checked again, until no query escapes, so the
//! result does not depend on the halo (see [`Store::check_window`]). The polygons added come
//! last in the numbering of the local engine; no rule reads that order. This is the two-level
//! structure of Dr. CU applied to the checker: a store for the layout and a local structure
//! per unit of work.
//!
//! Cost: a polygon near the edges of windows is built once per window that sees it. A polygon
//! that spans the die (a supply ring or the stripes of one layer joined by a ring) is built
//! whole in every window it touches, so the work grows faster than the design, and the memory
//! of a window grows with such a polygon: the bound of about threads times a window holds only
//! while the polygons are small beside a window. Memory: the store plus, at any moment, the
//! local engines of the windows in flight (about 540 bytes per shape of the window and of the
//! polygons it brings). Serial parts: the window split (a grid of at most 256 by 256 cells)
//! and the merge of the violations; both are small beside the shapes.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_db::library::LayerKind;
use sc_kernel::{Job, map_range, sort_by_key, tree_reduce, try_map};

use crate::check::{grow, owns};
use crate::engine::{Engine, join_lists};
use crate::index::{Bins, meets};
use crate::partition::kd;
use crate::rules::Tech;
use crate::shape::{Owner, Scope, Shape};
use crate::violation::{self, Violation};

/// The entries per task of the parallel scans.
const GRAIN: usize = 1 << 16;
/// The bin entries per task of the search for touching pairs.
const BIN_GRAIN: usize = 1 << 14;
/// The most corners that place the grid lines of the windows.
const SAMPLES: usize = 1 << 20;
/// The shapes a window holds, counted at their lower left corners. The whole polygons that
/// reach into a window come on top, so a window's memory is this plus the polygons it sees.
const TILE_SHAPES: u64 = 1 << 17;
/// The fewest windows, so that a small design still keeps the threads busy.
const MIN_PARTS: u64 = 64;

/// The shapes of a layout with their polygons and a bin index.
#[derive(Clone, Debug)]
pub struct Store {
    tech: Arc<Tech>,
    scope: Scope,
    shapes: Vec<Shape>,
    /// The least shape of the polygon of each shape.
    poly: Vec<u32>,
    /// (polygon, shape) as `polygon << 32 | shape` for each shape that is not its polygon's
    /// least, ascending.
    members: Vec<u64>,
    bins: Bins,
    area: Rect,
    polygons: u64,
    /// Check shorts only ([`Engine::check_shorts`]).
    shorts_only: bool,
}

/// The result of one window.
#[derive(Debug, Default)]
pub struct WindowCheck {
    /// The violations whose owning point lies in the window, sorted.
    pub violations: Vec<Violation>,
    /// The warnings of the polygons whose anchor lies in the window, each with the key that
    /// orders them like the polygons of an engine of every shape.
    pub warnings: Vec<(WarnKey, Diagnostic)>,
    /// The builds of the local engine: one, and one more for each time a query reached beyond
    /// the region gathered.
    pub rounds: u32,
    /// The shapes of all the local engines built for the window.
    pub built: u64,
}

/// The order of the polygons of an engine: layer, owner, rectangle of the first shape and the
/// polygon's number in the local engine (never decides: two polygons of one owner and layer
/// have different first rectangles).
pub type WarnKey = (u16, Owner, Rect, u32);

/// The result of the windows of a check.
#[derive(Debug)]
pub struct Checked {
    /// The violations, sorted.
    pub violations: Vec<Violation>,
    /// The warnings of polygons too large to build, in polygon order.
    pub warnings: Vec<Diagnostic>,
    /// The local engines built again because a query reached beyond their region.
    pub rebuilt: u64,
    /// The shapes of all the local engines built.
    pub built: u64,
}

/// A full check by tiles.
#[derive(Debug)]
pub struct Tiled {
    /// The violations, sorted.
    pub violations: Vec<Violation>,
    /// The warnings of polygons too large to build, in polygon order.
    pub warnings: Vec<Diagnostic>,
    /// The shapes checked.
    pub shapes: u64,
    /// Their polygons.
    pub polygons: u64,
    /// The windows of the check.
    pub windows: u64,
    /// The local engines built again because a query reached beyond its region.
    pub rebuilt: u64,
    /// The shapes of all the local engines built: with `shapes`, the cost of the tiles over
    /// one engine.
    pub built: u64,
}

/// The union-find root of `i`, shortening the path on the way.
fn find(p: &[AtomicU32], mut i: u32) -> u32 {
    loop {
        let q = p[i as usize].load(Ordering::Relaxed);
        if q == i {
            return i;
        }
        let g = p[q as usize].load(Ordering::Relaxed);
        if g != q {
            let _ = p[i as usize].compare_exchange_weak(q, g, Ordering::Relaxed, Ordering::Relaxed);
        }
        i = g;
    }
}

/// Joins the sets of `a` and `b`, the larger root under the smaller: the root of a set is its
/// least member whatever the order of the joins.
fn union(p: &[AtomicU32], a: u32, b: u32) {
    loop {
        let (ra, rb) = (find(p, a), find(p, b));
        if ra == rb {
            return;
        }
        let (lo, hi) = (ra.min(rb), ra.max(rb));
        if p[hi as usize]
            .compare_exchange(hi, lo, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
        {
            return;
        }
    }
}

impl Store {
    /// The store of `shapes` under `tech` and `scope`.
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shape counts are below 2^32"
    )]
    pub fn build(
        tech: impl Into<Arc<Tech>>,
        shapes: Vec<Shape>,
        scope: Scope,
    ) -> Result<Store, Diagnostic> {
        let tech = tech.into();
        let n = shapes.len();
        let area = tree_reduce(
            &shapes,
            GRAIN,
            |c| c.iter().map(|s| s.rect).reduce(|a, b| a.union(&b)),
            |a, b| match (a, b) {
                (Some(a), Some(b)) => Some(a.union(&b)),
                (a, b) => a.or(b),
            },
        )
        .flatten()
        .unwrap_or_default();
        let bins = Bins::build(
            n,
            |i| (shapes[i].layer, shapes[i].rect),
            area,
            &tech.bin_floors(),
        )?;
        let is_cut: Vec<bool> = (0..bins.layers().max(tech.layers.len()))
            .map(|l| tech.layers.get(l).is_some_and(|t| t.kind == LayerKind::Cut))
            .collect();
        // The touching pairs, per bin, joined in one concurrent union-find.
        let parent: Vec<AtomicU32> = map_range(n, |i| AtomicU32::new(i as u32));
        try_map(&bins.ranges(BIN_GRAIN), |_, &(a, b)| {
            let mut v: Vec<(Owner, u32)> = Vec::new();
            for bin in a..b {
                let ids = bins.bin(bin);
                if ids.len() < 2 {
                    continue;
                }
                v.clear();
                v.extend(ids.iter().map(|&i| (shapes[i as usize].owner, i)));
                v.sort_unstable();
                let mut s = 0;
                while s < v.len() {
                    let mut e = s + 1;
                    while e < v.len() && v[e].0 == v[s].0 {
                        e += 1;
                    }
                    for x in s..e {
                        let (ra, la) =
                            (shapes[v[x].1 as usize].rect, shapes[v[x].1 as usize].layer);
                        let cut = is_cut[usize::from(la)];
                        for y in x + 1..e {
                            let rb = shapes[v[y].1 as usize].rect;
                            if if cut { ra == rb } else { meets(ra, rb) } {
                                union(&parent, v[x].1, v[y].1);
                            }
                        }
                    }
                    s = e;
                }
            }
            Ok(())
        })?;
        let poly: Vec<u32> = map_range(n, |i| find(&parent, i as u32));
        drop(parent);
        let ranges: Vec<(usize, usize)> = (0..n)
            .step_by(GRAIN)
            .map(|a| (a, (a + GRAIN).min(n)))
            .collect();
        let lists = try_map(&ranges, |_, &(a, b)| {
            Ok((a..b)
                .filter(|&i| poly[i] != i as u32)
                .map(|i| (u64::from(poly[i]) << 32) | i as u64)
                .collect::<Vec<u64>>())
        })?;
        let mut members = join_lists(&lists, 0u64);
        drop(lists);
        sort_by_key(&mut members, |m| *m);
        let polygons = (n - members.len()) as u64;
        Ok(Store {
            tech,
            scope,
            shapes,
            poly,
            members,
            bins,
            area,
            polygons,
            shorts_only: false,
        })
    }

    /// This store, checking shorts only: [`Store::check_window`] and the checks above it then
    /// give what [`Engine::check_shorts`] gives, the shorts of the full check and no other
    /// violation.
    #[must_use]
    pub fn shorts_only(mut self) -> Store {
        self.shorts_only = true;
        self
    }

    /// The shapes.
    #[must_use]
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// The least shape of the polygon of each shape.
    #[must_use]
    pub fn polygon_of(&self) -> &[u32] {
        &self.poly
    }

    /// The technology.
    #[must_use]
    pub fn tech(&self) -> &Arc<Tech> {
        &self.tech
    }

    /// The scope.
    #[must_use]
    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// The shapes, dropping the polygons and the bin index.
    #[must_use]
    pub fn into_shapes(self) -> Vec<Shape> {
        self.shapes
    }

    /// Calls `f` once per polygon with its anchor, in parallel. The anchor is the least
    /// lower left corner (by x, then y) of the shapes of the polygon, which equals
    /// [`Engine`]'s anchor of the polygon (a test holds them to it), so a count of polygons per
    /// cell needs no polygon geometry. Per polygon: a search of its members, `O(log m)`.
    ///
    /// # Errors
    /// The first error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shape counts are below 2^32"
    )]
    pub fn visit_anchors(&self, f: impl Fn(Point) + Sync) -> Result<(), Diagnostic> {
        let n = self.shapes.len();
        let ranges: Vec<(usize, usize)> = (0..n)
            .step_by(GRAIN)
            .map(|a| (a, (a + GRAIN).min(n)))
            .collect();
        try_map(&ranges, |_, &(a, b)| {
            for i in a..b {
                if self.poly[i] != i as u32 {
                    continue;
                }
                let mut lo = self.shapes[i].rect.lo;
                let from = self.members.partition_point(|&m| m < (i as u64) << 32);
                for &m in self.members[from..]
                    .iter()
                    .take_while(|&&m| (m >> 32) as usize == i)
                {
                    let q = self.shapes[(m & 0xffff_ffff) as usize].rect.lo;
                    if (q.x, q.y) < (lo.x, lo.y) {
                        lo = q;
                    }
                }
                f(lo);
            }
            Ok(())
        })?;
        Ok(())
    }

    /// The shapes that meet `q` (touching counts), by layer, then shape number.
    #[must_use]
    pub fn shapes_in(&self, q: Rect) -> Vec<Shape> {
        let mut v = Vec::new();
        for l in 0..self.bins.layers() {
            let Ok(l) = u16::try_from(l) else { break };
            v.extend(
                self.bins
                    .candidates(l, q)
                    .into_iter()
                    .map(|i| self.shapes[i as usize])
                    .filter(|s| meets(s.rect, q)),
            );
        }
        v
    }

    /// A local engine of the polygons that have a shape meeting `q`, whole, covering `q`: what
    /// a query inside `q` reads (the maximal rectangles that meet `q`, their owners and kinds)
    /// equals what the engine of every shape gives, because a maximal rectangle comes from
    /// its whole polygon. A query beyond `q` is noted ([`Engine::escaped`]) and may miss
    /// polygons. The warnings of too large polygons (`DRC0102`) are not returned: they come
    /// from the final check of the store ([`check_tiled`]).
    ///
    /// # Errors
    /// The first error of the build (none today).
    pub fn local_engine(&self, q: Rect) -> Result<Engine, Diagnostic> {
        self.local_engine_without(q, &[])
    }

    /// [`Store::local_engine`] without the shapes in `skip` (sorted): shapes that were reserved
    /// and have been released.
    ///
    /// # Errors
    /// The first error of the build (none today).
    pub fn local_engine_without(&self, q: Rect, skip: &[Shape]) -> Result<Engine, Diagnostic> {
        let local: Vec<Shape> = self
            .gather(&[q])
            .into_iter()
            .map(|i| self.shapes[i as usize])
            .filter(|s| skip.binary_search(s).is_err())
            .collect();
        let (mut e, _) = Engine::build_in(Arc::clone(&self.tech), local, self.scope, Some(q))?;
        e.set_cover(vec![q]);
        Ok(e)
    }

    /// The number of polygons.
    #[must_use]
    pub fn polygons(&self) -> u64 {
        self.polygons
    }

    /// The bytes the store holds.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.shapes.len() * std::mem::size_of::<Shape>()
            + self.poly.len() * 4
            + self.members.len() * 8
            + self.bins.bytes()
    }

    /// How far around a window the shapes are gathered at first: two halos plus 2. The rules
    /// read one halo plus 1 around the window, so this margin makes an extension rare; it is
    /// a speed choice and does not change a result.
    #[must_use]
    pub fn halo(&self) -> i64 {
        2 * i64::from(self.tech.max_halo()) + 2
    }

    /// The windows, about `parts` of them, by shape count; they tile the area of the shapes
    /// grown so that every owning point lies inside. The windows depend on the shapes only.
    #[must_use]
    pub fn windows_of(&self, parts: u64) -> Vec<Rect> {
        let m = i64::from(self.tech.max_halo()) + 2;
        let area = grow(self.area, m);
        let stride = self.shapes.len().div_ceil(SAMPLES).max(1);
        let corners: Vec<Point> = self
            .shapes
            .iter()
            .step_by(stride)
            .map(|s| s.rect.lo)
            .collect();
        kd(area, corners, parts, |cell, cells| {
            tree_reduce(
                &self.shapes,
                GRAIN,
                |c| {
                    let mut h = vec![0u64; cells];
                    for s in c {
                        h[cell(s.rect.lo)] += 1;
                    }
                    h
                },
                |mut a, b| {
                    for (x, y) in a.iter_mut().zip(b) {
                        *x += y;
                    }
                    a
                },
            )
            .unwrap_or_else(|| vec![0u64; cells])
        })
    }

    /// The windows of the full check.
    #[must_use]
    pub fn windows(&self) -> Vec<Rect> {
        self.windows_of((self.shapes.len() as u64 / TILE_SHAPES).max(MIN_PARTS))
    }

    /// The shapes of the polygons that have a shape meeting one of `rects`, ascending: whole
    /// polygons.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "shape counts are below 2^32"
    )]
    fn gather(&self, rects: &[Rect]) -> Vec<u32> {
        let mut roots: Vec<u32> = Vec::new();
        for &q in rects {
            for l in 0..self.bins.layers() {
                let Ok(l) = u16::try_from(l) else { break };
                roots.extend(
                    self.bins
                        .candidates(l, q)
                        .into_iter()
                        .filter(|&i| meets(self.shapes[i as usize].rect, q))
                        .map(|i| self.poly[i as usize]),
                );
            }
        }
        roots.sort_unstable();
        roots.dedup();
        let mut ids = Vec::with_capacity(roots.len() * 2);
        for r in roots {
            ids.push(r);
            let from = self.members.partition_point(|&m| m < u64::from(r) << 32);
            ids.extend(
                self.members[from..]
                    .iter()
                    .take_while(|&&m| (m >> 32) as u32 == r)
                    .map(|&m| m as u32),
            );
        }
        ids.sort_unstable();
        ids
    }

    /// The violations whose owning point lies in `w` (half open) and the warnings of the
    /// polygons whose anchor lies in it, from a local engine of the polygons within
    /// [`Store::halo`] of `w`.
    ///
    /// The local engine records every query that reaches beyond the region it was built for
    /// (a marker along a long parallel run, an edge rule that looks past the halo). Then the
    /// polygons that have a shape in those rectangles join (an edit of the engine, which only
    /// builds them) and the window is checked again, until no query escapes: the result is
    /// exact whatever the halo, which only decides how often a window is extended. The order
    /// of the polygon numbers does not matter to a rule, so the extra polygons come last.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn check_window(&self, w: Rect) -> Result<WindowCheck, Diagnostic> {
        self.check_window_with(w, self.halo())
    }

    /// [`Store::check_window`] gathering `halo` around the window at first. A smaller halo
    /// only costs more extensions; the result is the same.
    ///
    /// # Errors
    /// The first error of a task (none today).
    pub fn check_window_with(&self, w: Rect, halo: i64) -> Result<WindowCheck, Diagnostic> {
        let mut cover = vec![grow(w, halo)];
        let mut have = self.gather(&cover);
        let local: Vec<Shape> = have.iter().map(|&i| self.shapes[i as usize]).collect();
        let (mut e, first) =
            Engine::build_in(Arc::clone(&self.tech), local, self.scope, Some(cover[0]))?;
        let mut warns = first;
        let mut rounds = 1;
        let mut built = have.len() as u64;
        let violations = loop {
            e.set_cover(cover.clone());
            let violations = if self.shorts_only {
                e.check_shorts(w)
            } else {
                e.check_region(w)
            };
            let escaped = e.escaped();
            if escaped.is_empty() {
                break violations;
            }
            cover.extend(escaped);
            // The shapes of the polygons in the larger region that the engine lacks.
            let more: Vec<u32> = self
                .gather(&cover)
                .into_iter()
                .filter(|i| have.binary_search(i).is_err())
                .collect();
            if more.is_empty() {
                // The queries that went beyond found nothing more: the result stands.
                break violations;
            }
            let add: Vec<Shape> = more.iter().map(|&i| self.shapes[i as usize]).collect();
            built += more.len() as u64;
            let (_, _, w2) = e.edit_keyed(&[], &add);
            warns.extend(w2);
            // Local shape numbers follow the order of arrival: `have` keeps that order, so
            // it is no longer sorted; keep a sorted copy for the lookup.
            have.extend(more);
            have.sort_unstable();
            rounds += 1;
        };
        let mut warnings = Vec::new();
        for (p, d) in warns {
            let poly = &e.polys[p as usize];
            if poly.alive && owns(w, poly.anchor) {
                let first = e.shapes[poly.shapes[0] as usize];
                warnings.push(((poly.layer, poly.owner, first.rect, p), d));
            }
        }
        Ok(WindowCheck {
            violations,
            warnings,
            rounds,
            built,
        })
    }

    /// Every violation, by `windows` in parallel, sorted; the warnings in polygon order; the number of
    /// local engines built again.
    ///
    /// # Errors
    /// `KRN0003` when `job` is cancelled.
    pub fn check_windows(&self, windows: &[Rect], job: &Job) -> Result<Checked, Diagnostic> {
        let parts = try_map(windows, |_, w| {
            job.check()?;
            self.check_window(*w)
        })?;
        let mut violations = Vec::new();
        let mut warnings = Vec::new();
        let mut rebuilt = 0u64;
        let mut built = 0u64;
        for p in parts {
            rebuilt += u64::from(p.rounds - 1);
            built += p.built;
            violations.extend(p.violations);
            warnings.extend(p.warnings);
        }
        violation::canonical(&mut violations);
        sort_by_key(&mut warnings, |w| w.0);
        Ok(Checked {
            violations,
            warnings: warnings.into_iter().map(|w| w.1).collect(),
            rebuilt,
            built,
        })
    }
}

/// The full check of `shapes` by tiles: the store, its windows and the local checks.
///
/// # Errors
/// `KRN0003` when `job` is cancelled or its budget is spent.
pub fn check_tiled(
    tech: impl Into<Arc<Tech>>,
    shapes: Vec<Shape>,
    scope: Scope,
    job: &Job,
) -> Result<Tiled, Diagnostic> {
    job.charge(shapes.len() as u64)?;
    let store = Store::build(tech, shapes, scope)?;
    job.charge(store.polygons())?;
    let windows = store.windows();
    let c = store.check_windows(&windows, job)?;
    job.charge(windows.len() as u64)?;
    Ok(Tiled {
        violations: c.violations,
        warnings: c.warnings,
        shapes: store.shapes().len() as u64,
        polygons: store.polygons(),
        windows: windows.len() as u64,
        rebuilt: c.rebuilt,
        built: c.built,
    })
}

/// The shorts of `shapes` by tiles, as [`check_tiled`] finds them, and no other violation: the
/// store is built as for the full check (the polygons are the same), but each window looks only
/// at the maximal rectangles that meet.
///
/// # Errors
/// `KRN0003` when `job` is cancelled or its budget is spent.
pub fn check_tiled_shorts(
    tech: impl Into<Arc<Tech>>,
    shapes: Vec<Shape>,
    scope: Scope,
    job: &Job,
) -> Result<Tiled, Diagnostic> {
    job.charge(shapes.len() as u64)?;
    let store = Store::build(tech, shapes, scope)?.shorts_only();
    job.charge(store.polygons())?;
    let windows = store.windows();
    let c = store.check_windows(&windows, job)?;
    job.charge(windows.len() as u64)?;
    Ok(Tiled {
        violations: c.violations,
        warnings: c.warnings,
        shapes: store.shapes().len() as u64,
        polygons: store.polygons(),
        windows: windows.len() as u64,
        rebuilt: c.rebuilt,
        built: c.built,
    })
}
