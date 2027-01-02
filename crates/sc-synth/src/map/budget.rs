//! Time budgets at the cut points of a unit: the split of the slack of a path over its segments.
//!
//! The mapper covers one unit (a module, later a region) between cut points. After a trial the
//! timer knows, at every cut point `v` (a driver pin), the latest arrival `A*(v)` and the
//! earliest required time `R*(v)` without tags: the mapper has none. The budget works on these
//! two values and on one [`Window`] for the whole design: the launch time `L0` (the smallest
//! `A*` over the startpoints) and the capture time `C0` (the largest `R*` over the endpoints).
//! With
//!
//! - `a = A* - L0` (time since launch), `q = C0 - R*` (time to capture), `s = R* - A*` (slack),
//! - `L = a + q` and `P = C0 - L0 = L + s`,
//!
//! the budget time of the point is `t(v) = A*(v) + s(v) * a(v) / L(v) = L0 + P * a / L`.
//! The slack is split over the path in proportion to the time already used. It is a one-pass rule
//! of our own; the proof is below.
//!
//! # Preconditions
//!
//! - `A*` and `R*` come from one tag-less timing pass over the edges: `A*` is the forward
//!   maximum from the startpoint arrivals and `R*` the backward minimum from the endpoint
//!   required times (the minimum over the tags at an endpoint). Then, on an edge `v -> w` with
//!   delay `d`, `A*(w) >= A*(v) + d` and `R*(v) <= R*(w) - d`. A per-vertex maximum and minimum
//!   over per-tag values does not give this (the tag that sets `R*(w)` may not pass through `v`).
//! - The window is the same for every unit that a path crosses: a cut point is the output of one
//!   unit and the input of the next, and both must read the same fraction.
//! - `A* >= L0` and `R* <= C0` at every point (true for the window above, because a point
//!   lies on a path from a startpoint to an endpoint; checked in a debug build), and every time
//!   has a magnitude below `2^61` fs, so that the products stay in `i128`.
//!
//! # Proof
//!
//! Take an edge `v -> w` of delay `d` (the smallest delay of the edge over rise and fall). With
//! the preconditions `a(w) >= a(v) + d` and `q(w) <= q(v) - d`. The fraction `a / (a + q)` grows
//! with `a` and falls with `q`, so
//! `a(w) / L(w) >= (a(v) + d) / ((a(v) + d) + (q(v) - d)) = (a(v) + d) / L(v)` and
//!
//! `t(w) - t(v) = P * (a(w)/L(w) - a(v)/L(v)) >= d * P / L(v)`.
//!
//! `P / L(v) >= 1` exactly when `s(v) >= 0`. So with slack at `v` every segment keeps at least its
//! own delay and the slack is spent at most once along a path. With negative slack every segment
//! gets at least the share `P / L(v)` of its delay (a lower bound). `L(v) = 0` forces `d = 0`
//! (`q(w) <= -d` and `q(w) >= 0`), so the bound is never needed there.
//!
//! A tag-wise budget followed by a max or min over tags has no such bound: a tag with much slack
//! moves the input late and a tag with little slack sets the output early, which can leave a
//! unit no time (see the tests).
//!
//! # Rounding
//!
//! Times are `i128` femtoseconds inside. The exact `t` is a fraction. An arrival is rounded up and
//! a required time is rounded down, so a budget is never looser than the exact one and at most
//! 1 fs tighter. Both ends of an edge rounded the same way keep the edge bound exactly
//! (`ceil(t(v) + d) = ceil(t(v)) + d`). An input rounded up and an output rounded down keep it
//! up to 1 fs: the segment gets at least `d - 1` where the slack is positive.
//!
//! # Edge cases
//!
//! - Infinite slack (`R* = FS_INF`, or an arrival of `FS_INF`): the point is unconstrained,
//!   [`Point::is_unconstrained`] says so. As an arrival it keeps its time `A*`; as a required
//!   time it stays `FS_INF`.
//! - `L = 0` (no time since launch and none to capture): `t = A*`.
//!
//! # Parallelism
//!
//! Each point is independent: one `craft_kernel::map_range` over the points, then a sort by literal,
//! so the output is the same at any thread count. Memory is one result per point.

use craft_bit::Lit;

use super::delay::{FS_INF, Fs};

/// The launch and capture times of the design, the same for every unit.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Window {
    /// `L0`: the smallest arrival over the startpoints.
    pub launch: Fs,
    /// `C0`: the largest required time over the endpoints.
    pub capture: Fs,
}

/// One cut point with its tag-less arrival and required time.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Point {
    /// The driver literal of the point.
    pub lit: Lit,
    /// `A*`: the latest arrival.
    pub arrival: Fs,
    /// `R*`: the earliest required time, `FS_INF` when nothing constrains it.
    pub required: Fs,
}

impl Point {
    /// True when nothing constrains the point (infinite slack).
    #[must_use]
    pub fn is_unconstrained(&self) -> bool {
        self.required == FS_INF || self.arrival == FS_INF
    }
}

/// How the budget of a point is used, and so which way it rounds.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Role {
    /// As the arrival time at an input of the next unit: rounds up.
    Arrival,
    /// As the required time at an output of the unit: rounds down.
    Required,
}

/// Times beyond this magnitude (fs) overflow the products; a debug build checks it.
const LIMIT: i128 = 1 << 61;

/// `ceil(n / d)` for `d > 0`.
fn div_ceil(n: i128, d: i128) -> i128 {
    -((-n).div_euclid(d))
}

/// The budget time of one point.
#[must_use]
pub fn budget_point(point: &Point, window: Window, role: Role) -> Fs {
    if point.is_unconstrained() {
        return match role {
            Role::Arrival => point.arrival,
            Role::Required => FS_INF,
        };
    }
    let (arr, req) = (i128::from(point.arrival), i128::from(point.required));
    let since = arr - i128::from(window.launch);
    let to_go = i128::from(window.capture) - req;
    debug_assert!(
        since >= 0 && to_go >= 0,
        "launch above the arrival or capture below the required time"
    );
    debug_assert!(
        [
            arr,
            req,
            i128::from(window.launch),
            i128::from(window.capture)
        ]
        .iter()
        .all(|x| x.abs() < LIMIT),
        "a time beyond 2^61 fs"
    );
    let len = since + to_go;
    if len <= 0 {
        return point.arrival;
    }
    let slack = req - arr;
    // t = A + s * a / L, exactly (A * L + s * a) / L; a convex mix of L0 and C0, so it fits.
    let num = arr * len + slack * since;
    let t = match role {
        Role::Arrival => div_ceil(num, len),
        Role::Required => num.div_euclid(len),
    };
    // Unreachable under the preconditions; the arrival is the safe value otherwise.
    Fs::try_from(t).unwrap_or(point.arrival)
}

/// The budget times of `points` for `role`, sorted by literal (a literal should appear once).
///
/// Pure and parallel per point; the result does not depend on the thread count.
#[must_use]
pub fn budget(points: &[Point], window: Window, role: Role) -> Vec<(Lit, Fs)> {
    let mut out = craft_kernel::map_range(points.len(), |i| {
        (points[i].lit, budget_point(&points[i], window, role))
    });
    out.sort_by_key(|&(lit, _)| lit);
    out
}
