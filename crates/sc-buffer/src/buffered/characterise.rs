//! The characterisation: per layer group, per repeater cell the joint fixed point of the
//! steady slew and the spacing, the tail slope, the last-stage, isolation and drive terms; the
//! gain stage; per drive class the first segment and the short table with `k >= 0` repeaters.
//! Every number is read off [`StageModel::stage_detail`]; nothing here computes a delay.
//!
//! The stages of the characterisation lie on a line: a cell with its output pin at the origin
//! driving sinks at `(x, 0)`. A chain of buffers keeps the edge, so edge `e` of a stage takes
//! the input slew of edge `e`; a call serves both edges when their input slews are equal.
//!
//! Cost, serial and edit-sized (the cells of the buffer list, not the design), in stage calls
//! per group, with `n` cells, at most [`MAX_ROUNDS`] outer rounds and `S = 2 log_1.6(2^31)`
//! (about 90) evaluations of one search: `n * rounds * (S + 2 * 31 + rounds of the steady
//! slew)` for the fixed points, `7 n` for the terms, `n * (S + 2 * 31)` for the first
//! segments and per class at most `rows * (n * 3 * (k + 1) + 6)` for the table, rows at most
//! `STEPS * MAX_SPACINGS + 1`, each call counted twice when the edges' input slews differ.
//! [`Characterised::calls`] reports the count. Measured on the hand libraries of the tests
//! (Elmore line, linear cells): 3502 calls and 3.6 KB of tables for two cells, 10386 calls,
//! 18 KB and about 2 ms for ten. Memory: the chains and the rows, `rows * size_of::<Row>()` per
//! class ([`Characterised::table_bytes`]).

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "the letters of the model (b a cell, c a class, k repeaters, l a length, s a slew); \
              loops over the two edges index several arrays"
)]

use craft_core::digest::StableHasher;
use std::cell::Cell;
use std::hash::{Hash, Hasher};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_steiner::Lut;

use super::{BufKnobs, SlewRule, Variant};
use crate::stage::{BufferCell, NO_DRIVER, StageDetail, StageModel, StageSink};

/// The most outer rounds of the joint fixed point, and the most rounds of the steady slew at
/// one spacing; a cell that needs more is dropped.
pub const MAX_ROUNDS: u32 = 64;
/// Two slews closer than this (ps) count as repeated: far below any table's precision.
pub const STEADY_TOL_PS: f64 = 1e-6;
/// Table rows per spacing of the tail cell.
pub const STEPS: usize = 4;
/// The longest table, in spacings of the tail cell, when it does not meet the line earlier.
pub const MAX_SPACINGS: usize = 16;
/// The longest spacing searched, in database units.
pub const X_MAX: i64 = 1 << 30;
/// The longest spacing a chain may have: `X_MAX / MAX_SPACINGS`, so every table length and
/// first segment stays within `X_MAX`.
pub const X_SPACING_MAX: i64 = X_MAX / 16;
const _: () = assert!(MAX_SPACINGS == 16, "X_SPACING_MAX is X_MAX / MAX_SPACINGS");

/// Why a cell was left out of the characterisation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropWhy {
    /// An edge of its stage has no value (no arc).
    NoArc,
    /// No spacing of at least one database unit meets its transition or capacitance limit.
    Limit,
    /// The joint fixed point did not settle within [`MAX_ROUNDS`] rounds.
    NoSettle,
    /// No bound holds the spacing within [`X_SPACING_MAX`] (a wire without
    /// resistance or capacitance and no limit): its table would need lengths beyond `X_MAX`.
    Unbounded,
}

/// A cell left out, for the note of the caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dropped {
    /// The layer group.
    pub group: u8,
    /// The cell.
    pub cell: LibCellId,
    /// Its name.
    pub name: String,
    /// Why.
    pub why: DropWhy,
}

/// Which spacing bound the chain of a cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bind {
    /// The delay-optimal spacing.
    Delay,
    /// The longest spacing under the transition limit.
    Slew,
    /// The longest spacing under the capacitance limit.
    Cap,
}

/// The chain of one repeater cell in one layer group.
#[derive(Clone, Debug, PartialEq)]
pub struct ChainInfo {
    /// The cell.
    pub cell: LibCellId,
    /// Its index in the buffer list.
    pub idx: usize,
    /// The spacing in database units.
    pub x_dbu: i64,
    /// Which bound set the spacing.
    pub bind: Bind,
    /// The input slew per edge in ps: the steady slew at the spacing, or the limit.
    pub slew_ps: [f64; 2],
    /// The delay of one stage at the spacing over the spacing, ps per database unit.
    pub tau_ps_per_dbu: [f64; 2],
    /// The slope of the last stage in the sink load, ps per fF.
    pub last_ps_per_ff: [f64; 2],
    /// The isolation term of one side branch in ps.
    pub iso_ps: [f64; 2],
    /// The cell delay at no load, ps, of the linear fit in the load.
    pub drive0_ps: [f64; 2],
    /// The slope of the cell delay in the load, ps per fF: the drive strength.
    pub drive_ps_per_ff: [f64; 2],
    /// The output slew at no load, ps, of the linear fit in the load.
    pub dslew0_ps: [f64; 2],
    /// The slope of the output slew in the load, ps per fF.
    pub dslew_ps_per_ff: [f64; 2],
    /// The outer rounds the fixed point took.
    pub rounds: u32,
}

/// The stage of a gain tree.
#[derive(Clone, Debug, PartialEq)]
pub struct GainInfo {
    /// The index in [`Characterised`]'s chains of the group.
    pub chain: usize,
    /// The cell.
    pub cell: LibCellId,
    /// Its input capacitance in fF.
    pub in_cap_ff: f64,
    /// Its area in um^2.
    pub area_um2: f64,
    /// The delay of one level (the cell driving `gain` times its input capacitance) in ps.
    pub stage_ps: [f64; 2],
    /// The output slew of one level in ps.
    pub slew_ps: [f64; 2],
    /// The slope of the level delay in its input slew.
    pub per_slew: [f64; 2],
}

/// One length of a drive class's table.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    /// The index of the repeater cell in the group's chains.
    pub b: usize,
    /// The repeaters.
    pub k: u32,
    /// The first segment in database units (the whole length for `k = 0`).
    pub a: f64,
    /// Every stage meets its limits.
    pub feasible: bool,
    /// The hop's tangent intercept, its slope in the driver slew, the slew at the sink and the
    /// last-stage slope, per edge.
    pub v: Vals,
    /// The same for the `k = 0` path: the unbuffered side of the selection.
    pub k0: Vals,
    /// Whether the `k = 0` path meets its limits.
    pub k0_feasible: bool,
}

/// The values of a hop per edge.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Vals {
    pub delay0: [f64; 2],
    pub per_slew: [f64; 2],
    pub slew: [f64; 2],
    pub last: [f64; 2],
    /// The driver's output slew at the characterisation: the hop there is exact.
    pub drv: [f64; 2],
}

/// The table of one drive class.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Class {
    /// The first-segment length in database units.
    pub x0: i64,
    /// The rows at lengths `i * step`.
    pub rows: Vec<Row>,
}

/// One layer group.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Group {
    /// The settled cells, list order.
    pub chains: Vec<ChainInfo>,
    /// The tail cell: least delay per length, ties area then cell ID.
    pub tail: usize,
    /// The reference sink load of the table, the input capacitance of the tail cell.
    pub c_ref: f64,
    /// The wire capacitance per database unit, from a stage's load.
    pub wire_ff_per_dbu: f64,
    /// The gain stage.
    pub gain: GainInfo,
    /// One per chain, same index.
    pub classes: Vec<Class>,
    /// The table step in database units.
    pub step: f64,
}

/// The characterised model: plain data.
#[derive(Clone, Debug)]
pub struct Characterised {
    pub(super) knobs: BufKnobs,
    pub(super) cells: Vec<BufferCell>,
    pub(super) groups: Vec<Option<Group>>,
    pub(super) lut: Option<&'static Lut>,
    dropped: Vec<Dropped>,
    calls: u64,
    fingerprint: u64,
}

/// A row of a table at a length, for tests and the harness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowInfo {
    /// The repeater cell.
    pub cell: LibCellId,
    /// The repeaters.
    pub k: u32,
    /// The first segment in database units.
    pub first_dbu: f64,
    /// Every stage meets its limits.
    pub feasible: bool,
    /// The hop's tangent intercept in ps per edge, at the reference sink load.
    pub delay0_ps: [f64; 2],
    /// The slope in the driver slew per edge.
    pub per_slew: [f64; 2],
    /// The slew at the sink in ps per edge.
    pub slew_ps: [f64; 2],
    /// The last-stage slope in ps per fF per edge.
    pub last_ps_per_ff: [f64; 2],
    /// The slope in the length in ps per um per edge.
    pub per_um: [f64; 2],
    /// The `k = 0` path's tangent intercept in ps per edge.
    pub k0_delay0_ps: [f64; 2],
    /// The `k = 0` path's slope in the driver slew per edge.
    pub k0_per_slew: [f64; 2],
}

/// A failure inside the characterisation of one cell.
enum Fail {
    Diag(Box<Diagnostic>),
    Drop(DropWhy),
}

impl From<Diagnostic> for Fail {
    fn from(d: Diagnostic) -> Self {
        Fail::Diag(Box::new(d))
    }
}

type R<T> = Result<T, Fail>;

/// One stage on the line, per edge.
#[derive(Clone, Copy, Debug)]
struct Seg {
    cell: [f64; 2],
    wire: [f64; 2],
    slew: [f64; 2],
    out: [f64; 2],
    load: [f64; 2],
    worst: [f64; 2],
}

impl Seg {
    fn total(&self, e: usize) -> f64 {
        self.cell[e] + self.wire[e]
    }

    fn finite(&self) -> bool {
        (0..2).all(|e| {
            [
                self.cell[e],
                self.wire[e],
                self.slew[e],
                self.out[e],
                self.load[e],
            ]
            .iter()
            .all(|v| v.is_finite())
        })
    }
}

/// The stage model and a count of its calls.
struct Probe<'m> {
    m: &'m dyn StageModel,
    calls: Cell<u64>,
}

impl Probe<'_> {
    /// `cell` at the origin driving `sinks` (`(x, cap)`) on the line, edge `e` at input slew
    /// `s[e]`; the path sink is the last. A position outside `0..=X_MAX` is
    /// [`DropWhy::Unbounded`]: the cell whose stage asked for it is left out, never timed at
    /// another length.
    fn seg(&self, cell: LibCellId, sinks: &[(i64, f64)], s: [f64; 2]) -> R<Seg> {
        let mut ss: Vec<StageSink> = Vec::with_capacity(sinks.len());
        for &(x, cap_ff) in sinks {
            if !(0..=X_MAX).contains(&x) {
                return Err(Fail::Drop(DropWhy::Unbounded));
            }
            let x = i32::try_from(x).map_err(|_| Fail::Drop(DropWhy::Unbounded))?;
            ss.push(StageSink {
                at: Point { x, y: 0 },
                cap_ff,
                pin: None,
            });
        }
        let origin = Point { x: 0, y: 0 };
        let one_call = |sl: f64| {
            self.calls.set(self.calls.get() + 1);
            self.m.stage_detail(cell, origin, &ss, sl)
        };
        let d0 = one_call(s[0])?;
        let d1 = if s[0].to_bits() == s[1].to_bits() {
            None
        } else {
            Some(one_call(s[1])?)
        };
        let pick = |e: usize| -> &StageDetail {
            match (&d1, e) {
                (Some(d), 1) => d,
                _ => &d0,
            }
        };
        let mut g = Seg {
            cell: [f64::NAN; 2],
            wire: [f64::NAN; 2],
            slew: [f64::NAN; 2],
            out: [f64::NAN; 2],
            load: [f64::NAN; 2],
            worst: [f64::NAN; 2],
        };
        for e in 0..2 {
            let d = pick(e);
            g.cell[e] = d.delay_ps[e];
            g.out[e] = d.out_slew_ps[e];
            g.load[e] = d.load_ff[e];
            let last = d.sink[e].last();
            g.wire[e] = last.map_or(f64::NAN, |w| w.delay_ps);
            g.slew[e] = last.map_or(f64::NAN, |w| w.slew_ps);
            // The worst slew propagates NaN, unlike `StageDetail::est`.
            let mut w = d.out_slew_ps[e];
            for sw in &d.sink[e] {
                w = if w.is_nan() || sw.slew_ps.is_nan() {
                    f64::NAN
                } else {
                    w.max(sw.slew_ps)
                };
            }
            g.worst[e] = w;
        }
        Ok(g)
    }
}

/// The input slew a stage starts from: the transition limit of the input pin, else of the
/// output pin, else 0 (the rule of `Cx::in_slew`).
fn start_slew(b: &BufferCell) -> f64 {
    if b.in_max_trans.is_finite() {
        b.in_max_trans
    } else if b.out_max_trans.is_finite() {
        b.out_max_trans
    } else {
        0.0
    }
}

/// The step added to an input slew for a slope in the slew: a tenth, at least 1 ps.
fn slew_step(s: f64) -> f64 {
    (0.1 * s).max(1.0)
}

pub(super) fn max2(v: [f64; 2]) -> f64 {
    if v[0].is_nan() || v[1].is_nan() {
        f64::NAN
    } else {
        v[0].max(v[1])
    }
}

/// The `x` in `lo..=hi` with the least `f`, ties the smaller `x`, for a quasiconvex `f`: a
/// section search to five points, then a scan.
fn golden(lo: i64, hi: i64, f: &mut dyn FnMut(i64) -> R<f64>) -> R<i64> {
    let (mut a, mut b) = (lo, hi.max(lo));
    while b - a > 4 {
        let c = a + (b - a) * 382 / 1000;
        let d = b - (c - a);
        if f(c)?.total_cmp(&f(d)?).is_le() {
            b = d;
        } else {
            a = c;
        }
    }
    let mut best = (f64::INFINITY, a);
    for x in a..=b {
        let v = f(x)?;
        if v < best.0 {
            best = (v, x);
        }
    }
    Ok(best.1)
}

/// The largest `x` in `1..=X_MAX` for which `ok` holds, for an `ok` that holds below some
/// length and fails above it; 0 when it fails at 1. Doubling from `start`, then a bisection to
/// one database unit.
fn longest(start: i64, ok: &mut dyn FnMut(i64) -> R<bool>) -> R<i64> {
    if !ok(1)? {
        return Ok(0);
    }
    let mut lo = 1;
    let mut x = start.max(2);
    let hi = loop {
        if x >= X_MAX {
            if ok(X_MAX)? {
                return Ok(X_MAX);
            }
            break X_MAX;
        }
        if ok(x)? {
            lo = x;
            x *= 2;
        } else {
            break x;
        }
    };
    let mut hi = hi;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if ok(mid)? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(lo)
}

/// The least `f` from `start` by doubling, then [`golden`] on the bracket.
fn least(start: i64, f: &mut dyn FnMut(i64) -> R<f64>) -> R<i64> {
    let mut x = start.max(1);
    let mut fx = f(x)?;
    let mut doubled = false;
    while x < X_MAX {
        let y = (2 * x).min(X_MAX);
        let fy = f(y)?;
        if fy < fx {
            (x, fx) = (y, fy);
            doubled = true;
        } else {
            break;
        }
    }
    let lo = if doubled { x / 2 } else { 1 };
    golden(lo, (2 * x).min(X_MAX), f)
}

/// The characterisation of one group in progress.
struct Build<'a, 'm> {
    p: &'a Probe<'m>,
    cells: &'a [BufferCell],
    k: &'a BufKnobs,
}

/// What a chain evaluation gives, per edge.
#[derive(Clone, Copy, Debug)]
struct Ev {
    hop: [f64; 2],
    total: [f64; 2],
    slew: [f64; 2],
    drv_out: [f64; 2],
    feasible: bool,
    a: f64,
}

impl Build<'_, '_> {
    fn um(&self) -> i64 {
        round_i64(self.k.dbu_per_um).max(1)
    }

    fn lim_slew(&self, b: &BufferCell, next_in: f64) -> f64 {
        self.k.share * b.out_max_trans.min(next_in)
    }

    fn lim_cap(&self, b: &BufferCell) -> f64 {
        self.k.share * b.out_max_cap
    }

    fn line(&self, b: &BufferCell, x: i64, cap: f64, s: [f64; 2]) -> R<Seg> {
        let g = self.p.seg(b.cell, &[(x, cap)], s)?;
        if !g.finite() {
            return Err(Fail::Drop(DropWhy::NoArc));
        }
        Ok(g)
    }

    /// The spacing of `b` at input slews `s`: the least of the delay-optimal spacing and the
    /// longest ones under the transition and capacitance limits.
    fn spacing(&self, b: &BufferCell, s: [f64; 2]) -> R<(i64, Bind)> {
        let cin = b.in_cap_ff;
        let xd = least(self.um(), &mut |x| {
            let g = self.line(b, x, cin, s)?;
            #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
            Ok(max2([g.total(0) / x as f64, g.total(1) / x as f64]))
        })?;
        let ls = self.lim_slew(b, b.in_max_trans);
        let xs = if ls.is_finite() {
            longest(self.um(), &mut |x| {
                Ok(max2(self.line(b, x, cin, s)?.worst) <= ls)
            })?
        } else {
            X_MAX
        };
        let lc = self.lim_cap(b);
        let xc = if lc.is_finite() {
            longest(self.um(), &mut |x| {
                Ok(max2(self.line(b, x, cin, s)?.load) <= lc)
            })?
        } else {
            X_MAX
        };
        if xs == 0 || xc == 0 {
            return Err(Fail::Drop(DropWhy::Limit));
        }
        let mut best = (xd, Bind::Delay);
        if xs < best.0 {
            best = (xs, Bind::Slew);
        }
        if xc < best.0 {
            best = (xc, Bind::Cap);
        }
        Ok(best)
    }

    /// The steady slew of `b` at spacing `x` from `s`: the input slew that a stage gives back
    /// at the next input, per edge.
    fn steady(&self, b: &BufferCell, x: i64, mut s: [f64; 2]) -> R<[f64; 2]> {
        for _ in 0..MAX_ROUNDS {
            let t = self.line(b, x, b.in_cap_ff, s)?.slew;
            if (0..2).all(|e| (t[e] - s[e]).abs() <= STEADY_TOL_PS) {
                return Ok(t);
            }
            s = t;
        }
        Err(Fail::Drop(DropWhy::NoSettle))
    }

    /// The joint fixed point of the slew and the spacing of `b`.
    fn fixed(&self, b: &BufferCell) -> R<(i64, Bind, [f64; 2], u32)> {
        let mut s = [start_slew(b); 2];
        let mut x_prev = -1;
        for round in 1..=MAX_ROUNDS {
            let (x, bind) = self.spacing(b, s)?;
            // The table runs to `MAX_SPACINGS` spacings and the first segment to four: both
            // stay within `X_MAX` only for a spacing within `X_MAX / MAX_SPACINGS`.
            if x > X_SPACING_MAX {
                return Err(Fail::Drop(DropWhy::Unbounded));
            }
            if self.k.slew == SlewRule::Limit {
                return Ok((x, bind, s, 1));
            }
            let t = self.steady(b, x, s)?;
            if x == x_prev && (0..2).all(|e| (t[e] - s[e]).abs() <= STEADY_TOL_PS) {
                return Ok((x, bind, t, round));
            }
            s = t;
            x_prev = x;
        }
        Err(Fail::Drop(DropWhy::NoSettle))
    }

    /// The chain of `b`: its fixed point and the tail slope.
    fn chain(&self, idx: usize) -> R<ChainInfo> {
        let b = &self.cells[idx];
        let (x, bind, s, rounds) = self.fixed(b)?;
        let g = self.line(b, x, b.in_cap_ff, s)?;
        #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
        let xf = x as f64;
        Ok(ChainInfo {
            cell: b.cell,
            idx,
            x_dbu: x,
            bind,
            slew_ps: s,
            tau_ps_per_dbu: [g.total(0) / xf, g.total(1) / xf],
            last_ps_per_ff: [0.0; 2],
            iso_ps: [0.0; 2],
            drive0_ps: [0.0; 2],
            drive_ps_per_ff: [0.0; 2],
            dslew0_ps: [0.0; 2],
            dslew_ps_per_ff: [0.0; 2],
            rounds,
        })
    }

    /// The terms of a chain at the reference sink load `c_ref`: the last-stage slope (two sink
    /// loads around `c_ref`), the isolation term (a decoupling input at half the spacing) and
    /// the linear fits of the cell delay and the output slew in the load.
    fn terms(&self, ch: &mut ChainInfo, c_ref: f64) -> R<()> {
        let b = &self.cells[ch.idx];
        let (x, s, cin) = (ch.x_dbu, ch.slew_ps, b.in_cap_ff);
        let hi = self.line(b, x, 1.5 * c_ref, s)?;
        let lo = self.line(b, x, 0.5 * c_ref, s)?;
        let one = self.line(b, x, cin, s)?;
        let two = self.p.seg(b.cell, &[(x / 2, cin), (x, cin)], s)?;
        if !two.finite() {
            return Err(Fail::Drop(DropWhy::NoArc));
        }
        let l1 = self.line(b, 0, c_ref, s)?;
        let l4 = self.line(b, 0, 4.0 * c_ref, s)?;
        for e in 0..2 {
            ch.last_ps_per_ff[e] = (hi.total(e) - lo.total(e)) / c_ref;
            ch.iso_ps[e] = two.total(e) - one.total(e);
            ch.drive_ps_per_ff[e] = (l4.cell[e] - l1.cell[e]) / (3.0 * c_ref);
            ch.drive0_ps[e] = l1.cell[e] - ch.drive_ps_per_ff[e] * c_ref;
            ch.dslew_ps_per_ff[e] = (l4.out[e] - l1.out[e]) / (3.0 * c_ref);
            ch.dslew0_ps[e] = l1.out[e] - ch.dslew_ps_per_ff[e] * c_ref;
        }
        Ok(())
    }

    /// The gain stage: the chain cell with the least delay driving `gain` times its input
    /// capacitance at no wire, ties area then cell ID.
    fn gain(&self, chains: &[ChainInfo]) -> R<GainInfo> {
        let mut best: Option<(f64, usize, Seg)> = None;
        for (i, ch) in chains.iter().enumerate() {
            let b = &self.cells[ch.idx];
            let g = self.line(b, 0, self.k.gain * b.in_cap_ff, ch.slew_ps)?;
            let d = max2(g.cell);
            let better = match &best {
                None => true,
                Some((bd, bi, _)) => {
                    let o = &self.cells[chains[*bi].idx];
                    d.total_cmp(bd)
                        .then(b.area_um2.total_cmp(&o.area_um2))
                        .then(b.cell.raw().cmp(&o.cell.raw()))
                        .is_lt()
                }
            };
            if better {
                best = Some((d, i, g));
            }
        }
        let Some((_, i, g)) = best else {
            return Err(Fail::Drop(DropWhy::NoArc));
        };
        let ch = &chains[i];
        let b = &self.cells[ch.idx];
        let s2 = [
            ch.slew_ps[0] + slew_step(ch.slew_ps[0]),
            ch.slew_ps[1] + slew_step(ch.slew_ps[1]),
        ];
        let g2 = self.line(b, 0, self.k.gain * b.in_cap_ff, s2)?;
        Ok(GainInfo {
            chain: i,
            cell: b.cell,
            in_cap_ff: b.in_cap_ff,
            area_um2: b.area_um2,
            stage_ps: g.cell,
            slew_ps: g.out,
            per_slew: [
                (g2.cell[0] - g.cell[0]) / (s2[0] - ch.slew_ps[0]),
                (g2.cell[1] - g.cell[1]) / (s2[1] - ch.slew_ps[1]),
            ],
        })
    }

    /// A chain of `k` repeaters `b` over `l` from the driver of class `c` at input slew `s`
    /// into a sink of `sink_cap`: the driver drives the first segment `min(x0, l / (k + 1))`,
    /// the repeaters split the rest evenly, repeater `j` driving segment `j + 1`. The hop is
    /// the first segment's wire and the repeater stages, never the driver's own stage.
    #[allow(
        clippy::too_many_arguments,
        clippy::cast_precision_loss,
        reason = "one chain's parameters; lengths are at most 2^31"
    )]
    fn eval(
        &self,
        chains: &[ChainInfo],
        cls: (usize, i64),
        b: usize,
        l: i64,
        k: u32,
        s: [f64; 2],
        sink_cap: f64,
    ) -> R<Ev> {
        let (c, x0) = cls;
        let dc = &self.cells[chains[c].idx];
        let bc = &self.cells[chains[b].idx];
        let next_in = bc.in_max_trans;
        if k == 0 {
            let g = self.line(dc, l, sink_cap, s)?;
            let feasible = (0..2)
                .all(|e| g.worst[e] <= self.lim_slew(dc, next_in) && g.load[e] <= self.lim_cap(dc));
            return Ok(Ev {
                hop: g.wire,
                total: [g.total(0), g.total(1)],
                slew: g.slew,
                drv_out: g.out,
                feasible,
                a: l as f64,
            });
        }
        let kf = f64::from(k);
        let a = round_i64((x0 as f64).min(l as f64 / (kf + 1.0)));
        let g0 = self.line(dc, a, bc.in_cap_ff, s)?;
        let mut feasible = (0..2).all(|e| {
            g0.worst[e] <= self.lim_slew(dc, bc.in_max_trans) && g0.load[e] <= self.lim_cap(dc)
        });
        let mut hop = g0.wire;
        let mut t = g0.slew;
        let mut prev = a;
        for j in 1..=k {
            let pj = if j == k {
                l
            } else {
                a + round_i64(f64::from(j) * (l - a) as f64 / kf)
            };
            let cap = if j == k { sink_cap } else { bc.in_cap_ff };
            let g = self.line(bc, pj - prev, cap, t)?;
            for e in 0..2 {
                hop[e] += g.total(e);
                feasible &= g.worst[e] <= self.lim_slew(bc, bc.in_max_trans)
                    && g.load[e] <= self.lim_cap(bc);
            }
            t = g.slew;
            prev = pj;
        }
        Ok(Ev {
            hop,
            total: [g0.cell[0] + hop[0], g0.cell[1] + hop[1]],
            slew: t,
            drv_out: g0.out,
            feasible,
            a: a as f64,
        })
    }

    /// The first segment of class `c` before the tail cell `t`: the length that minimises the
    /// driver stage plus the hop with the rest at the tail slope, within the limits of `c` and
    /// at most four spacings of `t`.
    fn first_segment(&self, chains: &[ChainInfo], c: usize, t: usize) -> R<i64> {
        let dc = &self.cells[chains[c].idx];
        let tc = &self.cells[chains[t].idx];
        let (s, tau, c_ref) = (chains[c].slew_ps, chains[t].tau_ps_per_dbu, tc.in_cap_ff);
        let ls = self.lim_slew(dc, tc.in_max_trans);
        let lc = self.lim_cap(dc);
        let mut hi = 4 * chains[t].x_dbu;
        if ls.is_finite() {
            hi = hi.min(longest(self.um(), &mut |x| {
                Ok(max2(self.line(dc, x, c_ref, s)?.worst) <= ls)
            })?);
        }
        if lc.is_finite() {
            hi = hi.min(longest(self.um(), &mut |x| {
                Ok(max2(self.line(dc, x, c_ref, s)?.load) <= lc)
            })?);
        }
        if hi < 1 {
            return Ok(0);
        }
        golden(1, hi, &mut |x| {
            let g = self.line(dc, x, c_ref, s)?;
            #[allow(clippy::cast_precision_loss, reason = "x is at most 2^31")]
            let xf = x as f64;
            Ok(max2([g.total(0) - tau[0] * xf, g.total(1) - tau[1] * xf]))
        })
    }

    /// The table of class `c`.
    #[allow(
        clippy::cast_precision_loss,
        reason = "row indices and lengths are small"
    )]
    fn table(&self, chains: &[ChainInfo], t: usize, c: usize, x0: i64, step: f64) -> R<Class> {
        let c_ref = self.cells[chains[t].idx].in_cap_ff;
        let s = chains[c].slew_ps;
        let s2 = [s[0] + slew_step(s[0]), s[1] + slew_step(s[1])];
        let tau = chains[t].tau_ps_per_dbu;
        let cls = (c, x0);
        let mut rows: Vec<Row> = Vec::new();
        let mut hops: Vec<[f64; 2]> = Vec::new();
        let mut lens: Vec<i64> = Vec::new();
        for i in 0..=STEPS * MAX_SPACINGS {
            let l = round_i64(i as f64 * step);
            let k0 = self.eval(chains, cls, t, l, 0, s, c_ref)?;
            let mut best: (Ev, usize, u32) = (k0, t, 0);
            for (b, ch) in chains.iter().enumerate() {
                if l == 0 {
                    break;
                }
                let r = round_i64(l as f64 / ch.x_dbu as f64);
                let lo = (r - 1).max(1);
                let hi = (r + 1).max(1);
                for k in lo..=hi {
                    let k = u32::try_from(k).unwrap_or(u32::MAX);
                    let ev = self.eval(chains, cls, b, l, k, s, c_ref)?;
                    if self.better(chains, (&ev, b, k), (&best.0, best.1, best.2)) {
                        best = (ev, b, k);
                    }
                }
            }
            let (ev, b, k) = best;
            let ev2 = self.eval(chains, cls, b, l, k, s2, c_ref)?;
            let k02 = self.eval(chains, cls, t, l, 0, s2, c_ref)?;
            let k0hi = self.eval(chains, cls, t, l, 0, s, 1.5 * c_ref)?;
            let k0lo = self.eval(chains, cls, t, l, 0, s, 0.5 * c_ref)?;
            let mut v = Vals::default();
            let mut w = Vals::default();
            for e in 0..2 {
                let ds = ev2.drv_out[e] - ev.drv_out[e];
                v.per_slew[e] = if ds == 0.0 {
                    0.0
                } else {
                    (ev2.hop[e] - ev.hop[e]) / ds
                };
                v.delay0[e] = ev.hop[e] - v.per_slew[e] * ev.drv_out[e];
                v.slew[e] = ev.slew[e];
                v.drv[e] = ev.drv_out[e];
                let ds0 = k02.drv_out[e] - k0.drv_out[e];
                w.per_slew[e] = if ds0 == 0.0 {
                    0.0
                } else {
                    (k02.hop[e] - k0.hop[e]) / ds0
                };
                w.delay0[e] = k0.hop[e] - w.per_slew[e] * k0.drv_out[e];
                w.slew[e] = k0.slew[e];
                w.drv[e] = k0.drv_out[e];
                w.last[e] = (k0hi.hop[e] - k0lo.hop[e]) / c_ref;
                v.last[e] = if k == 0 {
                    w.last[e]
                } else {
                    chains[b].last_ps_per_ff[e]
                };
            }
            rows.push(Row {
                b,
                k,
                a: ev.a,
                feasible: ev.feasible,
                v,
                k0: w,
                k0_feasible: k0.feasible,
            });
            hops.push(ev.hop);
            lens.push(l);
            // The table meets the line: its row is a chain of the tail cell and over the last
            // spacing the hop grew by the tail slope within one step's delay, on both edges.
            if i >= 2 * STEPS && b == t && k > 0 {
                let j = i - STEPS;
                let dl = (lens[i] - lens[j]) as f64;
                let met = (0..2)
                    .all(|e| ((hops[i][e] - hops[j][e]) - tau[e] * dl).abs() <= tau[e] * step);
                if met {
                    break;
                }
            }
        }
        Ok(Class { x0, rows })
    }

    /// Whether `a` beats `b`: feasible first, then the larger edge of driver stage plus hop,
    /// then the buffer area, then the cell ID and the count.
    fn better(&self, chains: &[ChainInfo], a: (&Ev, usize, u32), b: (&Ev, usize, u32)) -> bool {
        let area = |(_, i, k): (&Ev, usize, u32)| f64::from(k) * self.cells[chains[i].idx].area_um2;
        let id = |(_, i, k): (&Ev, usize, u32)| (self.cells[chains[i].idx].cell.raw(), k);
        b.0.feasible
            .cmp(&a.0.feasible)
            .then(max2(a.0.total).total_cmp(&max2(b.0.total)))
            .then(area(a).total_cmp(&area(b)))
            .then(id(a).cmp(&id(b)))
            .is_lt()
    }

    /// The whole group, `None` when no cell settles.
    fn group(&self, gi: u8, dropped: &mut Vec<Dropped>) -> Result<Option<Group>, Diagnostic> {
        let mut chains: Vec<ChainInfo> = Vec::new();
        for idx in 0..self.cells.len() {
            match self.chain(idx) {
                Ok(ch) => chains.push(ch),
                Err(Fail::Diag(d)) => return Err(*d),
                Err(Fail::Drop(why)) => dropped.push(Dropped {
                    group: gi,
                    cell: self.cells[idx].cell,
                    name: self.cells[idx].name.clone(),
                    why,
                }),
            }
        }
        // The terms need the reference load, which needs the tail; a cell dropped by its terms
        // (no arc) leaves the group, and the tail is chosen again.
        loop {
            let Some(t) = self.tail(&chains) else {
                return Ok(None);
            };
            let c_ref = self.cells[chains[t].idx].in_cap_ff;
            let mut out = Vec::with_capacity(chains.len());
            let mut lost = false;
            for mut ch in chains.clone() {
                match self.terms(&mut ch, c_ref) {
                    Ok(()) => out.push(ch),
                    Err(Fail::Diag(d)) => return Err(*d),
                    Err(Fail::Drop(why)) => {
                        lost = true;
                        dropped.push(Dropped {
                            group: gi,
                            cell: ch.cell,
                            name: self.cells[ch.idx].name.clone(),
                            why,
                        });
                    }
                }
            }
            chains = out;
            if lost {
                continue;
            }
            let names: Vec<(LibCellId, String)> = chains
                .iter()
                .map(|c| (c.cell, self.cells[c.idx].name.clone()))
                .collect();
            return match self.finish(chains, t) {
                Ok(g) => Ok(g),
                Err(Fail::Diag(d)) => Err(*d),
                // A stage of the table without an arc: the group cannot be built.
                Err(Fail::Drop(why)) => {
                    dropped.extend(names.into_iter().map(|(cell, name)| Dropped {
                        group: gi,
                        cell,
                        name,
                        why,
                    }));
                    Ok(None)
                }
            };
        }
    }

    fn finish(&self, chains: Vec<ChainInfo>, t: usize) -> R<Option<Group>> {
        let tc = &self.cells[chains[t].idx];
        let c_ref = tc.in_cap_ff;
        let xt = chains[t].x_dbu;
        let g = self.line(tc, xt, c_ref, chains[t].slew_ps)?;
        #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
        let wire_ff_per_dbu = ((max2(g.load) - c_ref) / xt as f64).max(0.0);
        let gain = self.gain(&chains)?;
        #[allow(clippy::cast_precision_loss, reason = "x is at most 2^30")]
        let step = (xt as f64 / STEPS as f64).max(1.0);
        let mut classes = Vec::with_capacity(chains.len());
        for c in 0..chains.len() {
            let x0 = self.first_segment(&chains, c, t)?;
            classes.push(self.table(&chains, t, c, x0, step)?);
        }
        Ok(Some(Group {
            chains,
            tail: t,
            c_ref,
            wire_ff_per_dbu,
            gain,
            classes,
            step,
        }))
    }

    /// The tail cell: least delay per length (larger edge), ties area then cell ID.
    fn tail(&self, chains: &[ChainInfo]) -> Option<usize> {
        (0..chains.len()).min_by(|&a, &b| {
            let (ca, cb) = (&self.cells[chains[a].idx], &self.cells[chains[b].idx]);
            max2(chains[a].tau_ps_per_dbu)
                .total_cmp(&max2(chains[b].tau_ps_per_dbu))
                .then(ca.area_um2.total_cmp(&cb.area_um2))
                .then(ca.cell.raw().cmp(&cb.cell.raw()))
        })
    }
}

/// `x` rounded to the nearest integer, clamped to `0..=2^31`.
#[allow(
    clippy::cast_possible_truncation,
    reason = "clamped to the range of the result first"
)]
pub(super) fn round_i64(x: f64) -> i64 {
    if x.is_nan() {
        return 0;
    }
    x.round().clamp(0.0, 2_147_483_648.0) as i64
}

fn hash_f(h: &mut StableHasher, v: &[f64]) {
    for x in v {
        x.to_bits().hash(h);
    }
}

impl Characterised {
    /// Characterises the repeater cells `cells` (the list the stage `buffer` builds with, its limits
    /// resolved) on each layer group's stage model `groups` (index = group; today one, the
    /// signal unit RC). A cell that does not settle, has no arc or meets no limit is left out
    /// ([`Characterised::dropped`]); a group with no cell left is never selected.
    ///
    /// # Errors
    /// What a stage model reports; the FLUTE tables when the variant is the cluster tree.
    pub fn build(
        groups: &[&dyn StageModel],
        cells: &[BufferCell],
        knobs: &BufKnobs,
    ) -> Result<Characterised, Diagnostic> {
        let lut = if knobs.variant == Variant::ClusterTree {
            Some(Lut::load()?)
        } else {
            None
        };
        let mut dropped = Vec::new();
        let mut out = Vec::with_capacity(groups.len());
        let mut n_calls = 0;
        for (gi, m) in groups.iter().enumerate() {
            let p = Probe {
                m: *m,
                calls: Cell::new(0),
            };
            let b = Build {
                p: &p,
                cells,
                k: knobs,
            };
            let gi = u8::try_from(gi).unwrap_or(u8::MAX);
            out.push(b.group(gi, &mut dropped)?);
            n_calls += p.calls.get();
        }
        let mut c = Characterised {
            knobs: *knobs,
            cells: cells.to_vec(),
            groups: out,
            lut,
            dropped,
            calls: n_calls,
            fingerprint: 0,
        };
        c.fingerprint = c.hash();
        Ok(c)
    }

    /// The cells left out.
    #[must_use]
    pub fn dropped(&self) -> &[Dropped] {
        &self.dropped
    }

    /// The stage model calls the characterisation made.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls
    }

    /// The bytes of the tables (chains and rows).
    #[must_use]
    pub fn table_bytes(&self) -> usize {
        self.groups
            .iter()
            .flatten()
            .map(|g| {
                g.chains.len() * std::mem::size_of::<ChainInfo>()
                    + g.classes
                        .iter()
                        .map(|c| c.rows.len() * std::mem::size_of::<Row>())
                        .sum::<usize>()
            })
            .sum()
    }

    pub(super) fn group(&self, g: u8) -> Option<&Group> {
        self.groups.get(usize::from(g)).and_then(Option::as_ref)
    }

    /// The chain of `cell` in group `g`.
    #[must_use]
    pub fn chain(&self, g: u8, cell: LibCellId) -> Option<&ChainInfo> {
        self.group(g)?.chains.iter().find(|c| c.cell == cell)
    }

    /// The tail cell of group `g`.
    #[must_use]
    pub fn tail(&self, g: u8) -> Option<LibCellId> {
        let gr = self.group(g)?;
        Some(gr.chains[gr.tail].cell)
    }

    /// The gain stage of group `g`.
    #[must_use]
    pub fn gain(&self, g: u8) -> Option<&GainInfo> {
        Some(&self.group(g)?.gain)
    }

    /// The wire capacitance per database unit of group `g`.
    #[must_use]
    pub fn wire_ff_per_dbu(&self, g: u8) -> Option<f64> {
        Some(self.group(g)?.wire_ff_per_dbu)
    }

    /// The table step of group `g` in database units.
    #[must_use]
    pub fn step_dbu(&self, g: u8) -> Option<f64> {
        Some(self.group(g)?.step)
    }

    /// The table rows of class `class` in group `g`.
    #[must_use]
    pub fn rows(&self, g: u8, class: u8) -> Option<usize> {
        Some(self.group(g)?.classes.get(usize::from(class))?.rows.len())
    }

    /// The reference sink load of group `g`'s tables in fF.
    #[must_use]
    pub fn c_ref(&self, g: u8) -> Option<f64> {
        Some(self.group(g)?.c_ref)
    }

    /// The drive class that a cell of the buffer list stands for.
    #[must_use]
    pub fn class_of(&self, g: u8, cell: LibCellId) -> Option<u8> {
        let i = self.group(g)?.chains.iter().position(|c| c.cell == cell)?;
        u8::try_from(i).ok()
    }

    /// The first-segment length of class `class` in group `g`, database units.
    #[must_use]
    pub fn first_segment(&self, g: u8, class: u8) -> Option<i64> {
        Some(self.group(g)?.classes.get(usize::from(class))?.x0)
    }

    /// The drive class nearest a delay slope in the load of `slope_ps_per_ff`: the class whose
    /// slope (larger edge) is nearest in ratio, ties the lower class. Only the first 256 cells
    /// of the list are classes.
    #[must_use]
    pub fn drive_class(&self, g: u8, slope_ps_per_ff: f64) -> Option<u8> {
        if !(slope_ps_per_ff.is_finite() && slope_ps_per_ff > 0.0) {
            return None;
        }
        let gr = self.group(g)?;
        let mut best: Option<(f64, usize)> = None;
        for (i, ch) in gr.chains.iter().enumerate().take(256) {
            let r = max2(ch.drive_ps_per_ff);
            if !(r.is_finite() && r > 0.0) {
                continue;
            }
            let d = (slope_ps_per_ff / r).ln().abs();
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, i));
            }
        }
        best.and_then(|(_, i)| u8::try_from(i).ok())
    }

    /// The drive class of the driver `cell` with output pin `out_pin` at `at`: its delay slope
    /// in the load between the reference load and four times it (no wire), the larger edge,
    /// then [`Characterised::drive_class`].
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn drive_class_of(
        &self,
        m: &dyn StageModel,
        g: u8,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
    ) -> Result<Option<u8>, Diagnostic> {
        let Some(c_ref) = self.c_ref(g) else {
            return Ok(None);
        };
        let one = m.driver_stage_detail(
            cell,
            out_pin,
            NO_DRIVER,
            at,
            &[StageSink {
                at,
                cap_ff: c_ref,
                pin: None,
            }],
        )?;
        let four = m.driver_stage_detail(
            cell,
            out_pin,
            NO_DRIVER,
            at,
            &[StageSink {
                at,
                cap_ff: 4.0 * c_ref,
                pin: None,
            }],
        )?;
        let mut slope = f64::NAN;
        for e in 0..2 {
            let s = (four.delay_ps[e] - one.delay_ps[e]) / (3.0 * c_ref);
            if s.is_finite() {
                slope = if slope.is_nan() { s } else { slope.max(s) };
            }
        }
        Ok(self.drive_class(g, slope))
    }

    /// The table row of class `class` in group `g` at `length_dbu`, interpolated as a net
    /// reads it.
    #[must_use]
    pub fn row(&self, g: u8, class: u8, length_dbu: f64) -> Option<RowInfo> {
        let gr = self.group(g)?;
        let cl = gr.classes.get(usize::from(class))?;
        let l = self.look(gr, cl, length_dbu);
        Some(RowInfo {
            cell: gr.chains[l.b].cell,
            k: l.k,
            first_dbu: l.a,
            feasible: l.feasible,
            delay0_ps: l.v.delay0,
            per_slew: l.v.per_slew,
            slew_ps: l.v.slew,
            last_ps_per_ff: l.v.last,
            per_um: l.per_um,
            k0_delay0_ps: l.k0.delay0,
            k0_per_slew: l.k0.per_slew,
        })
    }

    fn hash(&self) -> u64 {
        let mut h = StableHasher::new();
        "sc-buffer.buffered.characterised".hash(&mut h);
        let k = &self.knobs;
        // The tree parameters are those of the wire estimate (`wire::steiner_knobs` of the
        // timer), so `timing.estimate_tree` is in the key through them: the minimum-length
        // tree has a degree above every net and the weight 0, the shallow one the two
        // Prim-Dijkstra knobs.
        hash_f(&mut h, &[k.share, k.gain, k.dbu_per_um, k.steiner.pd_alpha]);
        (
            k.variant as u8,
            k.branch as u8,
            k.slew as u8,
            k.depth as u8,
            k.curve_terms,
            k.steiner.pd_degree,
            k.steiner.accuracy,
        )
            .hash(&mut h);
        for c in &self.cells {
            (
                c.cell.raw(),
                c.in_off.x,
                c.in_off.y,
                c.out_off.x,
                c.out_off.y,
            )
                .hash(&mut h);
            hash_f(
                &mut h,
                &[
                    c.area_um2,
                    c.in_cap_ff,
                    c.in_fanout,
                    c.in_max_trans,
                    c.out_max_cap,
                    c.out_max_fanout,
                    c.out_max_trans,
                ],
            );
        }
        for g in &self.groups {
            let Some(g) = g else {
                0_u8.hash(&mut h);
                continue;
            };
            1_u8.hash(&mut h);
            (g.tail, g.chains.len()).hash(&mut h);
            hash_f(&mut h, &[g.c_ref, g.wire_ff_per_dbu, g.step]);
            for c in &g.chains {
                (c.cell.raw(), c.x_dbu, c.bind as u8).hash(&mut h);
                for v in [
                    c.slew_ps,
                    c.tau_ps_per_dbu,
                    c.last_ps_per_ff,
                    c.iso_ps,
                    c.drive0_ps,
                    c.drive_ps_per_ff,
                    c.dslew0_ps,
                    c.dslew_ps_per_ff,
                ] {
                    hash_f(&mut h, &v);
                }
            }
            let gn = &g.gain;
            (gn.chain, gn.cell.raw()).hash(&mut h);
            hash_f(&mut h, &[gn.in_cap_ff, gn.area_um2]);
            for v in [gn.stage_ps, gn.slew_ps, gn.per_slew] {
                hash_f(&mut h, &v);
            }
            for cl in &g.classes {
                (cl.x0, cl.rows.len()).hash(&mut h);
                for r in &cl.rows {
                    (r.b, r.k, r.feasible, r.k0_feasible).hash(&mut h);
                    hash_f(&mut h, &[r.a]);
                    for v in [r.v, r.k0] {
                        for a in [v.delay0, v.per_slew, v.slew, v.last, v.drv] {
                            hash_f(&mut h, &a);
                        }
                    }
                }
            }
        }
        h.finish()
    }

    pub(super) fn fp(&self) -> u64 {
        self.fingerprint
    }
}
