//! Weighted-average (WA) wirelength and its gradient.
//!
//! The WA model smooths the half-perimeter wirelength of a net per axis. For the pin
//! coordinates `x_i` of a net and a smoothing parameter `gamma`, the weighted average of the
//! coordinates with weights `exp(x_i / gamma)` approximates the maximum and the one with
//! weights `exp(-x_i / gamma)` approximates the minimum (WA11 section 4.1.2, Eqs. 5 to 7, p. 666; WA13 section IV-A-2, Eqs. 5 to 7, p. 500).
//! The wirelength of a net is the difference, summed over the two axes (WA13 Eq. 8, p. 501;
//! ePlace15 section 2.3, Eq. 6, writes the horizontal term):
//!
//! `W_e = sum_i x_i exp(x_i/g) / sum_i exp(x_i/g) - sum_i x_i exp(-x_i/g) / sum_i exp(-x_i/g)`
//!
//! plus the same for `y`. `0 <= HPWL - W_e`, and the gap per axis is at most a constant times
//! `gamma` that depends on the pin count (WA13 Theorem 1, p. 501, with `x = (x_max - x_min) /
//! gamma`; the constants 0.46, 0.60, 0.81 and 1.16 for 2, 3, 5 and 10 pins are on p. 502). The
//! function is continuously differentiable and smooth (WA13 p. 501). It is not convex beyond a
//! pin distance of about `2.4 gamma`, although WA11 Lemma 1 (p. 666) claims it: for two pins
//! `d` apart the second derivative is `sech^2(r) (1 - r tanh r) / gamma` with `r = d / (2
//! gamma)`, which is negative for large `r`.
//!
//! # Numerically safe form
//!
//! `exp(x/gamma)` overflows for large `x` or small `gamma`. WA13 (section IV-A-3, Eq. 13,
//! p. 502) subtracts the net maximum from the exponent of the maximum term; DP19 section 3.1
//! (the transform before its Eq. 4) does both, the minimum from the exponent of the minimum
//! term too. The ratios do not change. With `u_i = (x_i - x_max) / g`,
//! `a_i = exp(u_i)`, `v_i = (x_min - x_i) / g`, `b_i = exp(v_i)`, `A = sum a_i`, `B = sum b_i`,
//! `mA = sum u_i a_i / A` and `mB = sum v_i b_i / B` the model is
//!
//! `W = (x_max - x_min) + g (mA + mB)`
//!
//! and the partial derivative (the algebra of DP19 Eq. 4 in this shifted form) is
//!
//! `dW/dx_i = a_i / A (1 + u_i - mA) - b_i / B (1 + v_i - mB)`.
//!
//! The largest `a_i` and `b_i` are 1, so `A >= 1` and `B >= 1` and no division is by zero. A
//! term with `a_i = 0` (an underflow) is dropped, so `u_i = -inf` cannot make `0 * inf`.
//!
//! # Parallelism and bits
//!
//! Net terms run in parallel by chunks of `grain` nets; each net writes its value and one
//! partial per pin into slices that only its chunk owns. The partials are then gathered per
//! object in `obj_pins` order and the total is summed in net order, so the bits depend on
//! neither the thread count nor `grain`. `exp` is `libm::exp`.
//!
//! No code of another placer was read for this module.

use craft_api::diag::Diagnostic;
use craft_kernel::for_chunks_mut;

use crate::codes::{BAD_GAMMA, NON_FINITE_POS, NON_FINITE_WL};
use crate::model::{PinRef, PlaceModel};

/// The slices that one chunk of nets owns: its net values and its pin partials.
struct Chunk<'a> {
    /// The index of the first net.
    start: usize,
    /// One value per net (NaN when the net is not finite).
    vals: &'a mut [f64],
    /// One partial per pin, in the order of `PlaceModel::nets`.
    parts: &'a mut [[f64; 2]],
}

/// Scratch of one task, reused across its nets.
#[derive(Default)]
struct Scratch {
    coord: Vec<f64>,
    a: Vec<f64>,
    b: Vec<f64>,
    grad: Vec<f64>,
}

/// The WA term of one axis over `s.coord`: its value, with the derivative per pin in `s.grad`.
/// The coordinates are finite.
#[allow(
    clippy::many_single_char_names,
    reason = "the symbols of the module docs"
)]
fn axis(s: &mut Scratch, gamma: f64) -> f64 {
    let (mut hi, mut lo) = (f64::NEG_INFINITY, f64::INFINITY);
    for &c in &s.coord {
        if c > hi {
            hi = c;
        }
        if c < lo {
            lo = c;
        }
    }
    s.a.clear();
    s.b.clear();
    let (mut sa, mut sb, mut sua, mut svb) = (0.0, 0.0, 0.0, 0.0);
    for &c in &s.coord {
        let u = (c - hi) / gamma;
        let v = (lo - c) / gamma;
        let (a, b) = (libm::exp(u), libm::exp(v));
        sa += a;
        sb += b;
        if a > 0.0 {
            sua += u * a;
        }
        if b > 0.0 {
            svb += v * b;
        }
        s.a.push(a);
        s.b.push(b);
    }
    let (ma, mb) = (sua / sa, svb / sb);
    s.grad.clear();
    for ((&c, &a), &b) in s.coord.iter().zip(&s.a).zip(&s.b) {
        let mut g = 0.0;
        if a > 0.0 {
            g += a / sa * (1.0 + (c - hi) / gamma - ma);
        }
        if b > 0.0 {
            g -= b / sb * (1.0 + (lo - c) / gamma - mb);
        }
        s.grad.push(g);
    }
    (hi - lo) + gamma * (ma + mb)
}

/// The weighted-average wirelength of the placement `(x, y)`, with its gradient.
///
/// `x` and `y` are the lower-left corners of the objects, one entry per object of `m`; a pin
/// sits at the corner plus its offset in the orientation of the snapshot (`m.objs.orient`),
/// the convention of [`crate::hpwl_f64`]. `gamma` is the smoothing parameter in DBU. `weights`,
/// when given, has one entry per net (a dead net included) and multiplies the value and the
/// gradient of the net. `grad` has at least one entry per object; the first entries are overwritten with the partial
/// derivatives of the total with respect to `x` and `y` of each object, and any entries after
/// them (fillers) are set to zero. A net with fewer than
/// two pins contributes 0. `grain` is the number of nets per task; the result does not depend
/// on it.
///
/// The model is WA11 Eqs. 5 to 7 and WA13 Eq. 8 (ePlace15 Eq. 6), in the form that subtracts the
/// net maximum and minimum before `exp` (DP19 section 3.1; WA13 Eq. 13 for the maximum). See the module docs.
///
/// Returns the total, summed in net order.
///
/// # Errors
/// `PLC0202` when `gamma` is not positive and finite. `PLC0203` when a position of any object
/// is not finite, whether or not its nets are live (the message names the lowest such object).
/// `PLC0201` when the value or a partial of a net is not finite (a weight that is not finite, or
/// a sum that overflows); the message names the lowest such net.
///
/// # Panics
/// Panics when `x`, `y` or `grad` has fewer entries than the model has objects, or `weights`
/// has fewer entries than the model has nets.
pub fn wa(
    m: &PlaceModel,
    x: &[f64],
    y: &[f64],
    gamma: f64,
    weights: Option<&[f64]>,
    grad: &mut [[f64; 2]],
    grain: usize,
) -> Result<f64, Diagnostic> {
    wa_indexed(m, &PinIndex::new(m), [x, y], gamma, weights, grad, grain)
}

/// Where each pin slot of a model sits in its net table. It depends on the model only, so a
/// loop that calls [`wa_indexed`] on one model builds it once. It also holds the pin offsets,
/// which read the orientations of the model as they are when it is built.
pub(crate) struct PinIndex {
    /// For each pin slot, its place in `PlaceModel::nets`, or `NONE` for a pin on no net.
    at: Vec<u32>,
    /// For each place in `PlaceModel::nets`, the offset of the pin from the lower-left corner of
    /// its object in the orientation of the model, in database units.
    off: Vec<[f64; 2]>,
}

/// A pin slot on no net.
const NONE: u32 = u32::MAX;

impl PinIndex {
    /// The index of `m`. A place beyond `u32` (the slots are `u32` too, so the model has failed before) reads as no net.
    #[must_use]
    pub(crate) fn new(m: &PlaceModel) -> PinIndex {
        let mut at = vec![NONE; m.pin_c2.len()];
        for (k, p) in m.nets.items.iter().enumerate() {
            at[p.slot as usize] = u32::try_from(k).unwrap_or(NONE);
        }
        let off = m
            .nets
            .items
            .iter()
            .map(|p| {
                let (obj, slot) = (p.obj as usize, p.slot as usize);
                let o = m.pin_off2(obj, slot, m.objs.orient[obj]);
                #[allow(clippy::cast_precision_loss, reason = "an offset far below 2^52")]
                [o[0] as f64 / 2.0, o[1] as f64 / 2.0]
            })
            .collect();
        PinIndex { at, off }
    }
}

/// [`wa`] with the pin index of `m` given, for a caller that evaluates one model many times.
/// `index` must be the [`PinIndex`] of `m` as it is now.
///
/// # Errors
/// As [`wa`].
///
/// # Panics
/// As [`wa`].
pub(crate) fn wa_indexed(
    m: &PlaceModel,
    index: &PinIndex,
    [x, y]: [&[f64]; 2],
    gamma: f64,
    weights: Option<&[f64]>,
    grad: &mut [[f64; 2]],
    grain: usize,
) -> Result<f64, Diagnostic> {
    let count = m.objs.len();
    assert!(
        x.len() >= count && y.len() >= count && grad.len() >= count,
        "one position and one gradient entry per object"
    );
    let nets = m.net_count();
    assert!(
        weights.is_none_or(|w| w.len() >= nets),
        "one weight per net"
    );
    if !(gamma.is_finite() && gamma > 0.0) {
        return Err(Diagnostic::new(
            BAD_GAMMA,
            format!("the smoothing parameter {gamma} is not positive and finite"),
        ));
    }
    if let Some(i) = (0..count).find(|&i| !(x[i].is_finite() && y[i].is_finite())) {
        return Err(Diagnostic::new(
            NON_FINITE_POS,
            format!(
                "the position of object {} (index {i}) is not finite: ({}, {})",
                m.objs.name[i], x[i], y[i]
            ),
        ));
    }
    let grain = grain.max(1);
    let mut vals = vec![0.0_f64; nets];
    let mut parts = vec![[0.0_f64; 2]; m.nets.items.len()];

    // Cut the outputs by nets: the cut depends on `grain` only.
    let mut chunks: Vec<Chunk> = Vec::with_capacity(nets.div_ceil(grain));
    {
        let (mut v_rest, mut p_rest) = (vals.as_mut_slice(), parts.as_mut_slice());
        let mut start = 0;
        while start < nets {
            let end = (start + grain).min(nets);
            let pins = (m.nets.offsets[end] - m.nets.offsets[start]) as usize;
            let (vs, v_next) = v_rest.split_at_mut(end - start);
            let (ps, p_next) = p_rest.split_at_mut(pins);
            chunks.push(Chunk {
                start,
                vals: vs,
                parts: ps,
            });
            (v_rest, p_rest) = (v_next, p_next);
            start = end;
        }
    }
    for_chunks_mut(&mut chunks, 1, |_, one| {
        let Some(chunk) = one.first_mut() else {
            return;
        };
        let mut scr = Scratch::default();
        let mut at = 0;
        for k in 0..chunk.vals.len() {
            let net = chunk.start + k;
            let pins = m.nets.row(net);
            let out = &mut chunk.parts[at..at + pins.len()];
            at += pins.len();
            let wt = weights.map_or(1.0, |ws| ws[net]);
            let first = m.nets.offsets[net] as usize;
            let offs = &index.off[first..first + pins.len()];
            chunk.vals[k] = net_term([x, y], pins, offs, gamma, wt, &mut scr, out);
        }
    });

    if let Some(net) = vals.iter().position(|v| !v.is_finite()) {
        let pins = m.nets.row(net);
        let first = pins
            .first()
            .map_or("(none)", |p| &*m.objs.name[p.obj as usize]);
        return Err(Diagnostic::new(
            NON_FINITE_WL,
            format!(
                "the wirelength or gradient of net {net} is not finite ({} pins, first on {first})",
                pins.len()
            ),
        ));
    }

    // Gather the partials per object, in pin order. `pos[slot]` is the place of the pin in the
    // net table; a pin that is on no net has none.
    let pos = &index.at;
    for g in &mut grad[count..] {
        *g = [0.0; 2];
    }
    for_chunks_mut(&mut grad[..count], grain, |start, chunk| {
        for (k, g) in chunk.iter_mut().enumerate() {
            let mut sum = [0.0_f64; 2];
            for &slot in m.obj_pins.row(start + k) {
                let at = pos[slot as usize];
                if at != NONE {
                    let p = parts[at as usize];
                    sum[0] += p[0];
                    sum[1] += p[1];
                }
            }
            *g = sum;
        }
    });

    Ok(vals.iter().sum())
}

/// The weighted value of one net, with the weighted partial of each pin in `out`. NaN when the
/// net is not finite.
fn net_term(
    xy: [&[f64]; 2],
    pins: &[PinRef],
    offs: &[[f64; 2]],
    gamma: f64,
    w: f64,
    s: &mut Scratch,
    out: &mut [[f64; 2]],
) -> f64 {
    if !w.is_finite() {
        return f64::NAN;
    }
    if pins.len() < 2 {
        return 0.0;
    }
    let mut value = 0.0;
    for (dim, pos) in xy.iter().enumerate() {
        s.coord.clear();
        for (p, off) in pins.iter().zip(offs) {
            s.coord.push(pos[p.obj as usize] + off[dim]);
        }
        if !s.coord.iter().all(|c| c.is_finite()) {
            return f64::NAN;
        }
        value += axis(s, gamma);
        for (o, g) in out.iter_mut().zip(&s.grad) {
            o[dim] = w * g;
        }
    }
    value *= w;
    let ok = value.is_finite() && out.iter().all(|o| o[0].is_finite() && o[1].is_finite());
    if ok { value } else { f64::NAN }
}
