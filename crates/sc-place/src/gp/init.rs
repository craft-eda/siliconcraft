//! The start of global placement.
//!
//! - [`Init::Center`]: every movable object at the centre of the region plus Gaussian noise
//!   with a standard deviation of `init_noise` times the region width (for `x`) and height
//!   (for `y`), DP19 section 3, p. 3 ("standard cells are placed in the center of the layout
//!   with a small Gaussian noise", 0.1% of the width and height). The normal deviates come in
//!   pairs from Box and Muller (BM58, Eq. 1, p. 610): `X1 = sqrt(-2 ln U1) cos(2 pi U2)`,
//!   `X2 = sqrt(-2 ln U1) sin(2 pi U2)`, one pair per object in object order, `X1` for `x` and
//!   `X2` for `y`, from the stream `Env::rng(TaskKey(1))` (the fillers use `TaskKey(0)`). `U1`
//!   is `1 - u` for a uniform `u` in `[0, 1)`, so the logarithm is finite. `ln`, `cos`, `sin`
//!   and `sqrt` are `libm`, so the bits do not depend on the platform maths library.
//! - [`Init::Current`]: the committed lower-left corners of the snapshot.
//! - [`Init::Incremental`]: the same positions, as the start of a run that keeps the placement
//!   and spreads only what is over-full ([`crate::gp::nesterov`], "The incremental start").
//!
//! In both cases the centre of the object is the point that the noise moves, and every object
//! is then clamped into the region (ours: global placement keeps objects inside the region).

use craft_core::geom::Rect;
use craft_kernel::Rng;

use crate::gp::GpState;
use crate::knobs::GlobalKnobs;
use crate::model::PlaceModel;

/// Where global placement starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Init {
    /// The centre of the region plus Gaussian noise (DP19 section 3).
    Center,
    /// The committed positions.
    Current,
    /// The committed positions, kept where their bins are not over-full.
    Incremental,
}

/// One pair of independent standard normal deviates (BM58 Eq. 1).
pub fn box_muller(rng: &mut Rng) -> (f64, f64) {
    let u1 = 1.0 - rng.next_f64();
    let u2 = rng.next_f64();
    let r = libm::sqrt(-2.0 * libm::log(u1));
    let t = 2.0 * std::f64::consts::PI * u2;
    (r * libm::cos(t), r * libm::sin(t))
}

/// The lowest and highest lower-left corner of a box of size `(w, h)` inside `region`: the box
/// stays inside, and a box larger than the region sits at its lower-left corner.
#[must_use]
pub fn bounds(region: &Rect, w: f64, h: f64) -> [[f64; 2]; 2] {
    let (x0, y0) = (f64::from(region.lo.x), f64::from(region.lo.y));
    let x1 = (f64::from(region.hi.x) - w).max(x0);
    let y1 = (f64::from(region.hi.y) - h).max(y0);
    [[x0, y0], [x1, y1]]
}

/// Sets the start positions of the movable objects of `st` (the fixed ones and the fillers keep
/// theirs). `rng` is used by [`Init::Center`] only.
pub fn start(m: &PlaceModel, init: Init, knobs: &GlobalKnobs, st: &mut GpState, rng: &mut Rng) {
    let r = &m.region;
    #[allow(clippy::cast_precision_loss, reason = "a region far below 2^52")]
    let (rw, rh) = (r.width() as f64, r.height() as f64);
    let (cx, cy) = (f64::from(r.lo.x) + rw / 2.0, f64::from(r.lo.y) + rh / 2.0);
    for &i in &st.movable {
        let (w, h) = m.objs.size(i, m.objs.orient[i]);
        let (w, h) = (f64::from(w), f64::from(h));
        if init == Init::Center {
            let (nx, ny) = box_muller(rng);
            st.x[i] = cx + nx * knobs.init_noise * rw - w / 2.0;
            st.y[i] = cy + ny * knobs.init_noise * rh - h / 2.0;
        }
        let [lo, hi] = bounds(r, w, h);
        st.x[i] = st.x[i].clamp(lo[0], hi[0]);
        st.y[i] = st.y[i].clamp(lo[1], hi[1]);
    }
}
