//! Dispatch of the hot loops (dev: all candidates, chosen at run time by `set`).

use std::sync::atomic::{AtomicU8, Ordering};

use crate::count::{RowCount, count_row};
use crate::graph::Node;

/// The candidates of the SIMD measure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dispatch {
    /// The loops as written, compiled for the baseline CPU.
    Plain,
    /// `multiversion`: the loops compiled for each feature set, chosen at run time.
    Multiversion,
    /// `pulp`: the loops inside the vectorize region of the best set, chosen at run time.
    Pulp,
}

static CHOICE: AtomicU8 = AtomicU8::new(0);

/// Chooses the candidate (the measure only).
pub fn set(d: Dispatch) {
    CHOICE.store(d as u8, Ordering::Relaxed);
}

fn get() -> Dispatch {
    match CHOICE.load(Ordering::Relaxed) {
        1 => Dispatch::Multiversion,
        2 => Dispatch::Pulp,
        _ => Dispatch::Plain,
    }
}

pub(crate) fn task(
    nodes: &[Node],
    fan: &[u32],
    progs: &[u32],
    done: &[u64],
    out: &mut [u64],
    w: usize,
) {
    match get() {
        Dispatch::Plain => crate::eval::task_body(nodes, fan, progs, done, out, w),
        Dispatch::Multiversion => mv_task(nodes, fan, progs, done, out, w),
        Dispatch::Pulp => pulp_task(nodes, fan, progs, done, out, w),
    }
}

pub(crate) fn count(data: &[u64], w: usize, valid: usize, rows: &mut [RowCount]) {
    match get() {
        Dispatch::Plain => count_body(data, w, valid, rows),
        Dispatch::Multiversion => mv_count(data, w, valid, rows),
        Dispatch::Pulp => pulp_count(data, w, valid, rows),
    }
}

#[inline(always)]
fn count_body(data: &[u64], w: usize, valid: usize, rows: &mut [RowCount]) {
    for (i, rc) in rows.iter_mut().enumerate() {
        count_row(&data[i * w..(i + 1) * w], valid, rc);
    }
}

#[multiversion::multiversion(targets(
    "x86_64+avx512f+avx512bw+avx512vl+avx512dq+avx512vpopcntdq+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+avx2+bmi1+bmi2+popcnt+lzcnt+fma",
    "x86_64+sse4.2+popcnt",
))]
fn mv_task(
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
fn mv_count(data: &[u64], w: usize, valid: usize, rows: &mut [RowCount]) {
    count_body(data, w, valid, rows);
}

fn arch() -> pulp::Arch {
    static ARCH: std::sync::OnceLock<pulp::Arch> = std::sync::OnceLock::new();
    *ARCH.get_or_init(pulp::Arch::new)
}

struct PulpTask<'a> {
    nodes: &'a [Node],
    fan: &'a [u32],
    progs: &'a [u32],
    done: &'a [u64],
    out: &'a mut [u64],
    w: usize,
}

impl pulp::WithSimd for PulpTask<'_> {
    type Output = ();

    #[inline(always)]
    fn with_simd<S: pulp::Simd>(self, simd: S) {
        simd.vectorize(
            #[inline(always)]
            || crate::eval::task_body(self.nodes, self.fan, self.progs, self.done, self.out, self.w),
        );
    }
}

struct PulpCount<'a> {
    data: &'a [u64],
    w: usize,
    valid: usize,
    rows: &'a mut [RowCount],
}

impl pulp::WithSimd for PulpCount<'_> {
    type Output = ();

    #[inline(always)]
    fn with_simd<S: pulp::Simd>(self, simd: S) {
        simd.vectorize(
            #[inline(always)]
            || count_body(self.data, self.w, self.valid, self.rows),
        );
    }
}

fn pulp_task(
    nodes: &[Node],
    fan: &[u32],
    progs: &[u32],
    done: &[u64],
    out: &mut [u64],
    w: usize,
) {
    arch().dispatch(PulpTask {
        nodes,
        fan,
        progs,
        done,
        out,
        w,
    });
}

fn pulp_count(data: &[u64], w: usize, valid: usize, rows: &mut [RowCount]) {
    arch().dispatch(PulpCount {
        data,
        w,
        valid,
        rows,
    });
}
