//! Step 3: the choice of points per cluster of neighbours in a row `[@pao20, p. 4]`.
//!
//! Instances of one row form a cluster while the gap between neighbours is within what a via and
//! its rules reach (the paper asks for no empty site; a gap within reach can still conflict, and
//! one beyond it cannot). Clusters are independent, so they run in parallel.
//!
//! What neighbours do to each other depends only on their unique instances and their distance,
//! so it is computed once per such key (`Table`): the points blocked by the fixed metal of the
//! neighbour `[@fastpass24, p. 1570]` and the conflicting pairs of points. The tables are computed
//! first, in parallel, one task per key; a cluster reads them.
//!
//! - [`Selection::Dp`]: the program of the paper over the patterns of each instance along the
//!   cluster, with conflicts between direct neighbours only. Conflicts it does not see stay
//!   and are reported.
//! - [`Selection::Sat`]: incremental SAT over the points of each pin, with every conflict
//!   within reach ([`super::sat`]).
//!
//! Both end with the same check of the choice against all conflicts, so their reports compare.
//!
//! Memory: the tables (the conflicting pairs within reach per key), and per running task the
//! largest cluster of its chunk: its points, conflict edges and solver.

use craft_api::diag::Diagnostic;
use craft_core::geom::Dbu;
use craft_kernel::sort::sort_by_key;
use craft_kernel::{Job, tree_reduce, try_map};

use super::data::{AccessPoint, NO_POINT};
use super::geom::{gaps, shift};
use super::model::Selection;
use super::patterns::{Conflicts, DRC_COST, Patterns, add_via, point_cost, route_pieces, via_box};
use super::points::{Points, Reason};
use super::rules::{Item, OWNER_CONTEXT, layers_near};
use super::sat::{Problem, select};
use super::unique::{Frame, Prep};

/// The owners of the right neighbour in a check of a table.
const RIGHT: u32 = 1 << 20;
/// The cost per task of the cluster pass, in points.
const CLUSTER_GRAIN: u64 = 1 << 12;

/// What the analysis of one unique instance gave.
pub(crate) struct Analysed {
    pub frame: Frame,
    pub points: Points,
    pub conf: Conflicts,
    pub patterns: Patterns,
}

/// Two neighbours: the left and right unique instances and the distance of their corners.
pub(crate) type PairKey = (u32, u32, Dbu);

/// What neighbours do to each other. Points are numbered per unique instance.
#[derive(Clone, Debug, Default)]
pub(crate) struct Table {
    /// The conflicting pairs (left, right), sorted.
    pairs: Vec<(u32, u32)>,
    /// The points of the left one blocked by fixed metal of the right one, sorted.
    blocked_left: Vec<u32>,
    /// The points of the right one blocked by fixed metal of the left one, sorted.
    blocked_right: Vec<u32>,
    /// Per pattern pair (row by left pattern) whether they conflict.
    pattern_hit: Vec<bool>,
    /// The patterns of the right one, the row stride of `pattern_hit`.
    stride: usize,
}

/// The members of a cluster: instance indexes along the row.
pub(crate) type Cluster = Vec<u32>;

/// The clusters of the instances, in row order. The sort and the cut per row run in parallel; the
/// serial part finds the rows, one binary search per row.
pub(crate) fn clusters(prep: &Prep<'_>, gap_limit: i64) -> Result<Vec<Cluster>, Diagnostic> {
    let insts = &prep.input.insts;
    let mut order: Vec<u32> = (0..u32::try_from(insts.len()).unwrap_or(u32::MAX))
        .filter(|&i| insts[i as usize].in_row)
        .collect();
    sort_by_key(&mut order, |&i| {
        let a = insts[i as usize].at;
        (a.y, a.x, i)
    });
    let mut rows: Vec<(usize, usize)> = Vec::new();
    let mut s = 0;
    while s < order.len() {
        let y = insts[order[s] as usize].at.y;
        let e = s + order[s..].partition_point(|&i| insts[i as usize].at.y == y);
        rows.push((s, e));
        s = e;
    }
    let per_row = try_map(&rows, |_, &(s, e)| {
        let mut out: Vec<Cluster> = Vec::new();
        let mut right = i64::MIN;
        for &i in &order[s..e] {
            let b = prep.box_of(&insts[i as usize]);
            let joins = !out.is_empty() && i64::from(b.lo.x) - right <= gap_limit;
            if joins && let Some(c) = out.last_mut() {
                c.push(i);
                right = right.max(i64::from(b.hi.x));
            } else {
                out.push(vec![i]);
                right = i64::from(b.hi.x);
            }
        }
        Ok(out)
    })?;
    let mut out: Vec<Cluster> = per_row.into_iter().flatten().collect();
    out.extend(
        (0..u32::try_from(insts.len()).unwrap_or(u32::MAX))
            .filter(|&i| !insts[i as usize].in_row)
            .map(|i| vec![i]),
    );
    Ok(out)
}

/// The pairs of members of a cluster within reach of each other, as positions, with their key.
fn neighbours(
    prep: &Prep<'_>,
    of_inst: &[u32],
    c: &[u32],
    gap_limit: i64,
) -> Vec<(u32, u32, PairKey)> {
    let insts = &prep.input.insts;
    let mut out = Vec::new();
    for (i, &a) in c.iter().enumerate() {
        let ia = &insts[a as usize];
        let right = i64::from(prep.box_of(ia).hi.x);
        for (k, &b) in c[i + 1..].iter().enumerate() {
            let ib = &insts[b as usize];
            if i64::from(ib.at.x) - right > gap_limit {
                break;
            }
            let key = (of_inst[a as usize], of_inst[b as usize], ib.at.x - ia.at.x);
            let (i, j) = (i, i + 1 + k);
            out.push((
                u32::try_from(i).unwrap_or(u32::MAX),
                u32::try_from(j).unwrap_or(u32::MAX),
                key,
            ));
        }
    }
    out
}

/// The keys of a chunk, sorted, without repeats.
pub(crate) fn chunk_keys(
    prep: &Prep<'_>,
    of_inst: &[u32],
    chunk: &[&Cluster],
    gap_limit: i64,
) -> Vec<PairKey> {
    let mut v: Vec<PairKey> = Vec::new();
    for c in chunk {
        v.extend(
            neighbours(prep, of_inst, c, gap_limit)
                .into_iter()
                .map(|n| n.2),
        );
    }
    v.sort_unstable();
    v.dedup();
    v
}

/// The keys of all chunks, sorted, without repeats: a merge tree over the chunks, whose last
/// merge has the size of the result, the distinct pairs of unique instances.
pub(crate) fn join_keys(parts: &[Vec<PairKey>]) -> Vec<PairKey> {
    tree_reduce(
        parts,
        1,
        |leaf| leaf.first().cloned().unwrap_or_default(),
        |a, b| {
            let mut out = Vec::with_capacity(a.len().max(b.len()));
            let (mut i, mut j) = (0, 0);
            while i < a.len() || j < b.len() {
                let next = match (a.get(i), b.get(j)) {
                    (Some(x), Some(y)) if x <= y => {
                        i += 1;
                        if x == y {
                            j += 1;
                        }
                        *x
                    }
                    (_, Some(y)) => {
                        j += 1;
                        *y
                    }
                    (Some(x), None) => {
                        i += 1;
                        *x
                    }
                    (None, None) => break,
                };
                out.push(next);
            }
            out
        },
    )
    .unwrap_or_default()
}

/// The chunks of clusters by cost: the points of their members.
pub(crate) fn chunk_by_cost<'a>(
    clusters: &'a [Cluster],
    of_inst: &[u32],
    units: &[Analysed],
) -> Vec<Vec<&'a Cluster>> {
    let mut out = Vec::new();
    let (mut cur, mut cost): (Vec<&Cluster>, u64) = (Vec::new(), 0);
    for c in clusters {
        cost += c
            .iter()
            .map(|&i| units[of_inst[i as usize] as usize].points.points.len() as u64 + 1)
            .sum::<u64>();
        cur.push(c);
        if cost >= CLUSTER_GRAIN {
            out.push(std::mem::take(&mut cur));
            cost = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The table of `key`.
#[allow(
    clippy::too_many_lines,
    reason = "the two blocked lists and the pairs, in order"
)]
pub(crate) fn table(prep: &Prep<'_>, units: &[Analysed], key: PairKey) -> Table {
    let (a, b, dx) = (&units[key.0 as usize], &units[key.1 as usize], key.2);
    let boxes = |u: &Analysed| -> Vec<(u32, craft_core::geom::Rect, Dbu)> {
        u.points
            .points
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                via_box(prep, p).map(|(r, reach)| (u32::try_from(i).unwrap_or(u32::MAX), r, reach))
            })
            .collect()
    };
    let (ba, bb) = (boxes(a), boxes(b));
    let pin_a = pin_index(&a.points);
    let pin_b = pin_index(&b.points);
    let mut t = Table::default();
    let mut items: Vec<Item> = Vec::with_capacity(32);
    // Points of the left one against the fixed metal of the right one, and the other way.
    for &(i, r, reach) in &ba {
        if i64::from(r.hi.x) + i64::from(reach) < i64::from(dx) {
            continue;
        }
        let p = &a.points.points[i as usize];
        items.clear();
        add_via(
            prep,
            &a.frame,
            p,
            pin_a[i as usize],
            pin_a[i as usize],
            0,
            &mut items,
        );
        add_fixed(prep, &b.frame, p, -dx, dx, &mut items);
        items.sort_unstable();
        items.dedup();
        if prep.rules.first_violation(&items).is_some() {
            t.blocked_left.push(i);
        }
    }
    for &(i, r, reach) in &bb {
        if i64::from(r.lo.x) + i64::from(dx) - i64::from(reach) > i64::from(a.frame.size.x) {
            continue;
        }
        let p = &b.points.points[i as usize];
        items.clear();
        add_via(
            prep,
            &b.frame,
            p,
            pin_b[i as usize] | RIGHT,
            pin_b[i as usize],
            dx,
            &mut items,
        );
        add_fixed(prep, &a.frame, p, dx, 0, &mut items);
        items.sort_unstable();
        items.dedup();
        if prep.rules.first_violation(&items).is_some() {
            t.blocked_right.push(i);
        }
    }
    // Pairs within reach: the points of the right one sorted by their left side.
    let mut right: Vec<(u32, craft_core::geom::Rect, Dbu)> = bb
        .iter()
        .map(|&(i, r, reach)| (i, shift(r, dx, 0), reach))
        .collect();
    right.sort_unstable_by_key(|x| (x.1.lo.x, x.0));
    let most = i64::from(ba.iter().chain(&bb).map(|x| x.2).max().unwrap_or(0));
    for &(i, ra, reach_a) in &ba {
        for &(j, rb, reach_b) in &right {
            if i64::from(rb.lo.x) - i64::from(ra.hi.x) > most {
                break;
            }
            let reach = i64::from(reach_a.max(reach_b));
            let (gx, gy) = gaps(ra, rb);
            if gx > reach || gy > reach {
                continue;
            }
            items.clear();
            add_via(
                prep,
                &a.frame,
                &a.points.points[i as usize],
                pin_a[i as usize],
                pin_a[i as usize],
                0,
                &mut items,
            );
            add_via(
                prep,
                &b.frame,
                &b.points.points[j as usize],
                pin_b[j as usize] | RIGHT,
                pin_b[j as usize],
                dx,
                &mut items,
            );
            items.sort_unstable();
            items.dedup();
            if prep.rules.first_violation(&items).is_some() {
                t.pairs.push((i, j));
            }
        }
    }
    t.blocked_left.sort_unstable();
    t.blocked_right.sort_unstable();
    t.pairs.sort_unstable();
    fill_pattern_hits(&mut t, a, b);
    t
}

/// Adds the fixed shapes of `frame` (not the shapes of the design, which the instance itself has)
/// near the via of `p`, for a neighbour. `to_frame` moves a shape of the via into the frame of
/// the neighbour and `out_shift` moves a shape of the neighbour into the frame of the check.
fn add_fixed(
    prep: &Prep<'_>,
    frame: &Frame,
    p: &AccessPoint,
    to_frame: Dbu,
    out_shift: Dbu,
    items: &mut Vec<Item>,
) {
    for q in route_pieces(prep, p).iter() {
        let rect = shift(shift(q.rect, p.x, p.y), to_frame, 0);
        let start = items.len();
        frame.near(
            prep.rules,
            q.layer,
            rect,
            |i| i.owner != OWNER_CONTEXT,
            items,
        );
        for i in &mut items[start..] {
            i.owner = (i.owner & 0xF_FFFF) | (1 << 21);
            i.rect = shift(i.rect, out_shift, 0);
        }
    }
}

fn pin_index(p: &Points) -> Vec<u32> {
    let mut out = vec![0u32; p.points.len()];
    for (pin, w) in p.pin_off.windows(2).enumerate() {
        for a in w[0]..w[1] {
            out[a as usize] = u32::try_from(pin).unwrap_or(u32::MAX);
        }
    }
    out
}

fn row_points(u: &Analysed, row: &[u16]) -> Vec<u32> {
    row.iter()
        .enumerate()
        .filter(|(_, c)| **c != NO_POINT)
        .map(|(pin, &c)| u.points.pin_off[pin] + u32::from(c))
        .collect()
}

fn fill_pattern_hits(t: &mut Table, a: &Analysed, b: &Analysed) {
    let (pa, pb) = (a.patterns.rows.len().max(1), b.patterns.rows.len().max(1));
    t.stride = pb;
    t.pattern_hit = vec![false; pa * pb];
    let rows_a: Vec<Vec<u32>> = a.patterns.rows.iter().map(|r| row_points(a, r)).collect();
    let rows_b: Vec<Vec<u32>> = b.patterns.rows.iter().map(|r| row_points(b, r)).collect();
    for (i, ra) in rows_a.iter().enumerate() {
        for (j, rb) in rows_b.iter().enumerate() {
            let hit = ra.iter().any(|x| t.blocked_left.binary_search(x).is_ok())
                || rb.iter().any(|x| t.blocked_right.binary_search(x).is_ok())
                || ra
                    .iter()
                    .any(|x| rb.iter().any(|y| t.pairs.binary_search(&(*x, *y)).is_ok()));
            t.pattern_hit[i * pb + j] = hit;
        }
    }
}

/// The points of `u` blocked at this instance by fixed shapes of the design that end inside its
/// window. Work: the shapes near this instance only.
fn blocked_here(prep: &Prep<'_>, u: &Analysed, inst: u32) -> Vec<u32> {
    let (_, rest) = prep.context_of(&prep.input.insts[inst as usize]);
    if rest.is_empty() {
        return Vec::new();
    }
    let pins = pin_index(&u.points);
    let mut out = Vec::new();
    let mut items: Vec<Item> = Vec::with_capacity(16);
    for (i, p) in u.points.points.iter().enumerate() {
        items.clear();
        for q in route_pieces(prep, p).iter() {
            let r = shift(q.rect, p.x, p.y);
            let reach = i64::from(prep.rules.reach(q.layer));
            let near = |l| layers_near(prep.rules, q.layer).any(|x| x == l);
            for s in rest.iter().filter(|s| near(s.layer)) {
                let (gx, gy) = gaps(r, s.rect);
                if gx <= reach && gy <= reach {
                    items.push(Item {
                        layer: s.layer,
                        owner: OWNER_CONTEXT,
                        rect: s.rect,
                        routed: false,
                    });
                }
            }
        }
        if items.is_empty() {
            continue;
        }
        add_via(prep, &u.frame, p, pins[i], pins[i], 0, &mut items);
        items.sort_unstable();
        items.dedup();
        if prep.rules.first_violation(&items).is_some() {
            out.push(u32::try_from(i).unwrap_or(u32::MAX));
        }
    }
    out
}

/// Two chosen points that break a rule together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conflict {
    /// The first instance.
    pub inst_a: u32,
    /// Its pin.
    pub pin_a: u16,
    /// The second instance.
    pub inst_b: u32,
    /// Its pin.
    pub pin_b: u16,
}

/// A pin of one instance without access.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoAccess {
    /// The instance.
    pub inst: u32,
    /// The pin in the master.
    pub pin: u16,
    /// Why.
    pub reason: Reason,
}

/// What one chunk of clusters gave.
#[derive(Default)]
pub(crate) struct ChunkOut {
    /// Per instance its start in `choice`.
    pub starts: Vec<(u32, u32)>,
    /// The choices of the instances, one entry per master pin.
    pub choice: Vec<u16>,
    /// The pairs of chosen points that conflict.
    pub conflicts: Vec<Conflict>,
    /// Chosen points blocked by a fixed shape: an instance and a pin.
    pub blocked: Vec<(u32, u16)>,
    /// The pins all of whose points are blocked at their instance.
    pub no_access: Vec<NoAccess>,
    /// The sum of the costs of the chosen points.
    pub cost: u64,
    /// Solver components and calls and components without a solution.
    pub solved: u64,
    /// Solver calls.
    pub calls: u64,
    /// Components without a conflict-free choice.
    pub unsat: u64,
    /// Work of the solver.
    pub units: u64,
}

/// Solves one chunk.
#[allow(clippy::too_many_arguments, reason = "the shared tables of the pass")]
pub(crate) fn solve_chunk(
    prep: &Prep<'_>,
    units: &[Analysed],
    of_inst: &[u32],
    keys: &[PairKey],
    tables: &[Table],
    chunk: &[&Cluster],
    gap_limit: i64,
    selection: Selection,
    job: &Job,
) -> Result<ChunkOut, Diagnostic> {
    let child = job.child(None);
    let mut out = ChunkOut::default();
    for c in chunk {
        job.check()?;
        solve_cluster(
            prep, units, of_inst, keys, tables, c, gap_limit, selection, &child, &mut out,
        )?;
    }
    out.units = child.progress().done;
    Ok(out)
}

#[allow(clippy::too_many_arguments, reason = "the shared tables of the pass")]
fn solve_cluster(
    prep: &Prep<'_>,
    units: &[Analysed],
    of_inst: &[u32],
    keys: &[PairKey],
    tables: &[Table],
    c: &[u32],
    gap_limit: i64,
    selection: Selection,
    job: &Job,
    out: &mut ChunkOut,
) -> Result<(), Diagnostic> {
    let unit = |i: usize| &units[of_inst[c[i] as usize] as usize];
    let near: Vec<(u32, u32, usize)> = neighbours(prep, of_inst, c, gap_limit)
        .into_iter()
        .filter_map(|(i, j, k)| keys.binary_search(&k).ok().map(|t| (i, j, t)))
        .collect();
    // Per member its blocked points: by the design here and by its neighbours.
    let mut blocked: Vec<Vec<u32>> = (0..c.len())
        .map(|i| blocked_here(prep, unit(i), c[i]))
        .collect();
    for &(i, j, t) in &near {
        blocked[i as usize].extend(&tables[t].blocked_left);
        blocked[j as usize].extend(&tables[t].blocked_right);
    }
    for b in &mut blocked {
        b.sort_unstable();
        b.dedup();
    }
    let mut chosen: Vec<Vec<u16>> = match selection {
        Selection::Dp => choose_dp(c, &unit, &near, tables, &blocked),
        Selection::Sat => choose_sat(c, &unit, &near, tables, &blocked, job, out)?,
    };
    // The check of the choice against every conflict within reach.
    let mut masks: Vec<Vec<bool>> = Vec::with_capacity(c.len());
    let mut pin_maps: Vec<Vec<u32>> = Vec::with_capacity(c.len());
    let mut none_left: Vec<(usize, usize)> = Vec::new();
    for (i, row) in chosen.iter().enumerate() {
        let u = unit(i);
        let mut mask = vec![false; u.points.points.len()];
        let pins = pin_index(&u.points);
        for (pin, &ch) in row.iter().enumerate() {
            if ch == NO_POINT {
                continue;
            }
            let a = u.points.pin_off[pin] + u32::from(ch);
            mask[a as usize] = true;
            out.cost += point_cost(&u.points.points[a as usize]);
            if blocked[i].binary_search(&a).is_ok() {
                let (s, e) = (u.points.pin_off[pin], u.points.pin_off[pin + 1]);
                let all = (s..e).all(|x| blocked[i].binary_search(&x).is_ok());
                let pin16 = u16::try_from(pin).unwrap_or(u16::MAX);
                if all {
                    none_left.push((i, pin));
                    out.no_access.push(NoAccess {
                        inst: c[i],
                        pin: pin16,
                        reason: Reason::Blocked,
                    });
                } else {
                    out.blocked.push((c[i], pin16));
                }
            }
            for &b in u.conf.of(a) {
                if b > a && pins[b as usize] != pins[a as usize] && row_has(row, u, b) {
                    out.conflicts.push(Conflict {
                        inst_a: c[i],
                        pin_a: u16::try_from(pin).unwrap_or(u16::MAX),
                        inst_b: c[i],
                        pin_b: u16::try_from(pins[b as usize]).unwrap_or(u16::MAX),
                    });
                }
            }
        }
        masks.push(mask);
        pin_maps.push(pins);
    }
    for &(i, j, t) in &near {
        for &(a, b) in &tables[t].pairs {
            if masks[i as usize][a as usize] && masks[j as usize][b as usize] {
                out.conflicts.push(Conflict {
                    inst_a: c[i as usize],
                    pin_a: u16::try_from(pin_maps[i as usize][a as usize]).unwrap_or(u16::MAX),
                    inst_b: c[j as usize],
                    pin_b: u16::try_from(pin_maps[j as usize][b as usize]).unwrap_or(u16::MAX),
                });
            }
        }
    }
    // A pin with every point blocked has no choice to hand to the router.
    for (i, pin) in none_left {
        chosen[i][pin] = NO_POINT;
    }
    for (i, row) in chosen.iter().enumerate() {
        let start = u32::try_from(out.choice.len()).unwrap_or(u32::MAX);
        out.starts.push((c[i], start));
        out.choice.extend_from_slice(row);
    }
    Ok(())
}

fn row_has(row: &[u16], u: &Analysed, a: u32) -> bool {
    let pin = u.points.pin_off.partition_point(|&s| s <= a) - 1;
    row.get(pin)
        .is_some_and(|&c| c != NO_POINT && u.points.pin_off[pin] + u32::from(c) == a)
}

/// The program over the patterns of the members `[@pao20, p. 4]`.
fn choose_dp<'a>(
    c: &[u32],
    unit: &impl Fn(usize) -> &'a Analysed,
    near: &[(u32, u32, usize)],
    tables: &[Table],
    blocked: &[Vec<u32>],
) -> Vec<Vec<u16>> {
    let n = c.len();
    let rows = |i: usize| unit(i).patterns.rows.len().max(1);
    // The cost of each pattern of a member.
    let own: Vec<Vec<u64>> = (0..n)
        .map(|i| {
            let u = unit(i);
            if u.patterns.rows.is_empty() {
                return vec![0];
            }
            u.patterns
                .rows
                .iter()
                .map(|r| {
                    row_points(u, r)
                        .iter()
                        .map(|&a| {
                            let hit = blocked_here_only(blocked, i, a);
                            point_cost(&u.points.points[a as usize])
                                + if hit { DRC_COST } else { 0 }
                        })
                        .sum()
                })
                .collect()
        })
        .collect();
    let mut dp: Vec<Vec<(u64, u32)>> = Vec::with_capacity(n);
    dp.push(own[0].iter().map(|&v| (v, u32::MAX)).collect());
    for i in 1..n {
        // The table of the direct neighbours, if they are within reach.
        let t = near
            .iter()
            .find(|&&(a, b, _)| a as usize == i - 1 && b as usize == i)
            .map(|&(_, _, t)| &tables[t]);
        let mut row = Vec::with_capacity(rows(i));
        for (q, &cost) in own[i].iter().enumerate() {
            let mut best = (u64::MAX, 0u32);
            for (p, &(before, _)) in dp[i - 1].iter().enumerate() {
                let hit = t.is_some_and(|t| t.pattern_hit[p * t.stride + q]);
                let total =
                    before
                        .saturating_add(cost)
                        .saturating_add(if hit { DRC_COST } else { 0 });
                if total < best.0 {
                    best = (total, u32::try_from(p).unwrap_or(u32::MAX));
                }
            }
            row.push(best);
        }
        dp.push(row);
    }
    let mut at = 0usize;
    let mut least = u64::MAX;
    for (p, &(cost, _)) in dp[n - 1].iter().enumerate() {
        if cost < least {
            least = cost;
            at = p;
        }
    }
    let mut pick = vec![0usize; n];
    for i in (0..n).rev() {
        pick[i] = at;
        at = dp[i][at].1 as usize;
    }
    (0..n)
        .map(|i| {
            let u = unit(i);
            u.patterns
                .rows
                .get(pick[i])
                .cloned()
                .unwrap_or_else(|| vec![NO_POINT; u.frame.pins.len()])
        })
        .collect()
}

fn blocked_here_only(blocked: &[Vec<u32>], i: usize, a: u32) -> bool {
    blocked[i].binary_search(&a).is_ok()
}

/// Incremental SAT over the points of the pins of the members `[@fastpass24, p. 1572]`.
fn choose_sat<'a>(
    c: &[u32],
    unit: &impl Fn(usize) -> &'a Analysed,
    near: &[(u32, u32, usize)],
    tables: &[Table],
    blocked: &[Vec<u32>],
    job: &Job,
    out: &mut ChunkOut,
) -> Result<Vec<Vec<u16>>, Diagnostic> {
    let n = c.len();
    let mut base = Vec::with_capacity(n);
    let mut total = 0u32;
    for i in 0..n {
        base.push(total);
        total += u32::try_from(unit(i).points.points.len()).unwrap_or(0);
    }
    let mut prob = Problem::default();
    prob.pin_off.push(0);
    // Per member the first pin of the problem.
    let mut first_pin = Vec::with_capacity(n);
    let mut fallback: Vec<Vec<u16>> = Vec::with_capacity(n);
    for i in 0..n {
        let u = unit(i);
        let npins = u.frame.pins.len();
        first_pin.push(prob.pin_off.len() - 1);
        let mut row = vec![NO_POINT; npins];
        for pin in 0..npins {
            let (s, e) = (u.points.pin_off[pin], u.points.pin_off[pin + 1]);
            if s < e {
                // A pin with every point blocked keeps its first point for the report.
                row[pin] = 0;
            }
            // Cheapest first [@fastpass24, p. 1571]; the found order on a tie.
            let mut free: Vec<u32> = (s..e)
                .filter(|a| blocked[i].binary_search(a).is_err())
                .collect();
            free.sort_by_key(|&a| (point_cost(&u.points.points[a as usize]), a));
            prob.routes.extend(free.iter().map(|&a| base[i] + a));
            prob.pin_off
                .push(u32::try_from(prob.routes.len()).unwrap_or(u32::MAX));
        }
        fallback.push(row);
        // Conflicts inside the cell.
        for a in 0..u.conf.points() {
            let a = u32::try_from(a).unwrap_or(u32::MAX);
            for &b in u.conf.of(a) {
                if b > a {
                    prob.edges.push((base[i] + a, base[i] + b));
                }
            }
        }
    }
    for &(i, j, t) in near {
        for &(a, b) in &tables[t].pairs {
            prob.edges
                .push((base[i as usize] + a, base[j as usize] + b));
        }
    }
    let sel = select(&prob, job)?;
    out.solved += u64::from(sel.solved_components);
    out.calls += sel.calls;
    out.unsat += u64::from(sel.unsat_components);
    let mut result = fallback;
    for i in 0..n {
        let u = unit(i);
        for pin in 0..u.frame.pins.len() {
            let k = first_pin[i] + pin;
            let (s, e) = (prob.pin_off[k] as usize, prob.pin_off[k + 1] as usize);
            if s == e {
                continue;
            }
            let route = prob.routes[s + sel.choice[k] as usize];
            let a = route - base[i];
            result[i][pin] = u16::try_from(a - u.points.pin_off[pin]).unwrap_or(NO_POINT);
        }
    }
    Ok(result)
}
