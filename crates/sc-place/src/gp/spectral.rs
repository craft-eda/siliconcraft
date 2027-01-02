//! Cosine and sine-cosine transforms of an `m` by `m` map, on `rustfft`.
//!
//! The electrostatic placer solves Poisson's equation with cosine series (ePlace15 section 4.2,
//! Eqs. 21 to 24). With the density map `rho` the potential and the field are
//!
//! - `a = dct2(rho)` (the coefficients, Eq. 21),
//! - `psi = idct2(a / (wu^2 + wv^2))` (the potential, Eq. 23),
//! - `xi_x = idxst_idct(a * wu / (wu^2 + wv^2))` and `xi_y = idct_idxst(a * wv / (wu^2 + wv^2))`
//!   (the field, Eq. 24),
//!
//! which is the sequence of DP21 Eqs. 9a to 9d. The caller sets `a[0][0]` to zero and builds the
//! quotients. This module owns the four transforms.
//!
//! # Definitions
//!
//! For a sequence of length `N`, DP21 Eq. 7a defines `DCT(x)_k = sum_n x_n cos(pi (n + 1/2) k / N)`
//! and Eq. 8a `IDXST(x)_k = sum_n x_n sin(pi n (k + 1/2) / N)`. The inverse of Eq. 7a is
//! `x_n = (2/N) (X_0 / 2 + sum_{k >= 1} X_k cos(pi (n + 1/2) k / N))` (Makhoul80 Eq. 15, with the
//! factor 2 of its Eq. 8 taken out; DP21 Eq. 7b is the bracket). Here:
//!
//! - the forward transform is Eq. 7a, with no scale;
//! - `idct` is the exact inverse of it, so the factor `2/N` of the inverse is in the code;
//! - `idxst` carries the same factor `2/N`, so a series evaluated by `idct` and its derivative
//!   evaluated by `idxst` have the same scale.
//!
//! A 2-D transform applies the 1-D transform to every row and then to every column. The first
//! index of the map (the row) belongs to `x` and the second (the column) to `y`; `idxst_idct`
//! is the sine over the first index and the cosine over the second (`xi_x`, Eq. 24).
//!
//! # Algorithm
//!
//! One 1-D transform is one complex FFT of `N` points with a reorder pass and a twiddle pass
//! (Makhoul80 section III, procedure of Eqs. 20, 23, 27, 28 and 30). DP21 section III-B3
//! (Algorithm 3) describes the same `N`-point form with a real FFT; this code uses the complex
//! FFT of the same size. The sine transform reduces to the cosine inverse by DP21 Eq. 8e.
//! Every row is a task (`for_chunks_mut`, one row per chunk) and the transposition runs in
//! blocks, so the result does not depend on the thread count. The plans come from
//! `FftPlannerScalar`, so the bits do not depend on the vector kernels of the host. Our twiddles come from `libm`;
//! the internal twiddles of `rustfft` come from the platform maths library, so the bits can
//! differ across platforms.
//!
//! No code of another placer was read for this module.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_kernel::for_chunks_mut;
use rustfft::num_complex::Complex64;
use rustfft::{Fft, FftDirection, FftPlannerScalar};

use crate::codes::BAD_BINS;

/// The largest map side. DP21 Fig. 11 times the transforms from 512 by 512 up to 4096 by 4096.
pub const BINS_MAX: usize = 4096;

/// The edge of a transposition block.
const BLOCK: usize = 32;

/// The 1-D kernels a 2-D transform is built from.
#[derive(Clone, Copy)]
enum Kernel {
    Dct,
    Idct,
    Idxst,
}

/// Plans and tables for the transforms of an `m` by `m` map.
pub struct Spectral {
    m: usize,
    fwd: Arc<dyn Fft<f64>>,
    inv: Arc<dyn Fft<f64>>,
    /// `exp(-j pi k / (2 m))`, the factor of Makhoul80 Eq. 27 (`W_4N^k`).
    tw: Vec<Complex64>,
    /// The transposed map of the transforms, kept between calls: a descent calls four
    /// transforms per iteration, and a fresh `m * m` map each time costs its page faults.
    scratch: std::sync::Mutex<Vec<f64>>,
}

impl Spectral {
    /// Plans the transforms of an `m` by `m` map.
    ///
    /// # Errors
    ///
    /// `PLC0301` when `m` is not a power of two in `2..=BINS_MAX`.
    #[allow(clippy::cast_precision_loss)] // m <= 4096
    pub fn new(m: usize) -> Result<Spectral, Diagnostic> {
        if !m.is_power_of_two() || !(2..=BINS_MAX).contains(&m) {
            return Err(Diagnostic::new(
                BAD_BINS,
                format!("the bin count {m} is not a power of two in 2..={BINS_MAX}"),
            ));
        }
        let mut planner = FftPlannerScalar::<f64>::new();
        let fwd = planner.plan_fft(m, FftDirection::Forward);
        let inv = planner.plan_fft(m, FftDirection::Inverse);
        let tw = (0..m)
            .map(|k| {
                let t = std::f64::consts::PI * k as f64 / (2 * m) as f64;
                Complex64::new(libm::cos(t), -libm::sin(t))
            })
            .collect();
        Ok(Spectral {
            m,
            fwd,
            inv,
            tw,
            scratch: std::sync::Mutex::new(Vec::new()),
        })
    }

    /// The side of the map.
    #[must_use]
    pub fn bins(&self) -> usize {
        self.m
    }

    /// The 2-D DCT of Eq. 7a (no scale) of a row-major map.
    ///
    /// # Panics
    ///
    /// When `a` does not have `m * m` elements (the same for the other transforms).
    pub fn dct2(&self, a: &mut [f64]) {
        self.separable(a, Kernel::Dct, Kernel::Dct);
    }

    /// The exact inverse of [`Spectral::dct2`]; `idct2(dct2(a)) == a` up to rounding.
    pub fn idct2(&self, a: &mut [f64]) {
        self.separable(a, Kernel::Idct, Kernel::Idct);
    }

    /// Sine over the first index, cosine over the second, both inverse-scaled like
    /// [`Spectral::idct2`]: the `x` component of the field (ePlace15 Eq. 24, DP21 Eq. 9c).
    pub fn idxst_idct(&self, a: &mut [f64]) {
        self.separable(a, Kernel::Idct, Kernel::Idxst);
    }

    /// Cosine over the first index, sine over the second: the `y` component of the field
    /// (ePlace15 Eq. 24, DP21 Eq. 9d).
    pub fn idct_idxst(&self, a: &mut [f64]) {
        self.separable(a, Kernel::Idxst, Kernel::Idct);
    }

    /// Applies `row` along the second index, then `col` along the first.
    fn separable(&self, a: &mut [f64], row: Kernel, col: Kernel) {
        let m = self.m;
        assert_eq!(a.len(), m * m, "map must have {m} x {m} elements");
        // `transpose` writes every entry of `t` before it is read.
        let mut t = self
            .scratch
            .lock()
            .map(|mut s| std::mem::take(&mut *s))
            .unwrap_or_default();
        t.resize(m * m, 0.0);
        self.rows(a, row);
        transpose(a, &mut t, m);
        self.rows(&mut t, col);
        transpose(&t, a, m);
        if let Ok(mut s) = self.scratch.lock() {
            *s = t;
        }
    }

    /// One row per task.
    fn rows(&self, a: &mut [f64], k: Kernel) {
        for_chunks_mut(a, self.m, |_, row| match k {
            Kernel::Dct => self.dct1(row),
            Kernel::Idct => self.idct1(row),
            Kernel::Idxst => self.idxst1(row),
        });
    }

    /// Makhoul80 procedure FCT: reorder (Eq. 20), `N`-point DFT, multiply by `W_4N^k`
    /// (Eq. 27). The real part is `C(k) / 2`, which is Eq. 7a.
    fn dct1(&self, x: &mut [f64]) {
        let m = self.m;
        let mut v = vec![Complex64::new(0.0, 0.0); m];
        for n in 0..m / 2 {
            v[n].re = x[2 * n];
            v[m - 1 - n].re = x[2 * n + 1];
        }
        self.fwd.process(&mut v);
        for k in 0..m {
            x[k] = (self.tw[k] * v[k]).re;
        }
    }

    /// Makhoul80 procedure IFCT: `V(k) = conj(W_4N^k) (X(k) - j X(N - k))` with `X(N) = 0`
    /// (Eq. 28 with `C = 2 X`, valid for all `k` by Eqs. 23 to 27), inverse DFT (Eq. 30), then
    /// the reorder of Eq. 20 undone. This is the exact inverse of [`Spectral::dct1`].
    #[allow(clippy::cast_precision_loss)] // m <= 4096
    fn idct1(&self, x: &mut [f64]) {
        let m = self.m;
        let mut v: Vec<Complex64> = (0..m)
            .map(|k| {
                let other = if k == 0 { 0.0 } else { x[m - k] };
                self.tw[k].conj() * Complex64::new(x[k], -other)
            })
            .collect();
        self.inv.process(&mut v);
        let s = 1.0 / m as f64;
        for n in 0..m / 2 {
            x[2 * n] = v[n].re * s;
            x[2 * n + 1] = v[m - 1 - n].re * s;
        }
    }

    /// DP21 Eq. 8e: `IDXST(x)_k = (-1)^k IDCT(x')_k` with `x'_0 = 0` and `x'_n = x_{N-n}`, with
    /// the scale of [`Spectral::idct1`].
    fn idxst1(&self, x: &mut [f64]) {
        let m = self.m;
        let mut r = vec![0.0; m];
        for n in 1..m {
            r[n] = x[m - n];
        }
        self.idct1(&mut r);
        for (k, (o, v)) in x.iter_mut().zip(r).enumerate() {
            *o = if k % 2 == 0 { v } else { -v };
        }
    }
}

/// `dst = src^T` for an `m` by `m` row-major map, in blocks of `BLOCK` output rows by
/// `BLOCK` columns; each task writes its own output rows.
fn transpose(src: &[f64], dst: &mut [f64], m: usize) {
    for_chunks_mut(dst, BLOCK * m, |start, chunk| {
        let i0 = start / m;
        let rows = chunk.len() / m;
        for j0 in (0..m).step_by(BLOCK) {
            for di in 0..rows {
                for j in j0..(j0 + BLOCK).min(m) {
                    chunk[di * m + j] = src[j * m + i0 + di];
                }
            }
        }
    });
}

#[cfg(test)]
#[allow(clippy::cast_precision_loss, clippy::many_single_char_names)] // small sizes, math names
mod tests {
    use super::*;
    use craft_kernel::{Rng, TaskKey, run_at};

    const PI: f64 = std::f64::consts::PI;

    fn map(m: usize, seed: u64) -> Vec<f64> {
        let mut rng = Rng::new(seed, "spectral.test", TaskKey(0));
        (0..m * m).map(|_| rng.next_f64() - 0.5).collect()
    }

    /// The largest difference relative to the largest expected value.
    fn rel_err(got: &[f64], want: &[f64]) -> f64 {
        let scale = want.iter().fold(0.0_f64, |s, v| s.max(v.abs()));
        let diff = got
            .iter()
            .zip(want)
            .fold(0.0_f64, |s, (g, w)| s.max((g - w).abs()));
        diff / scale
    }

    /// `cos(pi (n + 1/2) k / m)`, the kernel of DP21 Eq. 7a.
    fn cos_t(m: usize, n: usize, k: usize) -> f64 {
        libm::cos(PI * (n as f64 + 0.5) * k as f64 / m as f64)
    }

    /// `sum_{n1, n2} a[n1][n2] f(n1, k1) g(n2, k2)` for every `(k1, k2)`, summed in a fixed order.
    fn naive(
        m: usize,
        a: &[f64],
        f: impl Fn(usize, usize) -> f64,
        g: impl Fn(usize, usize) -> f64,
    ) -> Vec<f64> {
        let mut out = vec![0.0; m * m];
        for k1 in 0..m {
            for k2 in 0..m {
                let mut s = 0.0;
                for n1 in 0..m {
                    for n2 in 0..m {
                        s += a[n1 * m + n2] * f(n1, k1) * g(n2, k2);
                    }
                }
                out[k1 * m + k2] = s;
            }
        }
        out
    }

    /// The inverse cosine weight of Makhoul80 Eq. 15: `(2/m) * (1/2 if u == 0 else 1)` times
    /// `cos(pi u (k + 1/2) / m)` (frequency `u`, position `k`).
    fn icos(m: usize, u: usize, k: usize) -> f64 {
        let c = if u == 0 { 0.5 } else { 1.0 };
        2.0 / m as f64 * c * libm::cos(PI * u as f64 * (k as f64 + 0.5) / m as f64)
    }

    /// DP21 Eq. 8a with the factor `2/m`: `sin(pi u (k + 1/2) / m)`.
    fn isin(m: usize, u: usize, k: usize) -> f64 {
        2.0 / m as f64 * libm::sin(PI * u as f64 * (k as f64 + 0.5) / m as f64)
    }

    #[test]
    fn dct_matches_naive_o_n2() {
        for m in [2, 4, 8, 16] {
            let s = Spectral::new(m).unwrap();
            let a = map(m, 1);
            let want = naive(m, &a, |n, k| cos_t(m, n, k), |n, k| cos_t(m, n, k));
            let mut got = a.clone();
            s.dct2(&mut got);
            let e = rel_err(&got, &want);
            assert!(e < 1e-12, "m = {m}: relative error {e}");
        }
    }

    #[test]
    fn idct_matches_naive_o_n2() {
        for m in [8, 16] {
            let s = Spectral::new(m).unwrap();
            let a = map(m, 2);
            let want = naive(m, &a, |u, k| icos(m, u, k), |u, k| icos(m, u, k));
            let mut got = a.clone();
            s.idct2(&mut got);
            let e = rel_err(&got, &want);
            assert!(e < 1e-12, "m = {m}: relative error {e}");
        }
    }

    #[test]
    fn round_trip_identity() {
        for m in [2, 4, 8, 16, 64, 256] {
            let s = Spectral::new(m).unwrap();
            let a = map(m, 3);
            let mut b = a.clone();
            s.dct2(&mut b);
            assert!(
                rel_err(&b, &a) > 1e-3,
                "the forward transform changed nothing"
            );
            s.idct2(&mut b);
            let e = rel_err(&b, &a);
            assert!(e < 1e-12, "m = {m}: relative error {e}");
        }
    }

    #[test]
    fn idxst_matches_naive() {
        for m in [4, 8, 16] {
            let s = Spectral::new(m).unwrap();
            let a = map(m, 4);
            // sine over the first index, cosine over the second
            let want = naive(m, &a, |u, k| isin(m, u, k), |u, k| icos(m, u, k));
            let mut got = a.clone();
            s.idxst_idct(&mut got);
            let e = rel_err(&got, &want);
            assert!(e < 1e-12, "idxst_idct, m = {m}: relative error {e}");
            // cosine over the first index, sine over the second
            let want = naive(m, &a, |u, k| icos(m, u, k), |u, k| isin(m, u, k));
            let mut got = a.clone();
            s.idct_idxst(&mut got);
            let e = rel_err(&got, &want);
            assert!(e < 1e-12, "idct_idxst, m = {m}: relative error {e}");
        }
    }

    #[test]
    fn field_is_minus_the_gradient_of_the_potential() {
        // One mode (u, v) = (1, 2): psi = idct2(a / w2), xi_x = idxst_idct(a wu / w2). The
        // field is -d psi / dx, so it matches the central difference of psi along the first
        // index to the order of the step squared (this fixes the sign and the axis).
        let m = 64;
        let s = Spectral::new(m).unwrap();
        let (u, v) = (1, 2);
        let w = |i: usize| PI * i as f64 / m as f64;
        let w2 = w(u) * w(u) + w(v) * w(v);
        let mut psi = vec![0.0; m * m];
        psi[u * m + v] = 1.0 / w2;
        let mut xi_x = vec![0.0; m * m];
        xi_x[u * m + v] = w(u) / w2;
        let mut xi_y = vec![0.0; m * m];
        xi_y[u * m + v] = w(v) / w2;
        s.idct2(&mut psi);
        s.idxst_idct(&mut xi_x);
        s.idct_idxst(&mut xi_y);
        let mut worst = 0.0_f64;
        let mut peak = 0.0_f64;
        for i in 1..m - 1 {
            for j in 1..m - 1 {
                let dx = -(psi[(i + 1) * m + j] - psi[(i - 1) * m + j]) / 2.0;
                let dy = -(psi[i * m + j + 1] - psi[i * m + j - 1]) / 2.0;
                worst = worst
                    .max((dx - xi_x[i * m + j]).abs())
                    .max((dy - xi_y[i * m + j]).abs());
                peak = peak.max(xi_x[i * m + j].abs());
            }
        }
        assert!(worst < 5e-3 * peak, "worst {worst} against peak {peak}");
    }

    #[test]
    fn dct_bits_1_8_16() {
        let m = 512;
        let s = Spectral::new(m).unwrap();
        let a = map(m, 5);
        let run = |threads: usize| -> Vec<Vec<u64>> {
            run_at(threads, || {
                let mut out = Vec::new();
                for f in [
                    Spectral::dct2,
                    Spectral::idct2,
                    Spectral::idxst_idct,
                    Spectral::idct_idxst,
                ] {
                    let mut b = a.clone();
                    f(&s, &mut b);
                    out.push(b.iter().map(|v| v.to_bits()).collect());
                }
                out
            })
            .unwrap()
        };
        let one = run(1);
        assert_eq!(run(8), one, "8 threads differ from 1");
        assert_eq!(run(16), one, "16 threads differ from 1");
    }

    #[test]
    fn m_not_power_of_two_is_plc0301() {
        for m in [0, 1, 3, 6, 12, 100, 8192] {
            let d = Spectral::new(m).err().expect("must be refused");
            assert_eq!(d.code().as_str(), "PLC0301", "m = {m}");
            assert!(
                d.message.contains(&format!("bin count {m} ")),
                "{}",
                d.message
            );
        }
        assert!(Spectral::new(2).is_ok());
        assert!(Spectral::new(BINS_MAX).is_ok());
    }
}
