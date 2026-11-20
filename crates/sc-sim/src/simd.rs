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
    fan: &[u32],
    progs: &[u32],
    done: &[u64],
    out: &mut [u64],
    w: usize,
) {
    crate::eval::task_body(nodes, fan, progs, done, out, w);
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
