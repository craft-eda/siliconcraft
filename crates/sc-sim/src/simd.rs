//! Run-time dispatch of the hot loops.
//!
//! The loops are plain Rust. `multiversion` compiles each one for several x86-64 feature sets
//! and picks the best the CPU has on the first call; the target list is ordered best first
//! (AVX-512 with its vector popcount, AVX2 with BMI and POPCNT, SSE4.2 with POPCNT). Without
//! a match, and on aarch64 (where NEON is part of the baseline), the plain version runs.
//! Builds name no target CPU. See the design page for the numbers behind the choice.

use crate::count::{RowCount, count_row};
use crate::graph::Node;

#[multiversion::multiversion(targets(
    "x86_64+avx512f+avx512bw+avx512vl+avx512dq+avx512vpopcntdq+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+sse4.2+popcnt",
))]
pub(crate) fn task(
    nodes: &[Node],
    g: (&[u32], &[u32]),
    done: &[u64],
    carry: &[u8],
    out: &mut [u64],
    w: usize,
) {
    crate::eval::task_body(nodes, g, done, carry, out, w);
}

#[multiversion::multiversion(targets(
    "x86_64+avx512f+avx512bw+avx512vl+avx512dq+avx512vpopcntdq+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+sse4.2+popcnt",
))]
pub(crate) fn ordered(
    nodes: &[Node],
    g: (&[u32], &[u32]),
    carry: &[u8],
    data: &mut [u64],
    w: usize,
) {
    crate::eval::ordered_body(nodes, g, carry, data, w);
}

#[multiversion::multiversion(targets(
    "x86_64+avx512f+avx512bw+avx512vl+avx512dq+avx512vpopcntdq+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+sse4.2+popcnt",
))]
pub(crate) fn count(data: &[u64], w: usize, valid: usize, rows: &mut [RowCount]) {
    for (i, rc) in rows.iter_mut().enumerate() {
        count_row(&data[i * w..(i + 1) * w], valid, rc);
    }
}

#[cfg(test)]
#[allow(
    clippy::type_complexity,
    clippy::cast_possible_truncation,
    reason = "a test: the loops are passed as function objects, and the numbers are small"
)]
mod tests {
    //! The clone this host picks against the plain loops, which are the baseline build. On a
    //! host that picks no clone both sides are the same code.
    use std::cell::Cell;

    use super::*;
    use crate::eval::{Values, ordered_body, task_body};
    use crate::graph::{Builder, Edge, Graph, Id, Spec};

    fn next(s: &Cell<u64>) -> u64 {
        s.set(s.get().wrapping_add(0x9E37_79B9_7F4A_7C15));
        let mut z = s.get();
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Inputs, then gates of every kind (tables of 0 to 6 inputs) over earlier nodes.
    fn graph(seed: u64) -> Graph {
        let s = Cell::new(seed);
        let mut b = Builder::new();
        let mut ids: Vec<Id> = (0..12).map(|_| b.input().unwrap()).collect();
        for _ in 0..600 {
            let n = ids.len();
            let pick = || {
                let back = (next(&s) % n.min(40) as u64) as usize;
                Edge::new(ids[n - 1 - back], next(&s) & 1 == 1)
            };
            let id = match next(&s) % 4 {
                0 => b.and(pick(), pick()),
                1 => b.xor(pick(), pick()),
                2 => b.mux(pick(), pick(), pick()),
                _ => {
                    let k = (next(&s) % 7) as usize;
                    let ins: Vec<Edge> = (0..k).map(|_| pick()).collect();
                    b.table(next(&s), &ins)
                }
            };
            ids.push(id.unwrap());
        }
        b.build()
    }

    fn filled(g: &Graph, w: usize, seed: u64) -> Values {
        let mut v = Values::new(g, w).unwrap();
        let s = Cell::new(seed);
        for slot in 0..g.width(0) {
            for x in v.row_mut(slot) {
                *x = next(&s);
            }
        }
        v
    }

    #[test]
    fn the_dispatched_task_equals_the_plain_loop() {
        for (seed, w) in [(1, 1), (2, 4), (3, 5), (4, 8), (5, 13), (6, 16)] {
            let g = graph(seed);
            let run = |f: &dyn Fn(&[Node], (&[u32], &[u32]), &[u64], &[u8], &mut [u64], usize)| {
                let mut v = filled(&g, w, seed);
                let data = v.data_mut();
                for l in 1..g.depth() {
                    let (s, e) = (g.start[l] as usize, g.start[l + 1] as usize);
                    let (done, rest) = data.split_at_mut(s * w);
                    f(
                        &g.nodes[s..e],
                        (&g.fan, &g.progs),
                        done,
                        &[],
                        &mut rest[..(e - s) * w],
                        w,
                    );
                }
                v
            };
            assert_eq!(run(&task), run(&task_body), "seed {seed} w {w}");
        }
    }

    #[test]
    fn the_dispatched_ordered_run_equals_the_plain_loop() {
        let spec = |s: usize| match s {
            0 | 1 => Spec::Input,
            s => {
                let (a, b) = (s - 1, s / 2);
                let e = |i: usize| Edge::new(Id::of_slot(i), i.is_multiple_of(3));
                match s % 3 {
                    0 => Spec::And(e(a), e(b)),
                    1 => Spec::Xor(e(a), e(b)),
                    _ => Spec::Mux(e(a), e(b), e(s / 3)),
                }
            }
        };
        for w in [1, 3, 8, 13] {
            let g = Graph::ordered(500, spec).unwrap();
            let run = |f: &dyn Fn(&[Node], (&[u32], &[u32]), &[u8], &mut [u64], usize)| {
                let mut v = filled(&g, w, 9);
                f(&g.nodes, (&g.fan, &g.progs), &[], v.data_mut(), w);
                v
            };
            assert_eq!(run(&ordered), run(&ordered_body), "w {w}");
        }
    }

    #[test]
    fn the_dispatched_count_equals_the_plain_loop_over_two_blocks() {
        let s = Cell::new(3);
        for w in [1usize, 2, 5, 16] {
            let rows = 300;
            let data: Vec<u64> = (0..rows * w).map(|_| next(&s)).collect();
            let plain = {
                let mut c = vec![RowCount::default(); rows];
                for blk in [w * 64, w * 64 - 5] {
                    for (i, rc) in c.iter_mut().enumerate() {
                        count_row(&data[i * w..(i + 1) * w], blk, rc);
                    }
                }
                c
            };
            let mut dispatched = vec![RowCount::default(); rows];
            for blk in [w * 64, w * 64 - 5] {
                count(&data, w, blk, &mut dispatched);
            }
            assert_eq!(plain, dispatched, "w {w}");
        }
    }
}
