//! The assignment of one strip: the cost of an iroute on a track, the scan for the best track, the
//! order of the iroutes and the repair of an overlap in iteration 1 (the track assignment of the
//! reference, `FlexTAWorker`).
//!
//! The cost of an iroute on a track is `max(drc + dir + pin - align, 0)`:
//! - `drc`: the overlap of its wire and vias with the intervals of fixed shapes and of the
//!   iroutes placed (weighted 0.05 in iteration 0, 32 in iteration 1), at least two pitches;
//! - `dir`: the distance to the side of the `GCell` the next wire of the net lies on, times how
//!   many wires there are;
//! - `pin`: the distance to the pin coordinate, 4 pitches more when it is not 0, and 32 more
//!   on a one-direction layer when no via to the layer above or below can span the distance;
//! - `align`: a pitch and 4 pitches when a wire of the same net is on the track in the span.
//!
//! **Serial chain.** One strip runs its iroutes in the order of the queue (cost, then id): that
//! order is the result. Strips are the parallel units; layers of the direction are not split
//! because the costs of the vias of one layer reach its neighbours of the direction two layers
//! away.

use std::collections::BTreeSet;

use super::cost::{Bx, LayerStore, NO_NET};
use super::iroute::{Iroute, make_iroutes};
use super::{NONE, Shared, State, Strip};

/// Times an iroute is placed in one strip and iteration.
const MAX_RETRY: u32 = 1;
/// The weight of the distance to a pin, in pitches.
const PIN_COST: i64 = 4;
/// The weight of a track with a wire of the same net, in pitches.
const ALIGN_COST: i64 = 4;
/// The weight of an overlap in iteration 1, and the price of a pin that no via can span.
const DRC_COST: i64 = 32;

/// The worker of one strip.
pub(super) struct Worker<'a> {
    pub sh: &'a Shared<'a>,
    pub strip: &'a Strip,
    pub iter: u8,
    pub h: bool,
    /// The stores of the layers of the direction, by layer of the range.
    pub stores: Vec<Option<LayerStore>>,
    pub irs: Vec<Iroute>,
    /// The queue: (minus the cost, id).
    pub queue: BTreeSet<(i64, u32)>,
    pub hard: bool,
    pub num_assigned: u64,
    pub tot_cost: i64,
    /// The guides that found no track in their `GCell`.
    pub no_track: Vec<u32>,
}

/// What a strip gives back.
pub(super) struct UnitOut {
    /// The guide, its track, and its span, for each iroute of the strip.
    pub placed: Vec<(u32, i32, i32, i32)>,
    pub no_track: Vec<u32>,
    pub num_assigned: u64,
    pub tot_cost: i64,
    pub iroutes: u64,
    pub bytes: usize,
}

struct Best {
    cost: i64,
    loc: i32,
    idx: i64,
    drc: i64,
}

impl<'a> Worker<'a> {
    pub fn new(sh: &'a Shared<'a>, st: &State, strip: &'a Strip, iter: u8) -> Worker<'a> {
        Worker::build(sh, strip, iter, make_iroutes(sh, st, strip, iter))
    }

    /// A worker over the given iroutes (in iteration 1 they hold their tracks).
    pub fn build(sh: &'a Shared<'a>, strip: &'a Strip, iter: u8, irs: Vec<Iroute>) -> Worker<'a> {
        let n = sh.kit.layers.len();
        let h = strip.horizontal;
        let mut stores: Vec<Option<LayerStore>> = (0..n).map(|_| None).collect();
        let (low, high) = strip.route.across(h);
        for &l in &strip.layers {
            let tracks: Vec<i32> = sh.kit.layers[l]
                .tracks
                .iter()
                .copied()
                .filter(|&t| t >= low && t < high && !sh.out_of_die(l, t, h))
                .collect();
            stores[l] = Some(LayerStore::new(tracks));
        }
        let mut w = Worker {
            sh,
            strip,
            iter,
            h,
            stores,
            irs,
            queue: BTreeSet::new(),
            hard: false,
            num_assigned: 0,
            tot_cost: 0,
            no_track: Vec::new(),
        };
        w.init_fixed();
        w.init_costs();
        w
    }

    /// The fixed shapes of the extended box as intervals on the tracks.
    fn init_fixed(&mut self) {
        let sh = self.sh;
        let h = self.h;
        let n = sh.kit.layers.len();
        for &l in &self.strip.layers.clone() {
            let width = sh.kit.layers[l].width;
            let mut found = Vec::new();
            sh.fixed.each(l, self.strip.ext, &mut |s| found.push(*s));
            for s in found {
                // The shape shrunk by one, as the reference reads the bounds of its query.
                let shrunk = s.rect.bloat(-1);
                let (bloat, table) = match s.kind {
                    super::cost::Kind::Pin => ((1.5f32 * width as f32) as i32, None),
                    _ => sh.bloat_of(l, s.kind, s.rect, h),
                };
                self.fixed_block(shrunk, (bloat, table, width / 2), l, s.net, false);
                if s.kind == super::cost::Kind::Supply {
                    if l >= 1 {
                        let pad = Bx::from_rect(sh.kit.pairs[l - 1].top);
                        if pad.min_dxdy() > width {
                            let (d, table) = sh.obs_via_bloat(l, pad, s.rect);
                            let half = pad.min_dxdy() / 2;
                            self.fixed_block(shrunk, (d, table, half), l, s.net, true);
                        }
                    }
                    if l + 1 < n {
                        let pad = Bx::from_rect(sh.kit.pairs[l].bottom);
                        if pad.min_dxdy() > width {
                            let (d, table) = sh.obs_via_bloat(l, pad, s.rect);
                            let half = pad.min_dxdy() / 2;
                            self.fixed_block(shrunk, (d, table, half), l, s.net, true);
                        }
                    }
                }
            }
        }
        for st in self.stores.iter_mut().flatten() {
            for t in st.planar.iter_mut().chain(&mut st.fat) {
                t.freeze();
            }
        }
    }

    /// The costs at the start: in iteration 0 the order key of each iroute; in iteration 1 the
    /// figures of every iroute are in the stores and the cost of each is its overlap.
    fn init_costs(&mut self) {
        let sh = self.sh;
        if self.iter == 0 {
            for ir in &mut self.irs {
                let pitch = i64::from(sh.pitch[usize::from(ir.layer)]);
                ir.cost =
                    i64::from(ir.e) - i64::from(ir.b) + i64::from(ir.pin.is_some()) * pitch * 1000;
            }
            return;
        }
        for id in 0..self.irs.len() {
            for k in 0..=self.irs[id].vias.len() {
                self.shape(id, k, true);
                self.mod_cost(id, k, true, None);
            }
        }
        for id in 0..self.irs.len() {
            if self.irs[id].ext {
                continue;
            }
            let track = self.irs[id].track;
            let (_, drc) = self.get_cost(id, track);
            self.irs[id].cost = drc;
            self.tot_cost += drc;
        }
    }

    fn enqueue(&mut self, id: usize) {
        let key = (-self.irs[id].cost, id as u32);
        self.queue.insert(key);
        self.irs[id].queued = Some(key);
    }

    fn dequeue(&mut self, id: usize) {
        if let Some(key) = self.irs[id].queued.take() {
            self.queue.remove(&key);
        }
    }

    /// Queues the iroutes of the current mode: in iteration 0 all, in iteration 1 those with an
    /// overlap; the clock nets in the hard mode only.
    pub fn sort_iroutes(&mut self) {
        for id in 0..self.irs.len() {
            let ir = &self.irs[id];
            if ir.ext || self.hard != ir.clock {
                continue;
            }
            if self.iter == 0 || ir.cost != 0 {
                self.enqueue(id);
            }
        }
    }

    /// The assignment of the strip.
    pub fn run(mut self) -> UnitOut {
        if self.iter == 0 {
            self.hard = true;
            self.sort_iroutes();
            self.assign();
            self.hard = false;
        }
        self.sort_iroutes();
        self.assign();
        let bytes = self
            .stores
            .iter()
            .flatten()
            .map(LayerStore::bytes)
            .sum::<usize>()
            + self.irs.len() * std::mem::size_of::<Iroute>();
        let placed = self
            .irs
            .iter()
            .filter(|i| !i.ext && i.track != NONE && !self.no_track.contains(&i.guide))
            .map(|i| (i.guide, i.track, i.b, i.e))
            .collect();
        let iroutes = self.irs.iter().filter(|i| !i.ext).count() as u64;
        UnitOut {
            placed,
            no_track: self.no_track,
            num_assigned: self.num_assigned,
            tot_cost: self.tot_cost,
            iroutes,
            bytes,
        }
    }

    fn assign(&mut self) {
        while let Some(&key) = self.queue.iter().next() {
            self.queue.remove(&key);
            let id = key.1 as usize;
            self.irs[id].queued = None;
            if self.irs[id].assigned >= MAX_RETRY {
                continue;
            }
            self.assign_iroute(id);
            self.num_assigned += 1;
        }
    }

    fn assign_iroute(&mut self, id: usize) {
        let mut pins: BTreeSet<u32> = BTreeSet::new();
        let nfig = self.irs[id].vias.len() + 1;
        if self.iter > 0 {
            for k in 0..nfig {
                self.shape(id, k, false);
                self.mod_cost(id, k, false, Some(&mut pins));
            }
            self.tot_cost -= self.irs[id].cost;
        }
        let Some((l, i1, i2)) = self.avail_tracks(id) else {
            // No track in the GCell: the iroute stays where it was, unplaced.
            let guide = self.irs[id].guide;
            self.no_track.push(guide);
            self.irs[id].assigned += 1;
            self.irs[id].track = NONE;
            return;
        };
        let loc = self.best_track(id, l, i1, i2);
        self.irs[id].track = loc;
        for k in 0..nfig {
            let p = if self.iter == 0 {
                None
            } else {
                Some(&mut pins)
            };
            self.mod_cost(id, k, true, p);
            self.shape(id, k, true);
        }
        self.irs[id].assigned += 1;
        if self.iter > 0 {
            self.update_others(&pins);
        }
    }

    fn update_others(&mut self, pins: &BTreeSet<u32>) {
        for &p in pins {
            let id = p as usize;
            if self.irs[id].clock && !self.hard {
                continue;
            }
            self.dequeue(id);
            let track = self.irs[id].track;
            self.tot_cost -= self.irs[id].cost;
            let (_, drc) = self.get_cost(id, track);
            self.irs[id].cost = drc;
            self.tot_cost += drc;
            if drc != 0 && self.irs[id].assigned < MAX_RETRY {
                self.enqueue(id);
            }
        }
    }

    /// The layer and the index range of the tracks inside the `GCell` of the start of the guide.
    fn avail_tracks(&self, id: usize) -> Option<(usize, i64, i64)> {
        let sh = self.sh;
        let h = self.h;
        let ir = &self.irs[id];
        let l = usize::from(ir.layer);
        let g = sh.guides.all[ir.guide as usize];
        let cell = sh.ends(&g).0;
        let cb = Bx {
            x0: sh.kit.xs[usize::from(cell.0)],
            y0: sh.kit.ys[usize::from(cell.1)],
            x1: sh.kit.xs[usize::from(cell.0) + 1],
            y1: sh.kit.ys[usize::from(cell.1) + 1],
        };
        let (mut lo, mut hi) = cb.across(h);
        hi -= 1;
        if sh.unidirectional[l] {
            let n = sh.kit.layers.len();
            let pair = if l + 1 < n {
                sh.kit.pairs[l]
            } else {
                sh.kit.pairs[l - 1]
            };
            let t = Bx::from_rect(pair.bottom);
            let t = {
                let u = Bx::from_rect(pair.top);
                Bx {
                    x0: t.x0.min(u.x0),
                    y0: t.y0.min(u.y0),
                    x1: t.x1.max(u.x1),
                    y1: t.y1.max(u.y1),
                }
            };
            let (dlo, dhi) = sh.die.across(h);
            let half = if h { t.dy() / 2 } else { t.dx() / 2 };
            let diff_low = dlo - (lo - half);
            let diff_high = hi + half - dhi;
            if diff_low > 0 {
                lo += diff_low;
            }
            if diff_high > 0 {
                hi -= diff_high;
            }
        }
        let (a, b) = self.track_span(l, lo, hi);
        (b >= a).then_some((l, a, b))
    }

    fn try_track(&self, id: usize, l: usize, i: i64, best: &mut Best) {
        let loc = self.stores[l].as_ref().expect("layer store").tracks[i as usize];
        let (cost, drc) = self.get_cost(id, loc);
        best.drc = drc;
        if self.iter == 0 {
            if cost < best.cost {
                best.cost = cost;
                best.loc = loc;
                best.idx = i;
            }
        } else if drc < best.cost {
            best.cost = drc;
            best.loc = loc;
            best.idx = i;
        }
    }

    /// The scan of the reference: from the pin coordinate or from the side the net continues
    /// on, ending at the first track with no overlap.
    fn best_track(&mut self, id: usize, l: usize, idx1: i64, idx2: i64) -> i32 {
        let mut best = Best {
            cost: i64::from(u32::MAX),
            loc: 0,
            idx: -1,
            drc: 0,
        };
        let (pin, dir) = (self.irs[id].pin, self.irs[id].next_dir);
        if let Some(pc) = pin {
            let tracks = &self.stores[l].as_ref().expect("layer store").tracks;
            let start = (tracks.partition_point(|&t| t < pc) as i64)
                .min(idx2)
                .max(idx1);
            if dir > 0 {
                let mut i = start;
                while i <= idx2 {
                    self.try_track(id, l, i, &mut best);
                    if best.drc == 0 {
                        break;
                    }
                    i += 1;
                }
                if best.drc != 0 {
                    let mut i = start - 1;
                    while i >= idx1 {
                        self.try_track(id, l, i, &mut best);
                        if best.drc == 0 {
                            break;
                        }
                        i -= 1;
                    }
                }
            } else if dir == 0 {
                for i in 0..=(idx2 - idx1) {
                    let cur = start + i;
                    if cur >= idx1 && cur <= idx2 {
                        self.try_track(id, l, cur, &mut best);
                    }
                    if best.drc == 0 {
                        break;
                    }
                    let cur = start - i - 1;
                    if cur >= idx1 && cur <= idx2 {
                        self.try_track(id, l, cur, &mut best);
                    }
                    if best.drc == 0 {
                        break;
                    }
                }
            } else {
                let mut i = start;
                while i >= idx1 {
                    self.try_track(id, l, i, &mut best);
                    if best.drc == 0 {
                        break;
                    }
                    i -= 1;
                }
                if best.drc != 0 {
                    let mut i = start + 1;
                    while i <= idx2 {
                        self.try_track(id, l, i, &mut best);
                        if best.drc == 0 {
                            break;
                        }
                        i += 1;
                    }
                }
            }
        } else if dir > 0 {
            let mut i = idx2;
            while i >= idx1 {
                self.try_track(id, l, i, &mut best);
                if best.drc == 0 {
                    break;
                }
                i -= 1;
            }
        } else if dir == 0 {
            let mid = (idx1 + idx2) / 2;
            let mut i = mid;
            while i <= idx2 {
                self.try_track(id, l, i, &mut best);
                if best.drc == 0 {
                    break;
                }
                i += 1;
            }
            if best.drc != 0 {
                let mut i = mid - 1;
                while i >= idx1 {
                    self.try_track(id, l, i, &mut best);
                    if best.drc == 0 {
                        break;
                    }
                    i -= 1;
                }
            }
        } else {
            let mut i = idx1;
            while i <= idx2 {
                self.try_track(id, l, i, &mut best);
                if best.drc == 0 {
                    break;
                }
                i += 1;
            }
        }
        debug_assert!(best.idx >= 0, "a range of tracks gives a best track");
        // The cost kept is that of the last track looked at, as in the reference.
        self.tot_cost += best.drc;
        self.irs[id].cost = best.drc;
        best.loc
    }

    /// The cost of iroute `id` on `track`, and its overlap.
    pub fn get_cost(&self, id: usize, track: i32) -> (i64, i64) {
        let sh = self.sh;
        let ir = &self.irs[id];
        let pitch = i64::from(sh.pitch[usize::from(ir.layer)]);
        let raw = self.drc_cost(id, track);
        let drc = if self.iter == 0 {
            (0.05 * raw as f64) as i64
        } else {
            DRC_COST * raw
        };
        let dir = self.next_dir_cost(id, track);
        let tp = self.pin_cost(id, track);
        let pin = if tp == 0 { 0 } else { PIN_COST * pitch + tp };
        let ta = self.align_cost(id, track);
        let align = if ta == 0 { 0 } else { ALIGN_COST * pitch + ta };
        ((drc + dir + pin - align).max(0), raw)
    }

    fn next_dir_cost(&self, id: usize, track: i32) -> i64 {
        let sh = self.sh;
        let ir = &self.irs[id];
        let g = sh.guides.all[ir.guide as usize];
        let end = sh.ends(&g).1;
        let cb = Bx {
            x0: sh.kit.xs[usize::from(end.0)],
            y0: sh.kit.ys[usize::from(end.1)],
            x1: sh.kit.xs[usize::from(end.0) + 1],
            y1: sh.kit.ys[usize::from(end.1) + 1],
        };
        let (lo, hi) = cb.across(self.h);
        let n = i64::from(ir.next_dir);
        let c = if n <= 0 {
            n.abs() * i64::from(track - lo)
        } else {
            n.abs() * i64::from(hi - track)
        };
        c.max(0)
    }

    fn pin_cost(&self, id: usize, track: i32) -> i64 {
        let sh = self.sh;
        let ir = &self.irs[id];
        let Some(pc) = ir.pin else {
            return 0;
        };
        let mut sol = i64::from((track - pc).abs());
        let l = usize::from(ir.layer);
        if sh.unidirectional[l] && sol != 0 {
            let n = sh.kit.layers.len();
            let len = sol as i32;
            let dir_x = !self.h;
            // The reference asks (up, up) for the first and (down, down) for the second.
            let first = sh.forbidden(l, false, dir_x, len) || l == 0;
            let second = sh.forbidden(l, true, dir_x, len) || l + 1 >= n;
            if first && second {
                sol += DRC_COST;
            }
        }
        sol
    }

    fn align_cost(&self, id: usize, track: i32) -> i64 {
        let ir = &self.irs[id];
        let l = usize::from(ir.layer);
        let Some(i) = self.track_at(l, track) else {
            return 0;
        };
        let mut same = false;
        let st = self.stores[l].as_ref().expect("layer store");
        st.segs[i].each(ir.b, ir.e, &mut |p| {
            if self.irs[p as usize].net == ir.net {
                same = true;
            }
        });
        if same { i64::from(self.sh.pitch[l]) } else { 0 }
    }

    /// The overlap of the figures of iroute `id` on `track` with the intervals of other nets.
    fn drc_cost(&self, id: usize, track: i32) -> i64 {
        let sh = self.sh;
        let ir = &self.irs[id];
        let l = usize::from(ir.layer);
        let Some(i) = self.track_at(l, track) else {
            return 0;
        };
        let st = self.stores[l].as_ref().expect("layer store");
        let mut total = 0i64;
        // The wire.
        let ov = {
            let mut found: Vec<super::cost::Entry> = Vec::new();
            st.planar[i].each(ir.b, ir.e, &mut |e| found.push(*e));
            let half = if self.h { sh.cell_w / 2 } else { sh.cell_h / 2 };
            st.fat[i].each(ir.b, ir.b.saturating_add(half).min(ir.e), &mut |e| {
                found.push(*e);
            });
            st.fat[i].each(ir.e.saturating_sub(half).max(ir.b), ir.e, &mut |e| {
                found.push(*e);
            });
            overlap(id, ir, &found, ir.b, ir.e)
        };
        if ov > 0 {
            total += (2 * i64::from(sh.pitch[l])).max(ov);
        }
        // The vias.
        for v in &ir.vias {
            let mut found: Vec<super::cost::Entry> = Vec::new();
            let (tc, p) = if v.up {
                (&st.cut_hi[i], l)
            } else {
                (&st.cut_lo[i], l - 1)
            };
            tc.each(v.along, v.along, &mut |e| found.push(*e));
            let ov = overlap(id, ir, &found, v.along, v.along);
            if ov > 0 {
                let n = sh.kit.layers.len();
                let pl = if p + 1 < n { p + 1 } else { p };
                total += 2 * i64::from(sh.pitch[pl]);
            }
        }
        total
    }
}

/// The overlap of `[lo, hi]` with the entries `found` for iroute `id`: entries that meet a
/// fixed interval of the same net are skipped (the connection to a pin), the others of another
/// net count with their length of overlap plus one.
fn overlap(id: usize, ir: &Iroute, found: &[super::cost::Entry], lo: i32, hi: i32) -> i64 {
    let same: Vec<(i32, i32)> = found
        .iter()
        .filter(|e| e.pin == super::cost::NO_PIN && e.net == ir.net)
        .map(|e| (e.lo, e.hi))
        .collect();
    let mut sum = 0i64;
    for e in found {
        if same.iter().any(|s| s.0 <= e.hi && e.lo <= s.1) {
            continue;
        }
        let t = i64::from(hi.min(e.hi)) - i64::from(lo.max(e.lo)) + 1;
        if e.pin == super::cost::NO_PIN {
            if e.net == NO_NET || e.net != ir.net {
                sum += t;
            }
        } else {
            if e.pin as usize == id {
                continue;
            }
            if e.net != ir.net {
                sum += t;
            }
        }
    }
    sum
}
