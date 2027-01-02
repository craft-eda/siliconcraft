//! The schedules of global placement: the first penalty factor, its update, and the smoothing
//! parameter of the wirelength.
//!
//! - [`lambda0`]: ePlace15 Eq. 35 (section 6.1, p. A:21) balances the wirelength and the
//!   density forces at the start.
//! - [`mu`]: the multiplier of the penalty factor per iteration, DP21 Eq. 18 (section III-C) with the change DP21 makes for a falling HPWL (`mu_max max(mu_decay^k, mu_floor)`),
//!   driven by the HPWL change over `Delta HPWL_ref` (ePlace15 Eq. 36, p. A:21 and A:22), a length
//!   in microns converted with the DBU per micron of the design.
//! - [`buffered_mu`]: `lambda_boost` in the first buffering iterations of cGP (ePlaceMS15
//!   section VIII, p. 11), [`mu`] after them.
//! - [`gamma`]: the smoothing parameter of the WA wirelength as a function of the overflow,
//!   ePlace15 Eq. 38 (section 6.1, p. A:23): `8 w_b 10^(k tau + b)` with `k = 20/9` and
//!   `b = -11/9`, so `gamma(1) = 80 w_b` and `gamma(0.1) = 0.8 w_b`.
//!
//! Sums go through `tree_reduce` with `GRAIN`, so the bits do not depend on the thread count.

use craft_kernel::{GRAIN, tree_reduce};

use crate::knobs::GlobalKnobs;

/// The factor of ePlace15 Eq. 38.
pub const GAMMA_SCALE: f64 = 8.0;
/// The slope `k` of ePlace15 Eq. 38, p. A:23.
pub const GAMMA_K: f64 = 20.0 / 9.0;
/// The offset `b` of ePlace15 Eq. 38, p. A:23.
pub const GAMMA_B: f64 = -11.0 / 9.0;

/// The first penalty factor, ePlace15 Eq. 35: the sum over the movable objects and fillers of
/// `|dW/dx| + |dW/dy|` over the sum of `|dN/dx| + |dN/dy|`. The density gradient of
/// [`crate::gp::Density::gradient`] is already the charge times the field (ePlace15 Eq. 16), so
/// the denominator is `sum q_i (|xi_x| + |xi_y|)` as the equation writes it.
///
/// When either sum is 0 (no net, or no density force) the ratio does not balance anything and
/// the result is 1 (ours).
#[must_use]
pub fn lambda0(wire: &[[f64; 2]], dens: &[[f64; 2]]) -> f64 {
    let num = abs_sum(wire);
    let den = abs_sum(dens);
    if num > 0.0 && den > 0.0 {
        num / den
    } else {
        1.0
    }
}

/// `sum_i |g_i,x| + |g_i,y|`, by a fixed tree.
fn abs_sum(g: &[[f64; 2]]) -> f64 {
    tree_reduce(
        g,
        GRAIN,
        |c| c.iter().map(|v| v[0].abs() + v[1].abs()).sum::<f64>(),
        |a, b| a + b,
    )
    .unwrap_or(0.0)
}

/// The multiplier `mu` of the penalty factor at iteration `k` (from 0) for the scaled HPWL
/// change `p = Delta HPWL / Delta HPWL_ref`, DP21 Eq. 18a with its change for `p < 0`:
///
/// - `p < 0`: `mu_max max(mu_decay^k, mu_floor)`;
/// - otherwise: `max(mu_min, mu_max^(1 - p))`.
#[must_use]
pub fn mu(p: f64, k: usize, knobs: &GlobalKnobs) -> f64 {
    if p < 0.0 {
        let k = i32::try_from(k).unwrap_or(i32::MAX);
        knobs.mu_max * libm::pow(knobs.mu_decay, f64::from(k)).max(knobs.mu_floor)
    } else {
        libm::pow(knobs.mu_max, 1.0 - p).max(knobs.mu_min)
    }
}

/// The multiplier of the penalty factor at iteration `k` (from 0) of a run whose first
/// `buffer` iterations buffer: `lambda_boost` while `k < buffer`, else [`mu`]. ePlaceMS15
/// section VIII (p. 11) starts cGP from the last penalty factor of mGP and sets
/// `lambda_cGP = lambda_mGP 1.1^m` "using m buffering iterations"; we multiply by 1.1 in each of
/// those `m` iterations (our reading, see the design page `global-placement`). A run without
/// buffering (`buffer = 0`) is [`mu`] throughout.
#[must_use]
pub fn buffered_mu(p: f64, k: usize, buffer: usize, knobs: &GlobalKnobs) -> f64 {
    if k < buffer {
        knobs.lambda_boost
    } else {
        mu(p, k, knobs)
    }
}

/// The scaled HPWL change `p` of DP21 Eq. 18: `Delta HPWL` (DBU) over `Delta HPWL_ref`, which
/// is `hpwl_ref_um` microns, `hpwl_ref_um dbu_per_um` DBU. ePlace15 (p. A:22) and DP21 give
/// the reference as one number in the length unit of the ISPD 2005 benchmarks; a reference in
/// DBU would mean a change `dbu_per_um` times smaller on a design with more DBU per micron.
#[must_use]
pub fn scaled_change(delta_dbu: f64, dbu_per_um: u32, knobs: &GlobalKnobs) -> f64 {
    delta_dbu / (knobs.hpwl_ref_um * f64::from(dbu_per_um))
}

/// The smoothing parameter of the WA wirelength at overflow `tau`, ePlace15 Eq. 38:
/// `8 w_b 10^(20/9 tau - 11/9)`. `w_b` is the larger of the bin width and height (the paper's
/// bins are square; taking the larger is ours).
#[must_use]
pub fn gamma(tau: f64, w_b: f64) -> f64 {
    gamma_scaled(tau, w_b, GAMMA_SCALE)
}

/// [`gamma`] with the factor `scale` in place of the 8 of Eq. 38.
#[must_use]
pub fn gamma_scaled(tau: f64, w_b: f64, scale: f64) -> f64 {
    scale * w_b * libm::pow(10.0, GAMMA_K * tau + GAMMA_B)
}
