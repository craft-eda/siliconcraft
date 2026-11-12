//! The rule check of a served view: one per content id and scope, the job `drc:<scope>`. The
//! model keeps the violations of the check in their canonical order (layer, rectangle, rule,
//! owners); marker `n` of the scope is violation `n`. The queries and the tile layer read it
//! through three indexes made once with the model:
//!
//! - the markers of each rule kind, ascending: with the layer range (the list is sorted by layer
//!   first) a filter by rule and layer is a slice, and its count two binary searches;
//! - the markers of each owner (a net, or the instance of a pin or an obstruction), ascending;
//! - an item grid of the rectangles (`crate::grid`) for a box, and the bins of [`BIN_UM`] µm with
//!   the count of each rule kind, for the coarse levels of the tile layer.
//!
//! Every index is made in parallel in units of [`UNIT`] markers and merged in unit order, so it
//! does not depend on the thread count. Memory: the violations (48 bytes each), two `u32` per
//! marker for the rule lists and the grid, two to four per owner entry, and one entry per
//! non-empty bin.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::Snapshot;
use sc_drc::{Owner, Rule, Violation};
use sc_kernel::Job;
use sc_tiles::drc::{Bin, DrcTile, MAX_FEATURES, Marker};
use sc_tiles::{TileId, World};
use serde_json::{Map, Value};

use super::ScopeParam;
use crate::grid::ItemGrid;
use crate::served::{BuildError, ServedModel};

/// The edge of a bin of the density raster in µm. Fixed: the bins are the coarse view of the
/// markers, and one size keeps a bin the same object at every zoom level.
pub const BIN_UM: i64 = 40;
/// Markers per task.
const UNIT: usize = 4096;
/// The most markers of one tile; above it the markers are thinned by a hash of their number.
pub const MARKER_CAP: usize = 60_000;

/// What a marker belongs to, for the filter by owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OwnerKey {
    /// A net, by its row.
    Net(u32),
    /// An instance (of a pin without a net, or of an obstruction), by its row.
    Inst(u32),
}

impl OwnerKey {
    /// The key of an owner of a violation, if it has one.
    #[must_use]
    pub fn of(o: Owner) -> Option<OwnerKey> {
        match o {
            Owner::Net(n) => Some(OwnerKey::Net(n)),
            Owner::Pin(i, _) if i != u32::MAX => Some(OwnerKey::Inst(i)),
            Owner::Obstruction(i) => Some(OwnerKey::Inst(i)),
            _ => None,
        }
    }
}

/// The position of a rule kind in `Rule::ALL`.
#[must_use]
pub fn rule_index(r: Rule) -> u8 {
    u8::try_from(Rule::ALL.iter().position(|x| *x == r).unwrap_or(0)).unwrap_or(0)
}

/// The rule check of one scope of a served view.
pub struct DrcModel {
    /// The scope.
    pub scope: ScopeParam,
    /// The shapes checked.
    pub shapes: u64,
    /// Their polygons.
    pub polygons: u64,
    /// The windows of the check.
    pub windows: u64,
    /// The violations in canonical order; marker `n` is violation `n`.
    pub violations: Vec<Violation>,
    /// The bin edge in DBU.
    pub bin: i64,
    by_rule: Vec<Vec<u32>>,
    owners: Vec<(OwnerKey, u32)>,
    grid: ItemGrid,
    bins: Vec<Bin>,
}

impl std::fmt::Debug for DrcModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrcModel")
            .field("scope", &self.scope)
            .field("violations", &self.violations.len())
            .finish_non_exhaustive()
    }
}

fn units(n: usize) -> Vec<usize> {
    (0..n).step_by(UNIT).collect()
}

fn to_u32(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

impl DrcModel {
    /// The model of the violations `violations` (canonical order) with bins of `bin` DBU.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn new(
        scope: ScopeParam,
        (shapes, polygons, windows): (u64, u64, u64),
        violations: Vec<Violation>,
        bin: i64,
    ) -> Result<DrcModel, Diagnostic> {
        let n = violations.len();
        let starts = units(n);
        let v = &violations;
        // The markers of each rule kind: per unit, then joined in unit order.
        let parts = sc_kernel::try_map(&starts, |_, &lo| {
            let mut per = vec![Vec::new(); Rule::ALL.len()];
            for (i, x) in v.iter().enumerate().take(n.min(lo + UNIT)).skip(lo) {
                per[usize::from(rule_index(x.rule))].push(to_u32(i));
            }
            Ok(per)
        })?;
        let mut by_rule = vec![Vec::new(); Rule::ALL.len()];
        for p in parts {
            for (all, part) in by_rule.iter_mut().zip(p) {
                all.extend(part);
            }
        }
        // The markers of each owner, sorted by owner and then marker.
        let parts = sc_kernel::try_map(&starts, |_, &lo| {
            let mut out = Vec::new();
            for (i, x) in v.iter().enumerate().take(n.min(lo + UNIT)).skip(lo) {
                let mut keys: Vec<OwnerKey> = x
                    .owners
                    .iter()
                    .flatten()
                    .filter_map(|o| OwnerKey::of(*o))
                    .collect();
                keys.dedup();
                out.extend(keys.into_iter().map(|k| (k, to_u32(i))));
            }
            Ok(out)
        })?;
        let mut owners: Vec<(OwnerKey, u32)> = parts.concat();
        sc_kernel::sort_by_key(&mut owners, |e| *e);
        owners.dedup();
        let grid = ItemGrid::new(
            to_u32(n),
            0,
            |i| {
                let r = v[i as usize].rect;
                [i64::from(r.lo.x), i64::from(r.lo.y)]
            },
            |i| {
                let r = v[i as usize].rect;
                [r.width(), r.height()]
            },
        )?;
        let bins = bins_of(v, bin)?;
        Ok(DrcModel {
            scope,
            shapes,
            polygons,
            windows,
            violations,
            bin,
            by_rule,
            owners,
            grid,
            bins,
        })
    }

    /// The range of markers on library layer `layer` (all with `None`).
    #[must_use]
    pub fn layer_range(&self, layer: Option<u16>) -> std::ops::Range<u32> {
        match layer {
            None => 0..to_u32(self.violations.len()),
            Some(l) => {
                let a = self.violations.partition_point(|v| v.layer < l);
                let b = self.violations.partition_point(|v| v.layer <= l);
                to_u32(a)..to_u32(b)
            }
        }
    }

    /// The markers of rule kind `r`, ascending.
    #[must_use]
    pub fn of_rule(&self, r: Rule) -> &[u32] {
        &self.by_rule[usize::from(rule_index(r))]
    }

    /// The entries of owner `k`: `(owner, marker)`, ascending by marker.
    #[must_use]
    pub fn owner_entries(&self, k: OwnerKey) -> &[(OwnerKey, u32)] {
        let a = self.owners.partition_point(|e| e.0 < k);
        let b = self.owners.partition_point(|e| e.0 <= k);
        &self.owners[a..b]
    }

    /// The markers whose rectangle meets `b` (`[x0, y0, x1, y1]`, edges included), ascending.
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn within(&self, b: [i64; 4]) -> Result<Vec<u32>, Diagnostic> {
        let cand = self.grid.candidates(b)?;
        let chunks: Vec<&[u32]> = cand.chunks(UNIT).collect();
        let v = &self.violations;
        let kept = sc_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .copied()
                .filter(|&i| meets(v[i as usize].rect, b))
                .collect::<Vec<u32>>())
        })?;
        let mut out = kept.concat();
        sc_kernel::sort_by_key(&mut out, |&i| i);
        out.dedup();
        Ok(out)
    }

    /// The marker tile `id` for `world`: the markers that meet the tile, thinned by a hash of
    /// their number to [`MARKER_CAP`].
    ///
    /// # Errors
    /// The error of the parallel map.
    pub fn marker_tile(&self, world: &World, id: TileId) -> Result<DrcTile, Diagnostic> {
        let ids = self.within(id.bounds(world))?;
        let stride = crate::cts::tiles::thin_stride(ids.len(), MARKER_CAP);
        let markers = ids
            .into_iter()
            .filter(|&i| stride <= 1 || crate::cts::tiles::hash(i).is_multiple_of(stride))
            .map(|i| {
                let v = &self.violations[i as usize];
                Marker {
                    id: i,
                    rule: rule_index(v.rule),
                    layer: v.layer,
                    rect: [v.rect.lo.x, v.rect.lo.y, v.rect.hi.x, v.rect.hi.y],
                }
            })
            .take(MAX_FEATURES)
            .collect();
        Ok(DrcTile {
            id: Some(id),
            markers,
            bin: 0,
            bins: Vec::new(),
        })
    }

    /// The bin tile `id` for `world`: the bins that meet the tile with their counts.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "b the box, c the column, a and z a range"
    )]
    pub fn bin_tile(&self, world: &World, id: TileId) -> DrcTile {
        let b = id.bounds(world);
        let col = |v: i64| i32::try_from(v.div_euclid(self.bin)).unwrap_or(i32::MAX);
        let (c0, c1, r0, r1) = (col(b[0]), col(b[2] - 1), col(b[1]), col(b[3] - 1));
        let mut bins = Vec::new();
        let mut c = c0;
        while c <= c1 && bins.len() < MAX_FEATURES {
            let a = self.bins.partition_point(|x| (x.at[0], x.at[1]) < (c, r0));
            let z = self.bins.partition_point(|x| (x.at[0], x.at[1]) <= (c, r1));
            bins.extend_from_slice(&self.bins[a..z]);
            // The next column with a bin: no walk over empty columns.
            let next = self.bins.partition_point(|x| x.at[0] <= c);
            match self.bins.get(next) {
                Some(x) => c = x.at[0],
                None => break,
            }
        }
        bins.truncate(MAX_FEATURES);
        DrcTile {
            id: Some(id),
            markers: Vec::new(),
            bin: u32::try_from(self.bin).unwrap_or(u32::MAX),
            bins,
        }
    }
}

/// Whether rectangle `r` meets box `b`, edges included.
fn meets(r: sc_core::geom::Rect, b: [i64; 4]) -> bool {
    i64::from(r.lo.x) <= b[2]
        && i64::from(r.hi.x) >= b[0]
        && i64::from(r.lo.y) <= b[3]
        && i64::from(r.hi.y) >= b[1]
}

/// The bins of `v`: a marker is in the bin of the centre of its rectangle.
fn bins_of(v: &[Violation], bin: i64) -> Result<Vec<Bin>, Diagnostic> {
    let starts = units(v.len());
    let parts = sc_kernel::try_map(&starts, |_, &lo| {
        Ok(v[lo..v.len().min(lo + UNIT)]
            .iter()
            .map(|x| {
                let cx = (i64::from(x.rect.lo.x) + i64::from(x.rect.hi.x)).div_euclid(2);
                let cy = (i64::from(x.rect.lo.y) + i64::from(x.rect.hi.y)).div_euclid(2);
                let c = |p: i64| i32::try_from(p.div_euclid(bin.max(1))).unwrap_or(i32::MAX);
                (c(cx), c(cy), rule_index(x.rule))
            })
            .collect::<Vec<_>>())
    })?;
    let mut keys = parts.concat();
    sc_kernel::sort_by_key(&mut keys, |k| *k);
    // Runs of equal keys counted per unit, then the units joined: a run that crosses a unit edge
    // is two counts of one key, added at the join.
    let ustarts = units(keys.len());
    let runs = sc_kernel::try_map(&ustarts, |_, &lo| {
        let mut out: Vec<((i32, i32, u8), u32)> = Vec::new();
        for k in &keys[lo..keys.len().min(lo + UNIT)] {
            match out.last_mut() {
                Some((x, n)) if x == k => *n += 1,
                _ => out.push((*k, 1)),
            }
        }
        Ok(out)
    })?;
    let mut bins: Vec<Bin> = Vec::new();
    for ((c, r, k), n) in runs.into_iter().flatten() {
        match bins.last_mut() {
            Some(b) if b.at == [c, r] => match b.counts.last_mut() {
                Some((kk, nn)) if *kk == k => *nn += n,
                _ => b.counts.push((k, n)),
            },
            _ => bins.push(Bin {
                at: [c, r],
                counts: vec![(k, n)],
            }),
        }
    }
    Ok(bins)
}

impl ServedModel for DrcModel {
    fn ready_fields(&self) -> Map<String, Value> {
        let mut m = Map::new();
        m.insert("scope".to_owned(), self.scope.name().into());
        m.insert("markers".to_owned(), self.violations.len().into());
        m
    }

    fn into_any(self: Arc<Self>) -> Arc<dyn std::any::Any + Send + Sync> {
        self
    }
}

/// The edge of a bin in DBU for a library of `dbu_per_um`.
#[must_use]
pub fn bin_dbu(dbu_per_um: u32) -> i64 {
    BIN_UM * i64::from(dbu_per_um.max(1))
}

/// Checks the design of `snap` in `scope` and makes the model; `step` is told each phase.
///
/// # Errors
/// [`BuildError::Unavailable`] without a library set, [`BuildError::Cancelled`] after
/// `job.cancel()`, else [`BuildError::Failed`] with the diagnostic of the check.
pub fn build(
    snap: &Snapshot,
    scope: ScopeParam,
    job: &Job,
    step: &dyn Fn(&str),
) -> Result<DrcModel, BuildError> {
    let classify = |d: Diagnostic| {
        if job.is_cancelled() {
            BuildError::Cancelled
        } else if *d.code() == sc_drc::codes::NO_LIBRARY {
            BuildError::Unavailable(d)
        } else {
            BuildError::Failed(d)
        }
    };
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Err(BuildError::Unavailable(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the checkpoint has no library set, so it has no rules to check",
        )));
    };
    step("Checking the rules");
    let c = super::check::check_of(d, scope.scope(), job).map_err(classify)?;
    step("Indexing the markers");
    DrcModel::new(
        scope,
        (c.shapes, c.polygons, c.windows),
        c.violations,
        bin_dbu(libs.dbu_per_micron()),
    )
    .map_err(classify)
}

/// The model for a command: the served one of the scope, or on a served view without it the
/// error `APP1422`, or in a session a check made for the call.
///
/// # Errors
/// `APP1422` on a served view whose check of the scope is not ready; the error of the check.
pub fn model_for(ctx: &sc_kernel::Ctx, scope: ScopeParam) -> Result<Arc<DrcModel>, Diagnostic> {
    if let Some(m) = ctx
        .env
        .served
        .get(&crate::served::JobKey::Drc(scope).text())
        .and_then(|m| Arc::clone(m).downcast::<DrcModel>().ok())
    {
        return Ok(m);
    }
    if ctx.env.query_limits.is_some() {
        return Err(Diagnostic::new(
            crate::codes::SERVED_DRC_NOT_RUN,
            format!(
                "the rule check of scope `{}` of this view is not ready; run `route.check` with that scope and ask again when its job is `ready`",
                scope.name()
            ),
        ));
    }
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let bin = d
        .libs
        .as_deref()
        .map_or(BIN_UM, |l| bin_dbu(l.dbu_per_micron()));
    let c = super::check::check_of(d, scope.scope(), &ctx.env.job)?;
    DrcModel::new(scope, (c.shapes, c.polygons, c.windows), c.violations, bin).map(Arc::new)
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::many_single_char_names,
    reason = "test code with small hand-made numbers"
)]
mod tests {
    use sc_core::geom::{Point, Rect};
    use sc_drc::{Owner, Rule, Violation};
    use sc_tiles::{TileId, World};

    use super::{DrcModel, OwnerKey, ScopeParam};

    /// A sorted list of violations spread over a 2000 x 2000 µm die at 1000 DBU per µm, some
    /// long, a few rule kinds and layers, owners from a small set.
    fn sample(n: u32) -> Vec<Violation> {
        let mut v: Vec<Violation> = (0..n)
            .map(|i| {
                let h = crate::cts::tiles::hash(i);
                let x = i32::try_from(h % 2_000_000).unwrap();
                let y = i32::try_from((h / 7) % 2_000_000).unwrap();
                let long = i % 97 == 0;
                let (w, t) = if long {
                    (300_000, 140)
                } else {
                    (140, 20 + (h % 300) as i32)
                };
                Violation {
                    layer: u16::try_from(i % 4).unwrap(),
                    rect: Rect {
                        lo: Point { x, y },
                        hi: Point { x: x + w, y: y + t },
                    },
                    rule: Rule::ALL[(i % 5) as usize],
                    owners: [Some(Owner::Net(i % 13)), Some(Owner::Obstruction(i % 3))],
                    measure: None,
                }
            })
            .collect();
        sc_drc::violation::canonical(&mut v);
        v
    }

    fn model(v: Vec<Violation>) -> DrcModel {
        DrcModel::new(ScopeParam::All, (0, 0, 0), v, 40_000).unwrap()
    }

    #[test]
    fn the_indexes_list_what_a_scan_lists() {
        let m = model(sample(20_000));
        let v = &m.violations;
        for l in 0..4u16 {
            let r = m.layer_range(Some(l));
            let want: Vec<u32> = (0..v.len() as u32)
                .filter(|&i| v[i as usize].layer == l)
                .collect();
            assert_eq!(r.collect::<Vec<_>>(), want);
        }
        for rule in &Rule::ALL[..5] {
            let want: Vec<u32> = (0..v.len() as u32)
                .filter(|&i| v[i as usize].rule == *rule)
                .collect();
            assert_eq!(m.of_rule(*rule), want.as_slice());
        }
        let k = OwnerKey::Net(5);
        let want: Vec<u32> = (0..v.len() as u32)
            .filter(|&i| v[i as usize].owners.contains(&Some(Owner::Net(5))))
            .collect();
        let got: Vec<u32> = m.owner_entries(k).iter().map(|e| e.1).collect();
        assert_eq!(got, want);
        for b in [
            [0, 0, 100_000, 100_000],
            [500_000, 900_000, 520_000, 1_000_000],
            [-10, -10, 3_000_000, 3_000_000],
        ] {
            let want: Vec<u32> = (0..v.len() as u32)
                .filter(|&i| {
                    let r = v[i as usize].rect;
                    i64::from(r.lo.x) <= b[2]
                        && i64::from(r.hi.x) >= b[0]
                        && i64::from(r.lo.y) <= b[3]
                        && i64::from(r.hi.y) >= b[1]
                })
                .collect();
            assert_eq!(m.within(b).unwrap(), want, "{b:?}");
        }
    }

    #[test]
    fn the_bins_count_every_marker_once_and_a_tile_has_the_bins_it_meets() {
        let m = model(sample(5000));
        let world = World {
            origin: [0, 0],
            log2_side: 21,
            zmax: 6,
        };
        let root = m.bin_tile(&world, TileId { z: 0, x: 0, y: 0 });
        assert_eq!(
            root.bins.iter().map(sc_tiles::drc::Bin::total).sum::<u64>(),
            5000
        );
        // The four quarters have the bins of the root between them; a bin across the edge of
        // two quarters meets both.
        let mut quarters: Vec<sc_tiles::drc::Bin> = (0..4)
            .flat_map(|q| {
                m.bin_tile(
                    &world,
                    TileId {
                        z: 1,
                        x: q % 2,
                        y: q / 2,
                    },
                )
                .bins
            })
            .collect();
        quarters.sort_by_key(|b| (b.at[0], b.at[1]));
        quarters.dedup();
        assert_eq!(quarters, root.bins);
        // A tile far from every marker has no bin.
        assert_eq!(m.bin_tile(&world, TileId { z: 6, x: 63, y: 63 }).bins, []);
        // A marker tile of the whole die has every marker.
        assert_eq!(
            m.marker_tile(&world, TileId { z: 0, x: 0, y: 0 })
                .unwrap()
                .markers
                .len(),
            5000
        );
    }

    #[test]
    fn the_rule_numbers_of_a_tile_are_the_rule_kinds_of_the_checker() {
        let names: Vec<&str> = Rule::ALL.iter().map(|r| r.name()).collect();
        assert_eq!(names, sc_tiles::drc::RULES);
        for (i, r) in Rule::ALL.iter().enumerate() {
            assert_eq!(usize::from(super::rule_index(*r)), i);
        }
    }

    #[test]
    fn the_model_is_the_same_at_any_thread_count() {
        let one = rayon::ThreadPoolBuilder::new()
            .num_threads(1)
            .build()
            .unwrap();
        let four = rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .build()
            .unwrap();
        let world = World {
            origin: [0, 0],
            log2_side: 21,
            zmax: 6,
        };
        let id = TileId { z: 0, x: 0, y: 0 };
        let a = one.install(|| model(sample(30_000)));
        let b = four.install(|| model(sample(30_000)));
        assert_eq!(a.bin_tile(&world, id), b.bin_tile(&world, id));
        assert_eq!(
            a.marker_tile(&world, id).unwrap(),
            b.marker_tile(&world, id).unwrap()
        );
        assert_eq!(
            a.owner_entries(OwnerKey::Inst(2)),
            b.owner_entries(OwnerKey::Inst(2))
        );
    }
}
