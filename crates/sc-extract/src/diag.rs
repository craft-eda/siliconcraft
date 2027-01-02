//! The diagonal capacitance: the `DIAGUNDER` term of `OpenRCX` (`computeDiag`, and `calcDiagRC`
//! of `DIAGMODEL ON`, `extmeasure.cpp:2133-2153`).
//!
//! `OpenRCX` measures the diagonal in every measured block, not once per wire
//! (`computeAndStoreRC`, `measureDiagOU`, `underFlowStep` and `computeDiagOU`,
//! `extmeasure.cpp:2402-2425`, `1603`). A source track is walked in two passes
//! (`Grid::couplingCaps`, `extCC.cpp:739-768`). The pass to the high side cuts every wire into
//! blocks: the overlaps with wires of the next tracks up (nearest track first, within `cc_model`
//! tracks, `Track::findOverlap`, `extCC.cpp:88-285`), then the parts with no such wire. The
//! reversed pass cuts the parts with no wire on the tracks below and measures those only
//! (`setHandleEmptyOnly`). A part of a wire with no neighbour below is therefore measured
//! twice, a part with one once. A source on a signal wire is measured in all blocks; a supply
//! wire as source is measured over its pair blocks with a signal wire above, where only the
//! target takes the capacitance (`computeAndStoreRC` returns when both sides are supply,
//! `extmeasure.cpp:2404`). A wire that covers several tracks is placed in each of them, a copy
//! in every track after the first (`placeWire`, `grids.cpp:1635-1668`); the pass to the high
//! side takes it in the track of its upper edge only (`extCC.cpp:377-379`), so the tracks and
//! the context of its diagonal are counted from there, and the reversed pass takes the wire
//! itself in the track of its lower edge. As a target (in the context of the diagonal) a wire is
//! in the lowest track that it covers within `cc_model` tracks of the source track, not in
//! every track (`Track::getTrackWires`, `Grid::buildDgContext`, `extCC.cpp:522-537`, `615-639`).
//!
//! In a block, the metals above the source are walked nearest first, up to three levels. For a
//! metal `k` it takes the part of the block that no metal below `k` and `k` itself covers
//! directly (the pixel cover of `cap::cover_runs`), and looks for wires of `k` that run in the
//! same direction, on the tracks of `k` from the one of the source track outward (0, +1, -1,
//! +2, -2, +3, -3). Each position of the part goes to the first track that has a wire there, by
//! a cursor that only moves forward along the wires of the track and is reset at the start of
//! every pass of a source track (`getDgOverlap`, `extmeasure.cpp:2624-2702`; `initTargetSeq`,
//! `extmeasure.cpp:2786`; `extCC.cpp:348-352`). Blocks of a wire that are measured out of
//! order, as the blocks of the second track come after those of the first, lose the
//! positions the cursor has passed. The capacitance of the overlap is its length times the
//! fringe of `Metal m DIAGUNDER k` at the gap between the two wires, at the width of the
//! source. A supply wire as target has no segment: it takes its positions and the capacitance
//! is dropped. Vias are not in the grid (`addNetShapesOnSearch` skips them, and
//! `addViaBoxes` has no caller), so they neither take positions nor shadow.
//!
//! The capacitance goes to the target wire, as ground capacitance; when it is at least
//! 0.1 fF in one overlap of one block and the two wires are of different nets, it is a
//! coupling capacitance and goes to the source as well (`makeCcap`, `addFringe`). Folded into
//! ground, both nets have it on the node of their wire.
//!
//! The pass runs over the tracks of every metal in parallel, one task per track (a track is
//! the unit of the cursor), largest first by length, and returns the entries of every net
//! grouped by net (`csr_from_pairs`); a net adds its entries to its nodes when it extracts.
//! The wires are put in their tracks in parallel too (`gather`): strips of tracks of each layer
//! are one task each, the entries are sorted by a parallel stable sort and the starts of the
//! tracks are found in chunks. The serial parts are the copy that joins the lists of the strips
//! (a memory copy of the entries, a few bytes per wire), the merge of the two lists of track
//! starts (the number of tracks, which grows with the side of the die and not with the wires)
//! and the grouping of the entries by net. Memory: the entries of all wires (two per wire),
//! and per task the wires of its track and of the ten tracks on each side. Differences from
//! `OpenRCX`: it keeps the wires of one track that have different bases in sub-tracks (one per
//! distinct base, `getTrackPtr`, `grids.cpp:628-678`) and walks them in turn (`getNextSubTrack`,
//! `extCC.cpp:302-313`), where the wires of a track are one sequence here, ordered along it;
//! and the track of a wire is its lower edge on the pitch grid of the layer from the offset of
//! the layer, not from the first track of the DEF.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Rect};
use craft_db::Csr;
use craft_kernel::{csr_from_pairs, sort_by_key, try_map, try_map_costed};
use craft_rcx_rules::{Context, Rules};
use rstar::{AABB, RTree};

use crate::cap::{Index, Shape, cover_runs};
use crate::{CC_MODEL, Tech};

/// The capacitance in fF of one overlap on a wire: the wire (layer, direction, across
/// coordinate of its centre line) and the part along it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct DiagEntry {
    pub layer: u32,
    pub horiz: bool,
    pub fixed: Dbu,
    pub lo: Dbu,
    pub hi: Dbu,
    pub ff: f64,
}

/// The largest coupling that is a capacitance of its own, in fF (`-coupling_threshold`).
const COUPLE_FF: f64 = craft_rcx_rules::DIAG_COUPLE_FF;
/// The metals above the wire that have diagonal tables (`_dgContextDepth`).
const LEVELS: u8 = 3;
/// The tracks tried on each side, in the order of `computeDiagOU`: 0, +1, -1, +2, -2, +3, -3.
const OFFSETS: [i64; 7] = [0, 1, -1, 2, -2, 3, -3];

/// The entry that describes `rect` (its layer is `layer`) for the part `lo..hi` of it.
fn entry_of(layer: u32, rect: Rect, lo: i64, hi: i64, ff: f64) -> Option<DiagEntry> {
    let horiz = is_horiz(rect);
    let (across_lo, across_hi) = if horiz {
        (rect.lo.y, rect.hi.y)
    } else {
        (rect.lo.x, rect.hi.x)
    };
    Some(DiagEntry {
        layer,
        horiz,
        fixed: across_lo + (across_hi - across_lo) / 2,
        lo: Dbu::try_from(lo).ok()?,
        hi: Dbu::try_from(hi).ok()?,
        ff,
    })
}

/// True when a shape runs along x (`matchDir`: the longer side, a square is horizontal).
fn is_horiz(r: Rect) -> bool {
    r.hi.x - r.lo.x >= r.hi.y - r.lo.y
}

/// The order of the wires of a track: see [`Wire::key`].
type WireKey = (i64, i64, i64, i64, usize, bool);

/// A track of a layer and direction: the position of the layer, whether the wires run along x,
/// and the track number.
type TrackKey = (usize, bool, i64);

/// A wire of a track: its extent along the track and across it.
#[derive(Clone, Copy)]
struct Wire<'a> {
    s: &'a Shape,
    lo: i64,
    hi: i64,
    c0: i64,
    c1: i64,
}

impl<'a> Wire<'a> {
    fn of(s: &'a Shape, horiz: bool) -> Self {
        let r = s.rect;
        let ((lo, hi), (c0, c1)) = if horiz {
            ((r.lo.x, r.hi.x), (r.lo.y, r.hi.y))
        } else {
            ((r.lo.y, r.hi.y), (r.lo.x, r.hi.x))
        };
        Self {
            s,
            lo: i64::from(lo),
            hi: i64::from(hi),
            c0: i64::from(c0),
            c1: i64::from(c1),
        }
    }

    /// The order of a track: along it first, then across, a total order on shapes.
    fn key(&self) -> WireKey {
        (
            self.lo,
            self.c0,
            self.hi,
            self.c1,
            self.s.net.index(),
            self.s.supply,
        )
    }
}

/// `parts` without the runs of `cut`; both sorted and disjoint.
fn subtract(parts: &[(i64, i64)], cut: &[(Dbu, Dbu)]) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    for &(lo, hi) in parts {
        let mut at = lo;
        let from = cut.partition_point(|c| i64::from(c.1) <= lo);
        for &(c0, c1) in &cut[from..] {
            let (c0, c1) = (i64::from(c0), i64::from(c1));
            if c0 >= hi {
                break;
            }
            if c0 > at {
                out.push((at, c0));
            }
            at = at.max(c1);
        }
        if at < hi {
            out.push((at, hi));
        }
    }
    out
}

/// The overlap of the wire part `part` with the wire `w2` (`Wire::wireOverlap`,
/// `grids.cpp:377-423`): `Err(1)` when `w2` is wholly before the part, `Err(2)` when wholly
/// after, else the lengths before the overlap, of the overlap and after it.
fn wire_overlap(part: (i64, i64), w2: (i64, i64)) -> Result<(i64, i64, i64), u8> {
    let (x1, dx) = (part.0, part.1 - part.0);
    let (x2, dx2) = (w2.0, w2.1 - w2.0);
    let d = x1 - x2;
    if d >= 0 {
        let dlen = dx2 - d;
        if dlen <= 0 {
            return Err(1);
        }
        let rest = dlen - dx;
        if rest <= 0 {
            Ok((0, dlen, -rest))
        } else {
            Ok((0, dx, 0))
        }
    } else {
        if d + dx <= 0 {
            return Err(2);
        }
        let rest = (x2 + dx2) - (x1 + dx);
        if rest > 0 {
            Ok((-d, dx + d, 0))
        } else {
            Ok((-d, dx2, -rest))
        }
    }
}

/// A block of a source wire that is measured.
struct Block {
    lo: i64,
    hi: i64,
    /// The wire on the high side that it is paired with; `None` for a part with no neighbour.
    target_supply: Option<bool>,
}

/// The track of a coordinate across, on the grid with the first track at `base`
/// (`Grid::getMinMaxTrackNum`).
fn track_of(v: i64, base: i64, pitch: i64) -> i64 {
    ((v - base) / pitch).max(0)
}

/// The across coordinate of the first track of a layer, for wires that run `horiz`: the
/// offset of the layer minus half its width.
fn base_of(tech: &Tech, slot: usize, horiz: bool) -> i64 {
    let l = &tech.layers[slot];
    let off = if horiz { l.offset.1 } else { l.offset.0 };
    off - i64::from(l.width) / 2
}

/// One level above the track: its wires by the tracks `OFFSETS` from the track of the source,
/// and the cursors of the current pass.
struct Level<'a> {
    metal: u8,
    slot: usize,
    /// The wires of each offset of `OFFSETS`, in order along the track.
    wires: [Vec<Wire<'a>>; 7],
    cursor: [usize; 7],
}

/// A wire in a track, for the grouping: the layer, the direction, the track and the wire.
#[derive(Clone, Copy)]
struct Entry<'a> {
    slot: usize,
    horiz: bool,
    track: i64,
    w: Wire<'a>,
}

impl Entry<'_> {
    /// The track of a layer and direction that the entry is in.
    fn group(&self) -> TrackKey {
        (self.slot, self.horiz, self.track)
    }

    /// The order of the entries: by track, then the order of a track.
    fn key(&self) -> (TrackKey, WireKey) {
        (self.group(), self.w.key())
    }
}

/// One source track: the wires measured in its pass to the high side and in its reversed pass.
struct Group<'a> {
    slot: usize,
    metal: u8,
    horiz: bool,
    track: i64,
    /// The wires whose upper edge is in this track: a wire is a source of the pass to the high
    /// side in the last track it covers, by the copy that `placeWire` puts in each track after
    /// its first (`grids.cpp:1635-1668`), which the source loop takes when the track of its upper
    /// edge is the source track (`extCC.cpp:377-379`).
    high: &'a [Entry<'a>],
    /// The wires whose lower edge is in this track: the wires of the reversed pass, not their
    /// copies.
    low: &'a [Entry<'a>],
}

/// The diagonal entries of one pass over a track, appended to `out`.
struct Walker<'a, 'b> {
    rules: &'a Rules,
    group: &'b Group<'a>,
    levels: &'b mut Vec<Level<'a>>,
    out: &'b mut Vec<(u32, DiagEntry)>,
}

impl<'a> Walker<'a, '_> {
    /// Measures one block of `src`: the diagonal over it, with the cover of the levels of the
    /// source in `covers`.
    fn measure(&mut self, src: &Wire<'a>, covers: &[Vec<(Dbu, Dbu)>], b: &Block) {
        // Both sides supply: nothing has a segment (`computeAndStoreRC`).
        let sig_src = !src.s.supply;
        if !sig_src && b.target_supply != Some(false) {
            return;
        }
        #[allow(clippy::cast_precision_loss, reason = "a width is far below 2^53")]
        let width_um = (src.c1 - src.c0) as f64 / 1000.0;
        let mut white = vec![(b.lo, b.hi)];
        for (li, lv) in self.levels.iter_mut().enumerate() {
            white = subtract(&white, &covers[li]);
            if white.is_empty() {
                break;
            }
            let mut rest = white.clone();
            for (oi, _) in OFFSETS.iter().enumerate() {
                let list = &lv.wires[oi];
                if list.is_empty() {
                    continue;
                }
                let mut next: Vec<(i64, i64)> = Vec::new();
                for &part in &rest {
                    let mut over: Vec<(usize, i64, i64)> = Vec::new();
                    get_overlap(list, &mut lv.cursor[oi], part, &mut over, &mut next);
                    for (k, a0, a1) in over {
                        let t = &list[k];
                        let gap = if t.c0 >= src.c1 {
                            t.c0 - src.c1
                        } else if src.c0 >= t.c1 {
                            src.c0 - t.c1
                        } else {
                            0
                        };
                        #[allow(clippy::cast_precision_loss, reason = "a gap is far below 2^53")]
                        let gap_um = gap as f64 / 1000.0;
                        let Some(row) = self.rules.lookup(
                            self.group.metal,
                            Context::DiagUnder { above: lv.metal },
                            width_um,
                            gap_um,
                        ) else {
                            continue;
                        };
                        #[allow(clippy::cast_precision_loss, reason = "a length is far below 2^53")]
                        let ff = (a1 - a0) as f64 / 1000.0 * row.fringe;
                        if ff <= 0.0 || t.s.supply {
                            continue;
                        }
                        let Ok(target_net) = u32::try_from(t.s.net.index()) else {
                            continue;
                        };
                        let tlayer = u32::try_from(lv.slot).unwrap_or(0);
                        if let Some(e) = entry_of(tlayer, t.s.rect, a0, a1, ff) {
                            self.out.push((target_net, e));
                        }
                        if ff >= COUPLE_FF
                            && sig_src
                            && t.s.net != src.s.net
                            && let (Ok(sn), Some(e)) = (
                                u32::try_from(src.s.net.index()),
                                entry_of(
                                    u32::try_from(self.group.slot).unwrap_or(0),
                                    src.s.rect,
                                    a0,
                                    a1,
                                    ff,
                                ),
                            )
                        {
                            self.out.push((sn, e));
                        }
                    }
                }
                rest = next;
            }
        }
    }
}

/// `getDgOverlap` (`extmeasure.cpp:2624-2702`): the parts of `s` that overlap the wires of
/// `list` from `cursor` on go to `over` (index, from, to), the rest to `res`; the cursor
/// moves on to the wire that reaches past the end of `s`.
fn get_overlap(
    list: &[Wire<'_>],
    cursor: &mut usize,
    s: (i64, i64),
    over: &mut Vec<(usize, i64, i64)>,
    res: &mut Vec<(i64, i64)>,
) {
    let n = list.len();
    let mut idx = *cursor;
    if idx >= n {
        res.push(s);
        return;
    }
    let mut covered = s.0;
    while idx < n {
        let t = &list[idx];
        if t.hi <= covered {
            idx += 1;
            continue;
        }
        if t.lo >= s.1 {
            res.push((covered, s.1));
            break;
        }
        let w_hi = t.hi.min(s.1);
        let w_lo = if t.lo <= covered {
            covered
        } else {
            res.push((covered, t.lo));
            t.lo
        };
        over.push((idx, w_lo, w_hi));
        covered = w_hi;
        if t.hi >= s.1 {
            break;
        }
        if idx == n - 1 && covered < s.1 {
            res.push((covered, s.1));
        }
        idx += 1;
    }
    *cursor = idx;
}

/// The blocks of `src` of one pass (`Track::findOverlap`, `extCC.cpp:88-285`) over the wires
/// of the tracks at `deltas` from its track, nearest first. `ptrs` are the positions in the
/// lists of the tracks, kept over the wires of a pass.
fn blocks_of(
    src: &Wire<'_>,
    high: bool,
    tracks: &[&[Wire<'_>]],
    ptrs: &mut [usize],
    threshold: i64,
) -> Vec<Block> {
    let mut blocks: Vec<Block> = Vec::new();
    let mut parts: Vec<(i64, i64)> = vec![(src.lo, src.hi)];
    for (ti, list) in tracks.iter().enumerate() {
        if parts.is_empty() {
            break;
        }
        let mut next: Vec<(i64, i64)> = Vec::new();
        'parts: for mut part in parts {
            loop {
                let Some(w2) = list.get(ptrs[ti]) else {
                    next.push(part);
                    break;
                };
                let in_threshold = if high {
                    w2.c0 < src.c1 + threshold
                } else {
                    src.c0 < w2.c1 + threshold
                };
                match wire_overlap(part, (w2.lo, w2.hi)) {
                    Ok((len1, len2, len3)) if in_threshold => {
                        if len1 > 0 {
                            next.push((part.0, part.0 + len1));
                        }
                        let dist = if high { w2.c0 - src.c1 } else { 0 };
                        if high && len2 > 0 && dist > 0 {
                            blocks.push(Block {
                                lo: part.0 + len1,
                                hi: part.0 + len1 + len2,
                                target_supply: Some(w2.s.supply),
                            });
                        }
                        if len3 > 0 {
                            part = (part.0 + len1 + len2, part.1);
                            ptrs[ti] += 1;
                            continue;
                        }
                        continue 'parts;
                    }
                    Ok((_, _, len3)) => {
                        if len3 > 0 {
                            ptrs[ti] += 1;
                            continue;
                        }
                        next.push(part);
                        continue 'parts;
                    }
                    Err(1) => {
                        ptrs[ti] += 1;
                    }
                    Err(_) => {
                        next.push(part);
                        continue 'parts;
                    }
                }
            }
        }
        parts = next;
    }
    // What is left has no neighbour on this side.
    for (lo, hi) in parts {
        blocks.push(Block {
            lo,
            hi,
            target_supply: None,
        });
    }
    blocks
}

/// The wires of `tree` that run `horiz` and are in the tracks `from..=to` of the grid with the
/// first track at `base` and the pitch `pitch`, by track and in order along it. A wire is in
/// every track from the one of its lower edge to the one of its upper edge (itself in the first,
/// its copies in the others), or, with `lowest_only`, only in the lowest of them that is in
/// `tracks` (the context of the diagonal, where a wire is taken once, from its source or the
/// first of its copies: `Track::getTrackWires`, `extCC.cpp:522-537`). `span` is the extent along
/// the tracks that is wanted.
fn track_lists<'a>(
    tree: &'a RTree<Shape>,
    horiz: bool,
    span: (i64, i64),
    grid: (i64, i64),
    tracks: (i64, i64),
    lowest_only: bool,
) -> Vec<Vec<Wire<'a>>> {
    let (base, pitch) = grid;
    let (from, to) = tracks;
    let low = if from <= 0 {
        i64::MIN / 4
    } else {
        base + from * pitch
    };
    let high = base + (to + 1) * pitch;
    let (along_x, along_y) = if horiz {
        (span, (low, high))
    } else {
        ((low, high), span)
    };
    let query = AABB::from_corners([along_x.0, along_y.0], [along_x.1, along_y.1]);
    let mut lists: Vec<Vec<Wire<'a>>> =
        vec![Vec::new(); usize::try_from(to - from + 1).unwrap_or(0)];
    for shape in tree.locate_in_envelope_intersecting(query) {
        if is_horiz(shape.rect) != horiz {
            continue;
        }
        let w = Wire::of(shape, horiz);
        let (first, last) = (track_of(w.c0, base, pitch), track_of(w.c1, base, pitch));
        for tt in first.max(from)..=last.min(to) {
            lists[usize::try_from(tt - from).unwrap_or(0)].push(w);
            if lowest_only {
                break;
            }
        }
    }
    for list in &mut lists {
        list.sort_by_key(Wire::key);
    }
    lists
}

/// The levels above a source track: the wires of the target layers at 0, +1, -1 ... tracks from
/// the track whose base is the base of the source track (`buildDgContext`,
/// `extCC.cpp:610-640`).
fn levels_of<'a>(
    group: &Group<'_>,
    tech: &Tech,
    index: &'a Index,
    span: (i64, i64),
    src_base: i64,
) -> Vec<Level<'a>> {
    tech.metals
        .iter()
        .copied()
        .filter(|(k, _)| *k > group.metal && *k <= group.metal + LEVELS)
        .map(|(metal, slot)| {
            let mut level = Level {
                metal,
                slot,
                wires: Default::default(),
                cursor: [0; 7],
            };
            let pitch = tech.layers[slot].pitch;
            if pitch > 0
                && let Some(Some(tree)) = index.trees.get(slot)
            {
                let base = base_of(tech, slot, group.horiz);
                let k0 = track_of(src_base, base, pitch);
                // A wire is in the context of the lowest track it covers within `cc_model`
                // tracks of the source track (`buildDgContext`, `extCC.cpp:615-639`); the walk
                // reads the offsets of `OFFSETS` only.
                let lists = track_lists(
                    tree,
                    group.horiz,
                    span,
                    (base, pitch),
                    (k0 - CC_MODEL, k0 + CC_MODEL),
                    true,
                );
                for (oi, o) in OFFSETS.iter().enumerate() {
                    if let Some(list) = lists.get(usize::try_from(o + CC_MODEL).unwrap_or(0)) {
                        level.wires[oi].clone_from(list);
                    }
                }
            }
            level
        })
        .collect()
}

/// The diagonal entries of one source track.
fn of_group(group: &Group<'_>, tech: &Tech, rules: &Rules, index: &Index) -> Vec<(u32, DiagEntry)> {
    let mut out = Vec::new();
    let pitch = tech.layers[group.slot].pitch;
    if pitch <= 0 {
        return out;
    }
    let horiz = group.horiz;
    let base = base_of(tech, group.slot, horiz);
    let track = group.track;
    let (high_wires, low_wires): (Vec<Wire<'_>>, Vec<Wire<'_>>) = (
        group.high.iter().map(|e| e.w).collect(),
        group.low.iter().map(|e| e.w).collect(),
    );
    let sources = || high_wires.iter().chain(&low_wires);
    let span = (
        sources().map(|w| w.lo).min().unwrap_or(0),
        sources().map(|w| w.hi).max().unwrap_or(0),
    );
    // The wires of the tracks on each side of the source track, by track distance.
    let sides = index
        .trees
        .get(group.slot)
        .and_then(Option::as_ref)
        .map_or_else(
            || vec![Vec::new(); usize::try_from(2 * CC_MODEL + 1).unwrap_or(0)],
            |tree| {
                track_lists(
                    tree,
                    horiz,
                    span,
                    (base, pitch),
                    (track - CC_MODEL, track + CC_MODEL),
                    false,
                )
            },
        );
    let mut levels = levels_of(group, tech, index, span, base + track * pitch);
    for pass in 0..2 {
        let high = pass == 0;
        for lv in &mut levels {
            lv.cursor = [0; 7];
        }
        // The tracks of the pass: the nearest first. The track of the source is the middle of
        // `sides` (its own wires are not neighbours of themselves).
        let middle = usize::try_from(CC_MODEL).unwrap_or(0);
        let tracks: Vec<&[Wire<'_>]> = (1..=middle)
            .map(|d| sides[if high { middle + d } else { middle - d }].as_slice())
            .collect();
        let mut ptrs = vec![0usize; tracks.len()];
        for src in if high { &high_wires } else { &low_wires } {
            let blocks = blocks_of(src, high, &tracks, &mut ptrs, CC_MODEL * pitch);
            // The reversed pass measures only the parts with no wire below.
            let blocks: Vec<Block> = blocks
                .into_iter()
                .filter(|b| high || b.target_supply.is_none())
                .collect();
            if blocks.is_empty() {
                continue;
            }
            let covers: Vec<Vec<(Dbu, Dbu)>> = levels
                .iter()
                .map(|lv| {
                    cover_runs(
                        tech,
                        index,
                        lv.slot,
                        horiz,
                        (src.lo, src.hi),
                        (src.c0, src.c1),
                    )
                })
                .collect();
            let mut walker = Walker {
                rules,
                group,
                levels: &mut levels,
                out: &mut out,
            };
            for b in &blocks {
                walker.measure(src, &covers, b);
            }
        }
    }
    out
}

/// The tracks of a layer and direction in one task of the grouping.
const STRIP_TRACKS: i64 = 64;

/// A strip of the tracks `first..first + STRIP_TRACKS` of a layer, for wires that run `horiz`.
struct Strip {
    slot: usize,
    horiz: bool,
    first: i64,
}

/// A track of a layer and direction and the range of the entries in it.
type Run = (TrackKey, usize, usize);

/// The starts of the groups of the entries (the entries are sorted): the track, and the range of
/// the entries in it. The starts are found in chunks in parallel.
fn runs(v: &[Entry<'_>]) -> Result<Vec<Run>, Diagnostic> {
    const CHUNK: usize = 1 << 14;
    let chunks: Vec<usize> = (0..v.len().div_ceil(CHUNK)).collect();
    let starts = try_map(&chunks, |_, &c| {
        let (a, b) = (c * CHUNK, ((c + 1) * CHUNK).min(v.len()));
        Ok((a..b)
            .filter(|&i| i == 0 || v[i].group() != v[i - 1].group())
            .collect::<Vec<usize>>())
    })?;
    let starts: Vec<usize> = starts.into_iter().flatten().collect();
    Ok(starts
        .iter()
        .enumerate()
        .map(|(k, &s)| {
            (
                v[s].group(),
                s,
                starts.get(k + 1).copied().unwrap_or(v.len()),
            )
        })
        .collect())
}

/// The entries with the track of the upper edge and those with the track of the lower edge.
type Entries<'a> = (Vec<Entry<'a>>, Vec<Entry<'a>>);

/// The wires of every metal by track: the entries with the track of the upper edge (`high`) and
/// with the track of the lower edge (`low`), each sorted by track and then in the order of a
/// track.
///
/// Parallel at every step. Strips of 64 tracks of each layer and direction are gathered one
/// task each, from the tree (a wire belongs to the strip of its lower edge), many more tasks
/// than threads, so a dense strip does not leave a long tail; the entries are sorted by a
/// parallel stable sort (the order is a total order on the wires, so it is the same at any
/// thread count), and the starts of the tracks are found in chunks in parallel. What stays
/// serial is edit-sized next to that: joining the lists of the strips (a copy of the entries,
/// proportional to the wires but a memory copy, not a search or a sort) and merging the two
/// lists of track starts (the number of tracks, which grows with the side of the die, not with
/// the wires).
fn gather<'a>(tech: &Tech, index: &'a Index) -> Result<Entries<'a>, Diagnostic> {
    let mut strips: Vec<Strip> = Vec::new();
    for &(_, slot) in &tech.metals {
        let pitch = tech.layers[slot].pitch;
        let Some(Some(tree)) = index.trees.get(slot) else {
            continue;
        };
        if pitch <= 0 || tree.size() == 0 {
            continue;
        }
        let hi = tree.root().envelope().upper();
        for horiz in [true, false] {
            let last = track_of(hi[usize::from(horiz)], base_of(tech, slot, horiz), pitch);
            strips.extend((0..=last / STRIP_TRACKS).map(|k| Strip {
                slot,
                horiz,
                first: k * STRIP_TRACKS,
            }));
        }
    }
    let parts = try_map(&strips, |_, st| {
        let mut out: Entries<'a> = (Vec::new(), Vec::new());
        let Some(Some(tree)) = index.trees.get(st.slot) else {
            return Ok(out);
        };
        let pitch = tech.layers[st.slot].pitch;
        let base = base_of(tech, st.slot, st.horiz);
        let env = tree.root().envelope();
        let (elo, ehi) = (env.lower(), env.upper());
        let across = (
            if st.first == 0 {
                i64::MIN / 4
            } else {
                base + st.first * pitch
            },
            base + (st.first + STRIP_TRACKS) * pitch,
        );
        let q = if st.horiz {
            AABB::from_corners([elo[0], across.0], [ehi[0], across.1])
        } else {
            AABB::from_corners([across.0, elo[1]], [across.1, ehi[1]])
        };
        for shape in tree.locate_in_envelope_intersecting(q) {
            if is_horiz(shape.rect) != st.horiz {
                continue;
            }
            let w = Wire::of(shape, st.horiz);
            let (lower, upper) = (track_of(w.c0, base, pitch), track_of(w.c1, base, pitch));
            if lower < st.first || lower >= st.first + STRIP_TRACKS {
                continue;
            }
            let e = |track| Entry {
                slot: st.slot,
                horiz: st.horiz,
                track,
                w,
            };
            out.0.push(e(upper));
            out.1.push(e(lower));
        }
        Ok(out)
    })?;
    let (mut high, mut low): Entries<'a> = (
        Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum()),
        Vec::with_capacity(parts.iter().map(|p| p.1.len()).sum()),
    );
    for (h, l) in parts {
        high.extend(h);
        low.extend(l);
    }
    sort_by_key(&mut high, Entry::key);
    sort_by_key(&mut low, Entry::key);
    Ok((high, low))
}

/// The entries of the run at `at` of `runs` when it is the track `key` (and move on), else none.
fn take<'a>(runs: &[Run], at: &mut usize, v: &'a [Entry<'a>], key: TrackKey) -> &'a [Entry<'a>] {
    match runs.get(*at) {
        Some(&(k, s, e)) if k == key => {
            *at += 1;
            &v[s..e]
        }
        _ => &[],
    }
}

/// The entries of all nets, by net row.
///
/// # Errors
/// The diagnostic of the job.
pub(crate) fn pass(
    tech: &Tech,
    rules: &Rules,
    index: &Index,
    n_nets: usize,
) -> Result<Csr<DiagEntry>, Diagnostic> {
    if !rules.diag_model {
        return csr_from_pairs::<DiagEntry>(n_nets, &[]);
    }
    // The tracks of every metal: the wires that run the same way and have the lower edge in
    // the same track of the layer.
    let (high, low) = gather(tech, index)?;
    let (high_runs, low_runs) = (runs(&high)?, runs(&low)?);
    let metal_of = |slot: usize| {
        tech.metals
            .iter()
            .find(|&&(_, s)| s == slot)
            .map_or(0, |&(m, _)| m)
    };
    let mut groups: Vec<Group<'_>> = Vec::with_capacity(high_runs.len().max(low_runs.len()));
    let (mut i, mut j) = (0, 0);
    while i < high_runs.len() || j < low_runs.len() {
        let key = match (high_runs.get(i), low_runs.get(j)) {
            (Some(a), Some(b)) => a.0.min(b.0),
            (Some(a), None) => a.0,
            (None, Some(b)) => b.0,
            (None, None) => break,
        };
        groups.push(Group {
            slot: key.0,
            metal: metal_of(key.0),
            horiz: key.1,
            track: key.2,
            high: take(&high_runs, &mut i, &high, key),
            low: take(&low_runs, &mut j, &low, key),
        });
    }
    // The groups and the wires in them are in a total order, the same at any thread count.
    let parts = try_map_costed(
        &groups,
        |g| {
            let len: i64 = g
                .high
                .iter()
                .chain(g.low.iter())
                .map(|e| (e.w.hi - e.w.lo) / 1000 + 1)
                .sum();
            u64::try_from(len).unwrap_or(0) + 1
        },
        |_, g| Ok(of_group(g, tech, rules, index)),
    )?;
    let pairs: Vec<(u32, DiagEntry)> = parts.into_iter().flatten().collect();
    csr_from_pairs(n_nets, &pairs)
}
