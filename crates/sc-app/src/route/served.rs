//! The rule check of a served view: one per content id and scope, the job `drc:<scope>`. The
//! model keeps the violations of the check in their canonical order (layer, rectangle, rule,
//! owners); marker `n` of the scope is violation `n`. The queries and the tile layer read it
//! through three indexes made once with the model:
//!
//! - the markers of each rule kind, ascending: with the layer range (the list is sorted by layer
//!   first) a filter by rule and layer is a slice, and its count two binary searches;
//! - the markers of each owner (a net, or the instance of a pin or an obstruction), ascending;
//! - an item grid of the rectangles (`sc_grid::items`) for the tiles of the markers;
//! - the bins of [`BIN_UM`] µm: a marker is in the bin of the centre of its rectangle (the one
//!   definition, [`DrcModel::bin_of`]), each bin with the count of each rule kind and its markers,
//!   ascending.
//!
//! A query reads these indexes with a cursor that resumes (`query`): a page costs the page, a
//! count by rule and layer is binary searches, a count of a box the totals of its bins and the
//! markers of the bins it cuts. Only a filter by owner or by box with another filter walks
//! markers, under the work budget of the request.
//!
//! Every index is made in parallel in units of 4096 markers and merged in unit order, so it
//! does not depend on the thread count. Memory: the violations (48 bytes each), three `u32` per
//! marker for the rule lists, the grid and the bins, two to four per owner entry, and one entry
//! per non-empty bin.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::Snapshot;
use craft_kernel::Job;
use sc_drc::{Owner, Rule, Violation};
use sc_tiles::drc::{Bin, DrcTile, MAX_FEATURES, Marker};
use sc_tiles::{TileId, World};
use serde_json::{Map, Value};

use super::ScopeParam;
use craft_cmd_base::served::{BuildError, ServedModel};
use sc_grid::ItemGrid;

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
    /// The violations per rule kind and layer, counted once with the model.
    pub tally: std::collections::BTreeMap<(Rule, u16), u64>,
    by_rule: Vec<Vec<u32>>,
    owners: Vec<(OwnerKey, u32)>,
    grid: ItemGrid,
    bins: Vec<Bin>,
    /// `bin_ids[bin_start[k]..bin_start[k + 1]]` are the markers of bin `k`, ascending.
    bin_start: Vec<u32>,
    bin_ids: Vec<u32>,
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
        let parts = craft_kernel::try_map(&starts, |_, &lo| {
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
        let parts = craft_kernel::try_map(&starts, |_, &lo| {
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
        craft_kernel::sort_by_key(&mut owners, |e| *e);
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
        let (bins, bin_start, bin_ids) = bins_of(v, bin)?;
        let tally = super::check::tally(v)?;
        Ok(DrcModel {
            scope,
            shapes,
            polygons,
            windows,
            violations,
            bin,
            tally,
            by_rule,
            owners,
            grid,
            bins,
            bin_start,
            bin_ids,
        })
    }

    /// The bin of marker `i`: that of the centre of its rectangle (rounded down).
    #[must_use]
    pub fn bin_of(&self, i: u32) -> [i32; 2] {
        centre_bin(&self.violations[i as usize], self.bin)
    }

    /// The box of bin `at` in DBU, `[x0, y0, x1, y1]`, the upper edges outside.
    #[must_use]
    pub fn bin_box(&self, at: [i32; 2]) -> [i64; 4] {
        let e = self.bin;
        [
            i64::from(at[0]) * e,
            i64::from(at[1]) * e,
            i64::from(at[0]) * e + e,
            i64::from(at[1]) * e + e,
        ]
    }

    /// The bins, sorted by column and row.
    #[must_use]
    pub fn bins(&self) -> &[Bin] {
        &self.bins
    }

    /// The markers of bin `k` (an index into [`DrcModel::bins`]), ascending.
    #[must_use]
    pub fn bin_markers(&self, k: usize) -> &[u32] {
        &self.bin_ids[self.bin_start[k] as usize..self.bin_start[k + 1] as usize]
    }

    /// The bins whose box meets the half-open box `b`, in column and row order: their indexes.
    /// The cost is the columns of the box with a bin and the bins found.
    #[must_use]
    pub fn bins_in(&self, b: [i64; 4]) -> Vec<usize> {
        let col = |v: i64| i32::try_from(v.div_euclid(self.bin)).unwrap_or(i32::MAX);
        if b[2] <= b[0] || b[3] <= b[1] {
            return Vec::new();
        }
        let (c0, c1, r0, r1) = (col(b[0]), col(b[2] - 1), col(b[1]), col(b[3] - 1));
        let mut out = Vec::new();
        let mut c = c0;
        loop {
            let a = self.bins.partition_point(|x| (x.at[0], x.at[1]) < (c, r0));
            if a >= self.bins.len() || self.bins[a].at[0] > c1 {
                break;
            }
            c = self.bins[a].at[0];
            let a = self.bins.partition_point(|x| (x.at[0], x.at[1]) < (c, r0));
            let z = self.bins.partition_point(|x| (x.at[0], x.at[1]) <= (c, r1));
            out.extend(a..z);
            c += 1;
            if c > c1 {
                break;
            }
        }
        out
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
        let kept = craft_kernel::try_map(&chunks, |_, ch| {
            Ok(ch
                .iter()
                .copied()
                .filter(|&i| meets(v[i as usize].rect, b))
                .collect::<Vec<u32>>())
        })?;
        let mut out = kept.concat();
        craft_kernel::sort_by_key(&mut out, |&i| i);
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

/// What a marker query asks: the filters, each optional.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Select {
    /// Rule kinds by number (`Rule::ALL`), ascending and without repeats.
    pub rules: Option<Vec<u8>>,
    /// A library layer.
    pub layer: Option<u16>,
    /// An owner.
    pub owner: Option<OwnerKey>,
    /// A half-open box `[x0, y0, x1, y1]` in DBU: a marker is in when the centre of its
    /// rectangle is (the definition of the bins).
    pub within: Option<[i64; 4]>,
}

/// What a walk found: the markers of a page, whether one more matched, whether the work budget
/// cut it (then `last` is the last marker looked at, the cursor to resume from), and the markers
/// it looked at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walked {
    /// The markers of the page.
    pub ids: Vec<u32>,
    /// One more marker matches after the page.
    pub more: bool,
    /// The budget stopped the walk.
    pub cut: bool,
    /// The last marker looked at.
    pub last: Option<u32>,
    /// The markers looked at.
    pub work: u64,
}

/// The candidates of a query after a cursor, in the order of the query, with whether each still
/// needs the full test.
enum Source<'a> {
    /// A run of marker numbers, all of which match.
    Range(std::ops::Range<u32>),
    /// A slice of marker numbers, all of which match.
    Slice(&'a [u32]),
    /// Several sorted slices merged, all of which match.
    Merge(Vec<&'a [u32]>),
    /// The entries of an owner, to test.
    Owner(&'a [(OwnerKey, u32)]),
    /// Bins in order: the bin, its markers after the cursor, and whether the bin lies inside
    /// the box (its markers then need no test of the box).
    Bins(Vec<(usize, &'a [u32], bool)>),
}

impl DrcModel {
    /// Whether marker `i` passes the filters of `s`; `inside` says that its bin lies in the box.
    fn passes(&self, i: u32, s: &Select, inside: bool) -> bool {
        let v = &self.violations[i as usize];
        if let Some(r) = &s.rules
            && r.binary_search(&rule_index(v.rule)).is_err()
        {
            return false;
        }
        if s.layer.is_some_and(|l| l != v.layer) {
            return false;
        }
        if let Some(k) = s.owner
            && !v
                .owners
                .iter()
                .flatten()
                .any(|o| OwnerKey::of(*o) == Some(k))
        {
            return false;
        }
        if !inside && let Some(b) = s.within {
            let c = centre(v);
            if c[0] < b[0] || c[0] >= b[2] || c[1] < b[1] || c[1] >= b[3] {
                return false;
            }
        }
        true
    }

    /// The candidates of `s` after marker `after`, in the order of the query: by marker, or with
    /// a box by bin and then marker.
    fn source(&self, s: &Select, after: Option<u32>) -> Source<'_> {
        let from = after.map_or(0, |a| a.saturating_add(1));
        if let Some(b) = s.within {
            let cursor = after.map(|a| self.bin_of(a));
            let mut out = Vec::new();
            for k in self.bins_in(b) {
                let at = self.bins[k].at;
                let ids = self.bin_markers(k);
                let ids = match cursor {
                    Some(c) if (at[0], at[1]) < (c[0], c[1]) => continue,
                    Some(c) if at == c => &ids[ids.partition_point(|&i| i < from)..],
                    _ => ids,
                };
                let bb = self.bin_box(at);
                let inside = bb[0] >= b[0] && bb[1] >= b[1] && bb[2] <= b[2] && bb[3] <= b[3];
                out.push((k, ids, inside));
            }
            return Source::Bins(out);
        }
        if let Some(k) = s.owner {
            let e = self.owner_entries(k);
            return Source::Owner(&e[e.partition_point(|x| x.1 < from)..]);
        }
        let range = self.layer_range(s.layer);
        let lo = range.start.max(from);
        match &s.rules {
            None => Source::Range(lo..range.end.max(lo)),
            Some(r) => {
                let slices: Vec<&[u32]> = r
                    .iter()
                    .map(|&k| {
                        let all = &self.by_rule[usize::from(k).min(self.by_rule.len() - 1)];
                        let a = all.partition_point(|&i| i < lo);
                        let z = all.partition_point(|&i| i < range.end);
                        &all[a..z.max(a)]
                    })
                    .collect();
                if slices.len() == 1 {
                    Source::Slice(slices[0])
                } else {
                    Source::Merge(slices)
                }
            }
        }
    }

    /// Walks `s` after marker `after`, keeping at most `keep` markers (and noting one more), and
    /// looking at no more than `budget` markers.
    fn walk(&self, s: &Select, after: Option<u32>, keep: usize, budget: u64) -> Walked {
        let mut w = Walked::default();
        let visit = |i: u32, test: bool, inside: bool, w: &mut Walked| -> bool {
            if w.work >= budget {
                w.cut = true;
                return false;
            }
            w.work += 1;
            w.last = Some(i);
            if test && !self.passes(i, s, inside) {
                return true;
            }
            if w.ids.len() == keep {
                w.more = true;
                return false;
            }
            w.ids.push(i);
            true
        };
        match self.source(s, after) {
            Source::Range(r) => {
                for i in r {
                    if !visit(i, false, true, &mut w) {
                        break;
                    }
                }
            }
            Source::Slice(sl) => {
                for &i in sl {
                    if !visit(i, false, true, &mut w) {
                        break;
                    }
                }
            }
            Source::Merge(sls) => {
                let mut pos = vec![0usize; sls.len()];
                loop {
                    let next = (0..sls.len())
                        .filter(|&k| pos[k] < sls[k].len())
                        .min_by_key(|&k| sls[k][pos[k]]);
                    let Some(k) = next else { break };
                    let i = sls[k][pos[k]];
                    pos[k] += 1;
                    if !visit(i, false, true, &mut w) {
                        break;
                    }
                }
            }
            Source::Owner(e) => {
                let test = s.rules.is_some() || s.layer.is_some();
                for x in e {
                    if !visit(x.1, test, true, &mut w) {
                        break;
                    }
                }
            }
            Source::Bins(bins) => {
                'bins: for (_, ids, inside) in bins {
                    for &i in ids {
                        if !visit(i, true, inside, &mut w) {
                            break 'bins;
                        }
                    }
                }
            }
        }
        w
    }

    /// A page of `limit` markers of `s` after marker `after`, looking at no more than `budget`
    /// markers. The cost is the page, and with a filter that is tested (an owner with a rule or
    /// a layer, a box) the markers looked at.
    #[must_use]
    pub fn page(&self, s: &Select, after: Option<u32>, limit: usize, budget: u64) -> Walked {
        self.walk(s, after, limit, budget)
    }

    /// The number of markers of `s` after marker `after` (all with none), whether the budget cut
    /// it (then it is a lower bound), and the markers looked at. A count by rule and layer is
    /// binary searches; of an owner alone the length of its entries; of a box with rules only
    /// the totals of the bins inside it and the markers of the bins it cuts; anything else walks.
    #[must_use]
    pub fn count(&self, s: &Select, after: Option<u32>, budget: u64) -> (u64, bool, u64) {
        match self.source(s, after) {
            Source::Range(r) => (u64::from(r.end - r.start), false, 0),
            Source::Slice(sl) => (sl.len() as u64, false, 0),
            Source::Merge(sls) => (sls.iter().map(|x| x.len() as u64).sum(), false, 0),
            Source::Owner(e) if s.rules.is_none() && s.layer.is_none() => {
                (e.len() as u64, false, 0)
            }
            Source::Bins(bins) if s.owner.is_none() && s.layer.is_none() => {
                let mut n = 0u64;
                let mut work = 0u64;
                let cursor_bin = after.map(|a| self.bin_of(a));
                for (k, ids, inside) in bins {
                    if inside && Some(self.bins[k].at) != cursor_bin {
                        // The totals of the bin: its markers are all in the box.
                        n += self.bins[k]
                            .counts
                            .iter()
                            .filter(|(r, _)| {
                                s.rules.as_ref().is_none_or(|x| x.binary_search(r).is_ok())
                            })
                            .map(|(_, c)| u64::from(*c))
                            .sum::<u64>();
                        continue;
                    }
                    for &i in ids {
                        if work >= budget {
                            return (n, true, work);
                        }
                        work += 1;
                        if self.passes(i, s, inside) {
                            n += 1;
                        }
                    }
                }
                (n, false, work)
            }
            _ => {
                let w = self.walk(s, after, usize::MAX, budget);
                let n = w.ids.len() as u64;
                (n, w.cut, w.work)
            }
        }
    }
}

/// Whether rectangle `r` meets box `b`, edges included.
fn meets(r: craft_core::geom::Rect, b: [i64; 4]) -> bool {
    i64::from(r.lo.x) <= b[2]
        && i64::from(r.hi.x) >= b[0]
        && i64::from(r.lo.y) <= b[3]
        && i64::from(r.hi.y) >= b[1]
}

/// The centre of the rectangle of `v`, rounded down.
#[must_use]
pub fn centre(v: &Violation) -> [i64; 2] {
    [
        (i64::from(v.rect.lo.x) + i64::from(v.rect.hi.x)).div_euclid(2),
        (i64::from(v.rect.lo.y) + i64::from(v.rect.hi.y)).div_euclid(2),
    ]
}

fn centre_bin(v: &Violation, bin: i64) -> [i32; 2] {
    let c = centre(v);
    let f = |p: i64| i32::try_from(p.div_euclid(bin.max(1))).unwrap_or(i32::MAX);
    [f(c[0]), f(c[1])]
}

/// The bins of `v` with their counts per rule kind, and the markers of each bin.
#[allow(clippy::type_complexity, reason = "the three arrays of the bin index")]
fn bins_of(v: &[Violation], bin: i64) -> Result<(Vec<Bin>, Vec<u32>, Vec<u32>), Diagnostic> {
    let starts = units(v.len());
    let parts = craft_kernel::try_map(&starts, |_, &lo| {
        Ok((lo..v.len().min(lo + UNIT))
            .map(|i| {
                let b = centre_bin(&v[i], bin);
                (b[0], b[1], to_u32(i))
            })
            .collect::<Vec<_>>())
    })?;
    let mut keys = parts.concat();
    craft_kernel::sort_by_key(&mut keys, |k| *k);
    // The first entry of each bin, found per unit and joined in order.
    let ustarts = units(keys.len());
    let firsts = craft_kernel::try_map(&ustarts, |_, &lo| {
        Ok((lo..keys.len().min(lo + UNIT))
            .filter(|&i| i == 0 || (keys[i].0, keys[i].1) != (keys[i - 1].0, keys[i - 1].1))
            .map(to_u32)
            .collect::<Vec<u32>>())
    })?;
    let mut bin_start: Vec<u32> = firsts.concat();
    let ids: Vec<u32> = keys.iter().map(|k| k.2).collect();
    let nb = bin_start.len();
    bin_start.push(to_u32(keys.len()));
    let idx: Vec<usize> = (0..nb).collect();
    let bins = craft_kernel::try_map(&idx, |_, &k| {
        let (a, z) = (bin_start[k] as usize, bin_start[k + 1] as usize);
        let mut counts = [0u32; 32];
        for &i in &ids[a..z] {
            counts[usize::from(rule_index(v[i as usize].rule))] += 1;
        }
        Ok(Bin {
            at: [keys[a].0, keys[a].1],
            counts: counts
                .iter()
                .enumerate()
                .filter(|(_, n)| **n > 0)
                .map(|(r, n)| (u8::try_from(r).unwrap_or(0), *n))
                .collect(),
        })
    })?;
    Ok((bins, bin_start, ids))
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

    fn provide(self: Arc<Self>, key: &str, into: &mut craft_kernel::provided::Provided) {
        into.put_keyed(key, self);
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
    let c = super::check::check_of(d, scope.scope(), super::check::Masks::Check, job)
        .map_err(classify)?;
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
pub fn model_for(ctx: &craft_kernel::Ctx, scope: ScopeParam) -> Result<Arc<DrcModel>, Diagnostic> {
    if let Some(m) = ctx
        .env
        .provided
        .get_keyed::<DrcModel>(&crate::served::JobKey::Drc(scope).text())
    {
        return Ok(m);
    }
    if ctx.env.served_view {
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
    let c = super::check::check_of(d, scope.scope(), super::check::Masks::Check, &ctx.env.job)?;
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
    use craft_core::geom::{Point, Rect};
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

    use super::{Select, Walked, centre};

    /// All the markers of `s` in the order of the query, by a scan.
    fn brute(m: &DrcModel, s: &Select) -> Vec<u32> {
        let v = &m.violations;
        let mut out: Vec<u32> = (0..v.len() as u32)
            .filter(|&i| {
                let x = &v[i as usize];
                s.rules
                    .as_ref()
                    .is_none_or(|r| r.contains(&super::rule_index(x.rule)))
                    && s.layer.is_none_or(|l| l == x.layer)
                    && s.owner.is_none_or(|k| {
                        x.owners
                            .iter()
                            .flatten()
                            .any(|o| OwnerKey::of(*o) == Some(k))
                    })
                    && s.within.is_none_or(|b| {
                        let c = centre(x);
                        c[0] >= b[0] && c[0] < b[2] && c[1] >= b[1] && c[1] < b[3]
                    })
            })
            .collect();
        if s.within.is_some() {
            out.sort_by_key(|&i| (m.bin_of(i), i));
        }
        out
    }

    /// Every page of `s` of `limit` markers, resumed by the cursor, and the most work of one.
    fn pages(m: &DrcModel, s: &Select, limit: usize, budget: u64) -> (Vec<u32>, u64, usize) {
        let (mut all, mut most, mut n) = (Vec::new(), 0, 0);
        let mut after = None;
        loop {
            let w: Walked = m.page(s, after, limit, budget);
            most = most.max(w.work);
            n += 1;
            all.extend(&w.ids);
            after = if w.cut {
                w.last
            } else if w.more {
                w.ids.last().copied()
            } else {
                None
            };
            if after.is_none() {
                return (all, most, n);
            }
        }
    }

    /// A page costs the page, a count by rule and layer nothing but binary searches, a count of a
    /// box the bins it cuts; the pages resumed by their cursor are the list a scan gives.
    #[test]
    fn a_page_costs_the_page_and_a_count_the_bins_it_cuts() {
        let m = model(sample(60_000));
        let all = Select::default();
        let w = m.page(&all, Some(30_000), 50, u64::MAX);
        assert_eq!(w.ids, (30_001..30_051).collect::<Vec<u32>>());
        assert_eq!(w.work, 51, "the page and one more");
        let rl = Select {
            rules: Some(vec![3]),
            layer: Some(2),
            ..Select::default()
        };
        let (got, most, _) = pages(&m, &rl, 50, u64::MAX);
        assert_eq!(got, brute(&m, &rl));
        assert!(most <= 51, "{most}");
        assert_eq!(m.count(&rl, None, u64::MAX), (got.len() as u64, false, 0));
        let two = Select {
            rules: Some(vec![0, 3]),
            ..Select::default()
        };
        let (got, most, _) = pages(&m, &two, 50, u64::MAX);
        assert_eq!(got, brute(&m, &two));
        assert!(most <= 51);
        assert_eq!(m.count(&two, None, u64::MAX).2, 0);
        // A count after a marker is the count of those after it.
        let k = got[100];
        assert_eq!(m.count(&two, Some(k), u64::MAX).0, (got.len() - 101) as u64);
        // A box on the bins: the totals of the bins, no marker looked at.
        let aligned = Select {
            within: Some([0, 0, 400_000, 400_000]),
            ..Select::default()
        };
        let (n, cut, work) = m.count(&aligned, None, u64::MAX);
        assert_eq!((n, cut, work), (brute(&m, &aligned).len() as u64, false, 0));
        // A box that cuts bins looks at the markers of the bins it cuts only.
        let cutting = Select {
            within: Some([20_000, 20_000, 420_000, 420_000]),
            ..Select::default()
        };
        let (n, _, work) = m.count(&cutting, None, u64::MAX);
        assert_eq!(n, brute(&m, &cutting).len() as u64);
        let edge: u64 = m
            .bins_in(cutting.within.unwrap())
            .into_iter()
            .filter(|&k| {
                let b = m.bin_box(m.bins()[k].at);
                !(b[0] >= 20_000 && b[1] >= 20_000 && b[2] <= 420_000 && b[3] <= 420_000)
            })
            .map(|k| m.bin_markers(k).len() as u64)
            .sum();
        assert_eq!(work, edge);
        let (got, _, _) = pages(&m, &cutting, 50, u64::MAX);
        assert_eq!(got, brute(&m, &cutting));
    }

    /// The markers of a bin are the bin's count: one definition, the centre.
    #[test]
    fn a_bin_filter_lists_what_the_bin_counts() {
        let m = model(sample(30_000));
        for (k, b) in m.bins().iter().enumerate().take(40) {
            let s = Select {
                within: Some(m.bin_box(b.at)),
                ..Select::default()
            };
            assert_eq!(m.count(&s, None, u64::MAX).0, b.total(), "bin {k}");
            assert_eq!(pages(&m, &s, 7, u64::MAX).0, m.bin_markers(k));
        }
    }

    /// A walk under a small budget is cut, and resumed it gives the rest.
    #[test]
    fn a_walk_past_the_budget_is_cut_and_resumes() {
        let m = model(sample(30_000));
        let s = Select {
            owner: Some(OwnerKey::Net(5)),
            layer: Some(1),
            ..Select::default()
        };
        let (n, cut, work) = m.count(&s, None, 100);
        assert!(cut && work == 100 && n < brute(&m, &s).len() as u64);
        let (got, most, calls) = pages(&m, &s, 20, 100);
        assert_eq!(got, brute(&m, &s));
        assert!(most <= 100 && calls > 1);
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
