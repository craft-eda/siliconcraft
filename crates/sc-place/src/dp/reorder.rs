//! Local re-ordering.
//!
//! Pan, Viswanathan, Chu, ICCAD 2005, section III-C (p. 4): "For any k consecutive cells within
//! a segment, we try all possible left-right ordering of cells and pick the order giving the
//! best wirelength", with the cells of a group spread evenly between the left end of the first
//! cell and the right end of the last cell of the original order. The paper sets k = 3 (the
//! knob `window`).
//!
//! The spread keeps whole sites: the free space of the group, a whole number of sites, is cut
//! into `k - 1` equal parts between the cells, each rounded down to a site, so the first cell
//! of the new order starts where the group starts and the last one ends at or before where the
//! group ends. Only orders that move a cell are evaluated; the gain is measured against the
//! cells where they are, not against an even spread of the same order.

use super::{Entry, Move, Prop, Sh};

/// All orders of `0..k` in lexicographic order, the identity first.
pub(crate) fn permutations(k: usize) -> Vec<[u8; 4]> {
    fn go(cur: &mut Vec<u8>, used: &mut [bool; 4], k: usize, out: &mut Vec<[u8; 4]>) {
        if cur.len() == k {
            let mut p = [0_u8; 4];
            p[..k].copy_from_slice(cur);
            out.push(p);
            return;
        }
        for v in 0..k {
            if !used[v] {
                used[v] = true;
                cur.push(u8::try_from(v).unwrap_or(0));
                go(cur, used, k, out);
                cur.pop();
                used[v] = false;
            }
        }
    }
    let k = k.clamp(2, 4);
    let mut out = Vec::new();
    go(&mut Vec::new(), &mut [false; 4], k, &mut out);
    out
}

/// The proposals of every window of `k` cells of segment `s`, one for each window with an order
/// that gains. `perms` are the orders of `k` cells, the identity first.
pub(crate) fn propose(
    sh: &Sh<'_>,
    s: usize,
    k: usize,
    perms: &[[u8; 4]],
    evals: &mut u64,
    out: &mut Vec<Prop>,
) {
    let occ = sh.occ;
    let entries = occ.of(s);
    if !(2..=4).contains(&k) || entries.len() < k {
        return;
    }
    let seg = occ.segs[s];
    for st in 0..=entries.len() - k {
        let win = &entries[st..st + k];
        if !win.iter().all(|e| e.cell) {
            continue;
        }
        let l = win[0].x;
        let r = win[k - 1].end();
        let sum: i64 = win.iter().map(|e| e.w).sum();
        let free = r - l - sum;
        let mut best: Option<(i64, Vec<Move>)> = None;
        for p in perms.iter().skip(1) {
            *evals += 1;
            let mut moves = Vec::new();
            let mut acc = 0_i64;
            for (t, &which) in p.iter().take(k).enumerate() {
                let e: &Entry = &win[usize::from(which)];
                let t64 = i64::try_from(t).unwrap_or(0);
                let k1 = i64::try_from(k - 1).unwrap_or(1);
                let off = (t64 * free / k1) / seg.pitch * seg.pitch;
                let x = l + acc + off;
                acc += e.w;
                if x != e.x {
                    let (Ok(x32), Ok(y32)) = (i32::try_from(x), i32::try_from(seg.y)) else {
                        moves.clear();
                        break;
                    };
                    moves.push(Move {
                        obj: e.obj,
                        to: craft_core::geom::Point { x: x32, y: y32 },
                        orient: seg.orient,
                        to_seg: s,
                        to_w: e.w,
                    });
                }
            }
            if moves.is_empty() {
                continue;
            }
            if !sh.bound.allows_all(&moves) {
                continue;
            }
            let g = sh.gain2(&moves);
            if g > 0 && best.as_ref().is_none_or(|b| g > b.0) {
                best = Some((g, moves));
            }
        }
        if let Some((g, moves)) = best {
            out.push(sh.prop(moves, g, (1_u64 << 32) | u64::from(win[0].obj)));
        }
    }
}
