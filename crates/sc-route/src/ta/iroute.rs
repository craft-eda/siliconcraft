//! The guides of the nets, and the iroutes of one strip: one wire of a guide on a layer of the
//! direction of the strip, with the span it must reach, the vias it carries, the side the next
//! wire of the net lies on and the coordinate of the pin it serves.
//!
//! A guide is a run of `GCell`s of one net on one layer along its row or column (a wire of the
//! global route), or one `GCell` of a net on a layer that no wire of that layer covers (a pin
//! `GCell`, or a layer a via stack passes). Its end points are the centres of its end cells. Two
//! guides of one net on neighbouring layers that cover one `GCell` are connected there, as in the
//! reference.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_kernel::{sort_by_key, try_map};

use super::cost::Bx;
use super::{NONE, Shared, State, Strip};
use crate::detailed::prep::NetGuide;

/// A guide.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Guide {
    /// The net, an index into the nets of the input.
    pub net: u32,
    /// The layer of the range.
    pub layer: u8,
    /// The row of a horizontal layer, the column of a vertical one.
    pub line: u16,
    /// The first `GCell` along the line.
    pub lo: u16,
    /// The last `GCell` along the line.
    pub hi: u16,
}

/// The guides of every net.
#[derive(Debug, Default)]
pub(crate) struct Guides {
    /// Net by net; inside a net by layer, line and first cell.
    pub all: Vec<Guide>,
    /// The first guide of each net, one more than the nets.
    pub net_first: Vec<u32>,
    /// The guides of each layer by line, first cell and net.
    pub by_layer: Vec<Vec<u32>>,
}

const NET_GRAIN: usize = 1 << 10;

impl Guides {
    /// The guides of the nets `ng` (the guide of each net after patching): its wires as they
    /// are, and a one-cell guide for each cell of a layer that no wire of the layer covers.
    ///
    /// Parallel: per chunk of nets; the lists by layer are sorted by the kernel's sort. Memory:
    /// the guides, 12 bytes each, and the lists by layer, 4 bytes each.
    ///
    /// # Errors
    /// The error of a task (none today).
    #[allow(
        clippy::cast_possible_truncation,
        reason = "guide counts are below 2^32"
    )]
    pub fn new(
        horizontal: &[bool],
        (cols, rows): (u16, u16),
        ng: &[NetGuide],
    ) -> Result<Guides, Diagnostic> {
        let chunks: Vec<(usize, usize)> = (0..ng.len())
            .step_by(NET_GRAIN)
            .map(|s| (s, (s + NET_GRAIN).min(ng.len())))
            .collect();
        let parts = try_map(&chunks, |_, &(s, e)| {
            let mut out: Vec<Guide> = Vec::new();
            let mut counts: Vec<u32> = Vec::with_capacity(e - s);
            for (k, g) in ng[s..e].iter().enumerate() {
                let from = out.len();
                let net = (s + k) as u32;
                // A wire or cell off the grid or off the layers has no track to take.
                let inside = |layer: u8, x: u16, y: u16| {
                    usize::from(layer) < horizontal.len() && x < cols && y < rows
                };
                for &(layer, line, lo, hi) in &g.wires {
                    let (x, y) = if horizontal.get(usize::from(layer)).copied().unwrap_or(true) {
                        (hi, line)
                    } else {
                        (line, hi)
                    };
                    if !inside(layer, x, y) {
                        continue;
                    }
                    out.push(Guide {
                        net,
                        layer,
                        line,
                        lo,
                        hi,
                    });
                }
                let wires = out.len() - from;
                // `g.wires` is sorted by layer, line and first cell, and does not overlap.
                for &(l, x, y) in &g.cells {
                    if !inside(l, x, y) {
                        continue;
                    }
                    let (line, pos) = if horizontal[usize::from(l)] {
                        (y, x)
                    } else {
                        (x, y)
                    };
                    let at = out[from..from + wires]
                        .partition_point(|w| (w.layer, w.line, w.lo) <= (l, line, pos));
                    let covered = at > 0 && {
                        let w = out[from + at - 1];
                        w.layer == l && w.line == line && w.hi >= pos
                    };
                    if !covered {
                        out.push(Guide {
                            net,
                            layer: l,
                            line,
                            lo: pos,
                            hi: pos,
                        });
                    }
                }
                out[from..].sort_unstable_by_key(|w| (w.layer, w.line, w.lo));
                counts.push((out.len() - from) as u32);
            }
            Ok((out, counts))
        })?;
        let mut all = Vec::new();
        let mut net_first = Vec::with_capacity(ng.len() + 1);
        for (out, counts) in parts {
            let base = all.len() as u32;
            let mut at = base;
            for c in counts {
                net_first.push(at);
                at += c;
            }
            all.extend(out);
        }
        net_first.push(all.len() as u32);
        let mut by_layer: Vec<Vec<u32>> = vec![Vec::new(); horizontal.len()];
        for (k, g) in all.iter().enumerate() {
            by_layer[usize::from(g.layer)].push(k as u32);
        }
        for ids in &mut by_layer {
            sort_by_key(ids, |&k| {
                let g = all[k as usize];
                (g.line, g.lo, g.net)
            });
        }
        Ok(Guides {
            all,
            net_first,
            by_layer,
        })
    }

    /// The guide of `net` on `layer` that covers the `GCell` `(x, y)`, if any.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "guide counts are below 2^32"
    )]
    pub fn at(&self, horizontal: &[bool], net: u32, layer: u8, x: u16, y: u16) -> Option<u32> {
        let (line, pos) = if horizontal[usize::from(layer)] {
            (y, x)
        } else {
            (x, y)
        };
        let a = self.net_first[net as usize] as usize;
        let b = self.net_first[net as usize + 1] as usize;
        let s = &self.all[a..b];
        let at = s.partition_point(|w| (w.layer, w.line, w.lo) <= (layer, line, pos));
        if at == 0 {
            return None;
        }
        let w = s[at - 1];
        (w.layer == layer && w.line == line && w.hi >= pos).then(|| (a + at - 1) as u32)
    }
}

/// A via of an iroute.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct IVia {
    /// True for the via to the layer above, false for the one below.
    pub up: bool,
    /// Its place along the wire.
    pub along: i32,
}

/// One wire to place on a track.
#[derive(Clone, Debug)]
pub(crate) struct Iroute {
    /// The guide.
    pub guide: u32,
    /// The net.
    pub net: u32,
    /// The layer.
    pub layer: u8,
    /// True when the guide lies outside the strip (it only costs).
    pub ext: bool,
    /// The span along the wire.
    pub b: i32,
    /// See `b`.
    pub e: i32,
    /// The track, or `NONE`.
    pub track: i32,
    /// The vias: those above first, each side by place.
    pub vias: Vec<IVia>,
    /// Positive: the net continues towards higher coordinates across the wire.
    pub next_dir: i32,
    /// The coordinate across the wire of a pin it serves.
    pub pin: Option<i32>,
    /// The cost the queue orders by.
    pub cost: i64,
    /// Times placed in this strip and iteration.
    pub assigned: u32,
    /// The key it has in the queue.
    pub queued: Option<(i64, u32)>,
    /// A clock net.
    pub clock: bool,
}

/// The centre of `GCell` `c` between `bounds`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "the mean of two coordinates"
)]
pub(crate) fn centre(bounds: &[i32], c: u16) -> i32 {
    let a = i64::from(bounds[usize::from(c)]);
    let b = i64::from(bounds[usize::from(c) + 1]);
    ((a + b) / 2) as i32
}

impl Shared<'_> {
    /// The end points of guide `g` as `GCell`s `(x, y)`.
    pub fn ends(&self, g: &Guide) -> ((u16, u16), (u16, u16)) {
        if self.horizontal[usize::from(g.layer)] {
            ((g.lo, g.line), (g.hi, g.line))
        } else {
            ((g.line, g.lo), (g.line, g.hi))
        }
    }

    /// The centre of a `GCell`.
    pub fn centre_of(&self, c: (u16, u16)) -> (i32, i32) {
        (centre(self.kit.xs, c.0), centre(self.kit.ys, c.1))
    }

    /// The guide box of `g`: the line between the centres of its end cells.
    pub fn guide_box(&self, g: &Guide) -> Bx {
        let (a, b) = self.ends(g);
        let (p, q) = (self.centre_of(a), self.centre_of(b));
        Bx {
            x0: p.0.min(q.0),
            y0: p.1.min(q.1),
            x1: p.0.max(q.0),
            y1: p.1.max(q.1),
        }
    }
}

/// The iroutes of a strip, in the order of the reference: layers of the direction from the
/// lowest, then guides by line, first cell and net; the id of an iroute is its place in the list.
///
/// A guide outside the route box but inside the extended box is an ext iroute, and only when it
/// has a track already. In iteration 1 every iroute starts on its track.
pub(crate) fn make_iroutes(sh: &Shared<'_>, st: &State, strip: &Strip, iter: u8) -> Vec<Iroute> {
    let mut out = Vec::new();
    for &l in &strip.layers {
        let ids = &sh.guides.by_layer[l];
        // The guides whose line is inside the extended box: a binary search in the list of the
        // layer, which is sorted by line.
        let (lo_line, hi_line) = sh.line_range(l, strip.ext);
        let from = ids.partition_point(|&k| sh.guides.all[k as usize].line < lo_line);
        for &k in &ids[from..] {
            let g = sh.guides.all[k as usize];
            if g.line > hi_line {
                break;
            }
            let gb = sh.guide_box(&g);
            if !strip.ext.meets(gb) {
                continue;
            }
            let ext = !strip.route.holds(gb);
            if st.dropped[k as usize] || (ext && st.track[k as usize] == NONE) {
                continue;
            }
            out.push(init(sh, st, strip, k, &g, ext, iter));
        }
    }
    out
}

/// A guide as an iroute (the initialisation of the reference).
fn init(
    sh: &Shared<'_>,
    st: &State,
    strip: &Strip,
    k: u32,
    g: &Guide,
    ext: bool,
    iter: u8,
) -> Iroute {
    let h = strip.horizontal;
    let n = sh.kit.layers.len();
    let (bp, ep) = sh.ends(g);
    let along = |c: (u16, u16)| {
        let p = sh.centre_of(c);
        if h { p.0 } else { p.1 }
    };
    let layer = usize::from(g.layer);
    let mut min_begin = i32::MAX;
    let mut max_end = i32::MIN;
    let mut down: BTreeSet<i32> = BTreeSet::new();
    let mut up: BTreeSet<i32> = BTreeSet::new();
    let mut next_dir = 0i32;
    let pin;
    if let Some((a, p, d, u)) = pin_guide(sh, strip, g, bp, ep) {
        min_begin = a;
        max_end = a;
        pin = Some(p);
        down = d;
        up = u;
    } else {
        let mut has_min = false;
        let mut has_max = false;
        for i in 0..2 {
            let cp = if i == 0 { bp } else { ep };
            // The neighbours of the net that cover the point, the layer below first.
            let mut nbrs: Vec<(bool, u32)> = Vec::with_capacity(2);
            if layer >= 1
                && let Some(q) = sh.guides.at(&sh.horizontal, g.net, g.layer - 1, cp.0, cp.1)
            {
                nbrs.push((true, q));
            }
            if layer + 1 < n
                && let Some(q) = sh.guides.at(&sh.horizontal, g.net, g.layer + 1, cp.0, cp.1)
            {
                nbrs.push((false, q));
            }
            for (is_down, q) in nbrs {
                let ng = sh.guides.all[q as usize];
                let (nb, ne) = sh.ends(&ng);
                let t = st.track[q as usize];
                let place = if t == NONE {
                    // No track yet: the via is assumed in the centre of the neighbour's line,
                    // which runs across this wire.
                    let c = sh.centre_of(nb);
                    if h { c.0 } else { c.1 }
                } else {
                    if i == 0 {
                        min_begin = min_begin.min(t);
                        has_min = true;
                    } else {
                        max_end = max_end.max(t);
                        has_max = true;
                    }
                    t
                };
                if is_down {
                    down.insert(place);
                } else {
                    up.insert(place);
                }
                if cp == ne {
                    next_dir -= 1;
                }
                if cp == nb {
                    next_dir += 1;
                }
            }
        }
        if !has_min {
            min_begin = along(bp);
        }
        if !has_max {
            max_end = along(ep);
        }
        if min_begin > max_end {
            std::mem::swap(&mut min_begin, &mut max_end);
        }
        if min_begin == max_end {
            max_end += 1;
        }
        pin = pin_coord(sh, strip, g, bp, ep);
    }
    let mut vias = Vec::with_capacity(up.len() + down.len());
    vias.extend(up.iter().map(|&a| IVia { up: true, along: a }));
    vias.extend(down.iter().map(|&a| IVia {
        up: false,
        along: a,
    }));
    Iroute {
        guide: k,
        net: g.net,
        layer: g.layer,
        ext,
        b: min_begin,
        e: max_end,
        track: if iter == 0 { 0 } else { st.track[k as usize] },
        vias,
        next_dir,
        pin,
        cost: 0,
        assigned: 0,
        queued: None,
        clock: sh.clock.get(g.net as usize).copied().unwrap_or(false),
    }
}

/// A one-cell guide with a terminal of its net on its layer inside the strip: the iroute is a
/// point at the terminal along the wire and serves its coordinate across. Returns the place
/// along the wire, the coordinate across and the via places below and above.
#[allow(clippy::type_complexity, reason = "one tuple, used once")]
fn pin_guide(
    sh: &Shared<'_>,
    strip: &Strip,
    g: &Guide,
    bp: (u16, u16),
    ep: (u16, u16),
) -> Option<(i32, i32, BTreeSet<i32>, BTreeSet<i32>)> {
    if bp != ep {
        return None;
    }
    let h = strip.horizontal;
    let n = sh.kit.layers.len();
    let layer = usize::from(g.layer);
    let has_down = layer >= 1
        && sh
            .guides
            .at(&sh.horizontal, g.net, g.layer - 1, bp.0, bp.1)
            .is_some();
    let has_up = layer + 1 < n
        && sh
            .guides
            .at(&sh.horizontal, g.net, g.layer + 1, bp.0, bp.1)
            .is_some();
    let net = &sh.input.nets[g.net as usize];
    let cells = &sh.ng[g.net as usize].term_cell;
    for (t, &c) in net.terminals.iter().zip(cells) {
        if c != bp || t.layer != g.layer || !strip.route.contains_pt(t.at.x, t.at.y) {
            continue;
        }
        let (a, p) = if h {
            (t.at.x, t.at.y)
        } else {
            (t.at.y, t.at.x)
        };
        let mut d = BTreeSet::new();
        let mut u = BTreeSet::new();
        if has_down {
            d.insert(a);
        }
        if has_up {
            u.insert(a);
        }
        return Some((a, p, d, u));
    }
    None
}

/// The coordinate across the wire of the first terminal of the net in an end cell of the guide
/// that lies in the route box.
fn pin_coord(
    sh: &Shared<'_>,
    strip: &Strip,
    g: &Guide,
    bp: (u16, u16),
    ep: (u16, u16),
) -> Option<i32> {
    let net = &sh.input.nets[g.net as usize];
    let cells = &sh.ng[g.net as usize].term_cell;
    let ends: &[(u16, u16)] = if bp == ep { &[bp] } else { &[bp, ep] };
    for &end in ends {
        for (t, &c) in net.terminals.iter().zip(cells) {
            if c == end && strip.route.contains_pt(t.at.x, t.at.y) {
                return Some(if strip.horizontal { t.at.y } else { t.at.x });
            }
        }
    }
    None
}
