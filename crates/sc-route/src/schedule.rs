//! The order and the parallel units of the nets of one maze iteration: a pure function of their
//! boxes and three knobs, never of the thread count.
//!
//! **Regions.** A net whose box has a side of at most `bulk_side` `GCell`s goes to a level, the
//! least `l` with its side at most `C / 2` for the region side `C = region << l`. A level has
//! four phases, the partitions of the grid into squares of side `C` shifted by `(0, 0)`,
//! `(C / 2, 0)`, `(0, C / 2)` and `(C / 2, C / 2)`; a box of side at most `C / 2` lies inside a
//! square of at least one of them, and the net takes the first such phase. The squares of a
//! phase are disjoint, and a net reads and writes the demand inside its box only, so the
//! squares run in parallel and each routes its nets one after the other: the result equals
//! routing all of them one by one in the order (level, phase, square, position). The levels
//! keep the order of ascending size.
//!
//! **Bulk batches.** A larger net overlaps nearly every other one, so no partition separates
//! them. These nets run in batches of at most `bulk_nets` nets: every net is ripped up first,
//! all search on the same frozen demand, the bulk-synchronous form of `SPRoute` 2.0 (J. He, U.
//! Agarwal, Y. Yang, R. Manohar, K. Pingali, ASP-DAC 2022), and their routes are then added in
//! order. A route that would overflow a `GCell` and layer that had room at the start of the
//! round, and to which another route of the round added, is thrown away and searched again in
//! the next round, which sees the routes before it. Like
//! nets should not share a batch (`SPRoute`'s spatial dealing): the nets are cut, in position
//! order, which is ascending size, into chunks of [`DEAL`] batches, and each chunk is dealt by
//! the Morton order of the box centres, rank modulo the batches. When the estimated work of the
//! nets is known (the searches of the last iteration), the chunks are cut in the order of the
//! work instead, so the nets of a batch cost alike and no search of the batch is left running
//! alone after the others; otherwise the nets of a batch are of like size.
//!
//! **Cost.** Sorting the keys, `O(n log n)` for `n` nets, in parallel; 24 bytes per net.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for nets, boxes and sides"
)]

use craft_kernel::sort_by_key;

use crate::maze::MazeBox;

/// The batches a chunk of bulk nets is dealt into.
pub const DEAL: usize = 16;

/// The knobs of the schedule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScheduleParams {
    /// The region side of the lowest level, in `GCell`s, at least 2.
    pub region: u32,
    /// The largest box side routed in regions, in `GCell`s.
    pub bulk_side: u32,
    /// The most nets of a bulk batch, at least 1.
    pub bulk_nets: u32,
}

/// What runs in parallel in a phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhaseKind {
    /// Each unit is a region whose nets go one after the other.
    Regions,
    /// One batch: the nets of its single unit search on frozen demand.
    Bulk,
}

/// A phase: its kind and its units, as ranges into [`Schedule::order`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Phase {
    /// The kind.
    pub kind: PhaseKind,
    /// The units.
    pub units: Vec<(u32, u32)>,
}

/// The phases of one iteration, run one after the other.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Schedule {
    /// The positions of the nets, in routing order.
    pub order: Vec<u32>,
    /// The phases.
    pub phases: Vec<Phase>,
}

/// The sort key of a net: (level, phase, unit, position). The level of a bulk net is
/// [`BULK_LEVEL`].
type Key = (u8, u8, u64, u32);

const BULK_LEVEL: u8 = u8::MAX;

fn morton(x: u16, y: u16) -> u32 {
    let spread = |v: u16| {
        let mut v = u32::from(v);
        v = (v | (v << 8)) & 0x00ff_00ff;
        v = (v | (v << 4)) & 0x0f0f_0f0f;
        v = (v | (v << 2)) & 0x3333_3333;
        (v | (v << 1)) & 0x5555_5555
    };
    spread(x) | (spread(y) << 1)
}

/// The key of a net routed in regions.
fn region_key(b: MazeBox, side: u32, region: u32, pos: u32) -> Key {
    let mut level = 0_u8;
    let mut c = region.max(2);
    while side > c / 2 {
        c = c.saturating_mul(2);
        level += 1;
    }
    let half = c / 2;
    let fits = |lo: u16, hi: u16, o: u32| (u32::from(lo) + o) / c == (u32::from(hi) + o) / c;
    let ox = if fits(b.lo.0, b.hi.0, 0) { 0 } else { half };
    let oy = if fits(b.lo.1, b.hi.1, 0) { 0 } else { half };
    let phase = u8::from(ox != 0) | (u8::from(oy != 0) << 1);
    let col = u64::from((u32::from(b.lo.0) + ox) / c);
    let row = u64::from((u32::from(b.lo.1) + oy) / c);
    (level, phase, (row << 32) | col, pos)
}

/// The schedule of the nets with boxes `boxes`, positions in the order of the slice (ascending
/// size). `work` is the estimated work of each net, or empty: the bulk nets are then cut into
/// chunks in the order of their work (ties by position), so that the nets of a batch cost alike,
/// and not in the order of the slice.
#[must_use]
pub fn schedule(boxes: &[MazeBox], work: &[u64], p: ScheduleParams) -> Schedule {
    let side = |b: &MazeBox| {
        let (w, h) = b.size();
        u32::try_from(w.max(h)).unwrap_or(u32::MAX)
    };
    let pos32 = |k: usize| u32::try_from(k).unwrap_or(u32::MAX);
    let mut keys: Vec<Key> = Vec::with_capacity(boxes.len());
    let mut bulk: Vec<u32> = Vec::new();
    for (k, b) in boxes.iter().enumerate() {
        let s = side(b);
        if s > p.bulk_side {
            bulk.push(pos32(k));
        } else {
            keys.push(region_key(*b, s, p.region, pos32(k)));
        }
    }
    if work.len() == boxes.len() {
        sort_by_key(&mut bulk, |&k| (work[k as usize], k));
    }
    let per = (p.bulk_nets.max(1)) as usize;
    for (c, chunk) in bulk.chunks(per * DEAL).enumerate() {
        let batches = chunk.len().div_ceil(per);
        let mut dealt: Vec<(u32, u32)> = chunk
            .iter()
            .map(|&k| {
                let b = &boxes[k as usize];
                let mid = |lo: u16, hi: u16| lo + (hi - lo) / 2;
                (morton(mid(b.lo.0, b.hi.0), mid(b.lo.1, b.hi.1)), k)
            })
            .collect();
        dealt.sort_unstable();
        for (rank, &(_, k)) in dealt.iter().enumerate() {
            let unit = (c * DEAL + rank % batches) as u64;
            keys.push((BULK_LEVEL, 0, unit, k));
        }
    }
    sort_by_key(&mut keys, |x| *x);
    let mut out = Schedule {
        order: keys.iter().map(|x| x.3).collect(),
        phases: Vec::new(),
    };
    let mut i = 0;
    while i < keys.len() {
        let (level, phase, unit, _) = keys[i];
        let mut j = i;
        let mut units = Vec::new();
        let mut start = i;
        while j < keys.len() && (keys[j].0, keys[j].1) == (level, phase) {
            if level == BULK_LEVEL && keys[j].2 != unit {
                break;
            }
            if keys[j].2 != keys[start].2 {
                units.push((pos32(start), pos32(j)));
                start = j;
            }
            j += 1;
        }
        units.push((pos32(start), pos32(j)));
        let kind = if level == BULK_LEVEL {
            PhaseKind::Bulk
        } else {
            PhaseKind::Regions
        };
        out.phases.push(Phase { kind, units });
        i = j;
    }
    out
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "small values of a test on a small grid"
)]
mod tests {
    use super::{DEAL, Phase, PhaseKind, ScheduleParams, morton, schedule};
    use crate::maze::MazeBox;

    fn bx(x0: u16, y0: u16, x1: u16, y1: u16) -> MazeBox {
        MazeBox {
            lo: (x0, y0),
            hi: (x1, y1),
        }
    }

    const P: ScheduleParams = ScheduleParams {
        region: 8,
        bulk_side: 16,
        bulk_nets: 2,
    };

    #[test]
    fn nets_go_to_the_first_square_that_holds_them_by_hand() {
        // Side 4 fits level 0 (squares of 8). (0..3) lies in phase 0; (6..9, 0..3) crosses
        // column 8 and takes the shift in x; (0..3, 6..9) the shift in y; (6..9, 6..9) both;
        // side 5 needs level 1 (squares of 16).
        let boxes = [
            bx(0, 0, 3, 3),
            bx(6, 0, 9, 3),
            bx(0, 6, 3, 9),
            bx(6, 6, 9, 9),
            bx(0, 0, 4, 4),
            bx(1, 1, 3, 3),
        ];
        let s = schedule(&boxes, &[], P);
        assert_eq!(s.order, [0, 5, 1, 2, 3, 4]);
        let units: Vec<Vec<(u32, u32)>> = s.phases.iter().map(|p| p.units.clone()).collect();
        assert_eq!(
            units,
            [
                vec![(0, 2)],
                vec![(2, 3)],
                vec![(3, 4)],
                vec![(4, 5)],
                vec![(5, 6)]
            ]
        );
        assert!(s.phases.iter().all(|p| p.kind == PhaseKind::Regions));
    }

    #[test]
    fn far_apart_nets_share_a_phase_in_their_own_squares() {
        let s = schedule(
            &[bx(0, 0, 3, 3), bx(1, 1, 2, 2), bx(40, 40, 43, 43)],
            &[],
            P,
        );
        assert_eq!(s.order, [0, 1, 2]);
        assert_eq!(
            s.phases,
            [Phase {
                kind: PhaseKind::Regions,
                units: vec![(0, 2), (2, 3)]
            }]
        );
    }

    /// Random boxes of every size on a grid of 300 by 300.
    fn random_boxes(mut s: u64, n: usize) -> Vec<MazeBox> {
        let mut next = move |m: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % m
        };
        (0..n)
            .map(|_| {
                let e = next(7);
                let side = 1 + next(1 << (1 + e)) as u16;
                let (x, y) = (next(280) as u16, next(280) as u16);
                let h = 1 + next(u64::from(side)) as u16;
                bx(x, y, x + side - 1, y + h - 1)
            })
            .collect()
    }

    #[test]
    fn every_net_runs_once_and_the_squares_of_a_phase_are_disjoint() {
        for seed in 1..20 {
            let boxes = random_boxes(seed * 7919, 800);
            let s = schedule(&boxes, &[], P);
            let mut seen = s.order.clone();
            seen.sort_unstable();
            assert!(seen.iter().enumerate().all(|(i, &k)| i as u32 == k));
            let mut covered = 0;
            let mut regions = 0;
            for p in &s.phases {
                for u in &p.units {
                    assert_eq!(u.0, covered);
                    covered = u.1;
                }
                if p.kind != PhaseKind::Regions {
                    continue;
                }
                regions += p.units.len();
                // The boxes of each unit, against the boxes of the other units.
                for (a, ua) in p.units.iter().enumerate() {
                    for ub in &p.units[a + 1..] {
                        for &i in &s.order[ua.0 as usize..ua.1 as usize] {
                            for &j in &s.order[ub.0 as usize..ub.1 as usize] {
                                let (x, y) = (&boxes[i as usize], &boxes[j as usize]);
                                let apart = x.hi.0 < y.lo.0
                                    || y.hi.0 < x.lo.0
                                    || x.hi.1 < y.lo.1
                                    || y.hi.1 < x.lo.1;
                                assert!(apart, "seed {seed}: {x:?} and {y:?}");
                            }
                        }
                    }
                }
            }
            assert_eq!(covered as usize, boxes.len());
            assert!(regions > 100, "{regions}");
        }
    }

    #[test]
    fn large_nets_run_in_batches_and_like_nets_are_dealt_apart() {
        // Eight equal nets side by side, as the bits of a bus, and a net that fits a region.
        let mut boxes: Vec<MazeBox> = (0..8).map(|k| bx(k, 0, k + 40, 40)).collect();
        boxes.push(bx(0, 0, 3, 3));
        let s = schedule(&boxes, &[], P);
        assert_eq!(s.order[0], 8);
        assert_eq!(s.phases[0].kind, PhaseKind::Regions);
        let batches = &s.phases[1..];
        assert_eq!(batches.len(), 4);
        for b in batches {
            assert_eq!(b.kind, PhaseKind::Bulk);
            assert_eq!(b.units.len(), 1);
            let (a, e) = b.units[0];
            assert_eq!(e - a, 2);
            // The two nets of a batch are 4 ranks apart in the Morton order of the centres.
            let (x, y) = (s.order[a as usize], s.order[a as usize + 1]);
            assert!(x.abs_diff(y) >= 2, "{x} and {y}");
        }
    }

    #[test]
    fn bulk_chunks_are_cut_in_the_order_of_the_work_when_it_is_known() {
        // 64 large nets of one size; the first 32 positions are expensive, the last 32 cheap.
        // A chunk is 32 nets (2 per batch, 16 batches). Cut by position, the first batches hold
        // the expensive nets; cut by work, the cheap nets go first and no batch mixes the two.
        let boxes: Vec<MazeBox> = (0..64).map(|k| bx(k, 0, k + 40, 40)).collect();
        let work: Vec<u64> = (0..64)
            .map(|k| if k < 32 { 1000 + k } else { k - 32 })
            .collect();
        let first_batch = |w: &[u64]| {
            let s = schedule(&boxes, w, P);
            let b = &s.phases[0];
            assert_eq!(b.kind, PhaseKind::Bulk);
            let (a, e) = b.units[0];
            let mut v: Vec<u32> = s.order[a as usize..e as usize].to_vec();
            v.sort_unstable();
            v
        };
        assert!(first_batch(&[]).iter().all(|&k| k < 32));
        assert!(first_batch(&work).iter().all(|&k| k >= 32));
        let s = schedule(&boxes, &work, P);
        for b in &s.phases {
            let (a, e) = b.units[0];
            let v = &s.order[a as usize..e as usize];
            assert!(
                v.iter().all(|&k| k < 32) || v.iter().all(|&k| k >= 32),
                "{v:?}"
            );
        }
    }

    #[test]
    fn a_chunk_holds_nets_of_like_size() {
        let params = ScheduleParams {
            region: 8,
            bulk_side: 0,
            bulk_nets: 1,
        };
        let boxes: Vec<MazeBox> = (0..u16::try_from(2 * DEAL).unwrap())
            .map(|k| bx(0, 0, k + 1, k + 1))
            .collect();
        let s = schedule(&boxes, &[], params);
        // The first chunk is the first DEAL positions, in any order; then the rest.
        assert!(s.order[..DEAL].iter().all(|&k| (k as usize) < DEAL));
        assert!(s.order[DEAL..].iter().all(|&k| (k as usize) >= DEAL));
    }

    #[test]
    fn the_morton_code_interleaves_the_bits() {
        assert_eq!(morton(0b11, 0b01), 0b0111);
        assert_eq!(morton(0xffff, 0), 0x5555_5555);
        assert_eq!(morton(0, 0xffff), 0xaaaa_aaaa);
    }
}
