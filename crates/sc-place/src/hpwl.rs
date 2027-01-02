//! Half-perimeter wirelength (HPWL), exact on half database units.
//!
//! The wirelength of a net is the half perimeter of the bounding box of its pins: the width
//! plus the height. A net with fewer than two pins has length 0. This is the measure of the
//! ISPD 2005 contest (G.-J. Nam, C. J. Alpert, P. Villarrubia, B. Winter, M. Yildiz, "The
//! ISPD2005 placement contest and benchmark suite", ISPD 2005, pp. 216-220,
//! doi 10.1145/1055137.1055182). The contest script `hpwl.pl` puts a pin at the lower-left
//! corner of its node plus half the node size plus the offset of the `.nets` file, in floating
//! point and without rounding, and ignores the orientation. A pin here sits at the lower-left
//! corner of its object plus the centre of the master pin shape with the orientation of the
//! object applied (`PlaceModel::pin_off2`). Every quantity is kept doubled, so a pin on a half
//! unit is exact and the total equals the script's for any library; for a node of orientation
//! `N` the two points are the same.

use craft_core::geom::{Orient, Point};
use craft_kernel::for_chunks_mut;

use crate::model::{PinRef, PlaceModel};

/// The nets per task. A data partition, not derived from the thread count.
const GRAIN: usize = 2048;

/// The fixed-point scale of the sum of [`hpwl_f64`]: a resolution of 1/1024 DBU.
const SCALE: f64 = 1024.0;

/// The wirelength of a placement, doubled so that a half unit is exact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpwlSum {
    /// Twice the total in DBU.
    pub twice_dbu: i64,
}

impl HpwlSum {
    /// The total in DBU. A multiple of one half, so exact in `f64` below 2^52.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
    pub fn dbu(self) -> f64 {
        self.twice_dbu as f64 / 2.0
    }

    /// The total in whole DBU, or `None` when a pin sits on a half unit and the total does too.
    #[must_use]
    #[doc(hidden)]
    pub fn whole_dbu(self) -> Option<i64> {
        (self.twice_dbu % 2 == 0).then_some(self.twice_dbu / 2)
    }
}

/// Twice the position of a pin: twice the object position plus the oriented offset.
fn pin2(m: &PlaceModel, pos: &[Point], orient: &[Orient], p: PinRef) -> [i64; 2] {
    let (obj, slot) = (p.obj as usize, p.slot as usize);
    let off = m.pin_off2(obj, slot, orient[obj]);
    [
        2 * i64::from(pos[obj].x) + off[0],
        2 * i64::from(pos[obj].y) + off[1],
    ]
}

/// Twice the width and twice the height of the bounding box of a net: `[0, 0]` below two pins.
fn net_extent2(m: &PlaceModel, pos: &[Point], orient: &[Orient], pins: &[PinRef]) -> [i64; 2] {
    if pins.len() < 2 {
        return [0, 0];
    }
    let (mut x0, mut x1, mut y0, mut y1) = (i64::MAX, i64::MIN, i64::MAX, i64::MIN);
    for p in pins {
        let [px, py] = pin2(m, pos, orient, *p);
        x0 = x0.min(px);
        x1 = x1.max(px);
        y0 = y0.min(py);
        y1 = y1.max(py);
    }
    [x1 - x0, y1 - y0]
}

fn net_hpwl2(m: &PlaceModel, pos: &[Point], orient: &[Orient], pins: &[PinRef]) -> i64 {
    let [w, h] = net_extent2(m, pos, orient, pins);
    w + h
}

/// Twice the length of every net, in net order.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn hpwl_per_net(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Vec<i64> {
    assert!(
        pos.len() >= m.objs.len() && orient.len() >= m.objs.len(),
        "one position and orientation per object"
    );
    let mut out = vec![0_i64; m.net_count()];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            *v = net_hpwl2(m, pos, orient, m.nets.row(start + k));
        }
    });
    out
}

/// The exact HPWL of `pos` (the lower-left corner of each object) with the orientations
/// `orient`, one entry per object.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn hpwl(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> HpwlSum {
    HpwlSum {
        twice_dbu: hpwl_per_net(m, pos, orient).iter().sum(),
    }
}

/// The wirelength of a placement split by direction: the widths and the heights of the net boxes,
/// each doubled. The two sum to [`hpwl`] of the same positions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HpwlSplit {
    /// Twice the sum of the widths in DBU (the horizontal wire).
    pub x_twice_dbu: i64,
    /// Twice the sum of the heights in DBU (the vertical wire).
    pub y_twice_dbu: i64,
}

impl HpwlSplit {
    /// The horizontal total in DBU.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
    pub fn x_dbu(self) -> f64 {
        self.x_twice_dbu as f64 / 2.0
    }

    /// The vertical total in DBU.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
    pub fn y_dbu(self) -> f64 {
        self.y_twice_dbu as f64 / 2.0
    }

    /// The total, equal to [`hpwl`].
    #[must_use]
    pub fn total(self) -> HpwlSum {
        HpwlSum {
            twice_dbu: self.x_twice_dbu + self.y_twice_dbu,
        }
    }
}

/// The exact HPWL of `pos` with the orientations `orient`, split by direction. One pass over the
/// nets in parallel; [`hpwl`] is the total of it.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn hpwl_split(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> HpwlSplit {
    assert!(
        pos.len() >= m.objs.len() && orient.len() >= m.objs.len(),
        "one position and orientation per object"
    );
    let mut per = vec![[0_i64; 2]; m.net_count()];
    for_chunks_mut(&mut per, GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            *v = net_extent2(m, pos, orient, m.nets.row(start + k));
        }
    });
    HpwlSplit {
        x_twice_dbu: per.iter().map(|v| v[0]).sum(),
        y_twice_dbu: per.iter().map(|v| v[1]).sum(),
    }
}

/// The length of net `net` at the real-valued positions `xs`, `ys` (the box of its pins), in DBU,
/// and whether every pin position is finite. A net of fewer than two pins is 0.
pub(crate) fn net_len_f64(
    m: &PlaceModel,
    net: usize,
    xs: &[f64],
    ys: &[f64],
    orient: &[Orient],
) -> (f64, bool) {
    let pins = m.nets.row(net);
    if pins.len() < 2 {
        return (0.0, true);
    }
    let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
    let (mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut finite = true;
    for p in pins {
        let (obj, slot) = (p.obj as usize, p.slot as usize);
        let off = m.pin_off2(obj, slot, orient[obj]);
        #[allow(clippy::cast_precision_loss, reason = "an offset far below 2^52")]
        let (px, py) = (xs[obj] + off[0] as f64 / 2.0, ys[obj] + off[1] as f64 / 2.0);
        finite &= px.is_finite() && py.is_finite();
        x0 = x0.min(px);
        x1 = x1.max(px);
        y0 = y0.min(py);
        y1 = y1.max(py);
    }
    ((x1 - x0) + (y1 - y0), finite)
}

/// The HPWL of real-valued positions, in DBU. The sum of the nets is taken in fixed point
/// (resolution 1/1024 DBU, each net rounded half to even), so it does not depend on the order
/// or the thread count. The result is `NaN` when a position is not finite.
///
/// # Panics
/// Panics when `xs`, `ys` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn hpwl_f64(m: &PlaceModel, xs: &[f64], ys: &[f64], orient: &[Orient]) -> f64 {
    let count = m.objs.len();
    assert!(
        xs.len() >= count && ys.len() >= count && orient.len() >= count,
        "one position and orientation per object"
    );
    // `None` marks a net with a position that is not finite or too large.
    let mut per_net: Vec<Option<i64>> = vec![Some(0); m.net_count()];
    for_chunks_mut(&mut per_net, GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let (len, finite) = net_len_f64(m, start + k, xs, ys, orient);
            *v = if finite { to_fixed(len) } else { None };
        }
    });
    let mut total = 0_i128;
    for net in per_net {
        match net {
            Some(len) => total += i128::from(len),
            None => return f64::NAN,
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a sum of lengths for reporting")]
    let sum = total as f64;
    sum / SCALE
}

/// A length in fixed point, rounded half to even; `None` if it does not fit 62 bits.
fn to_fixed(v: f64) -> Option<i64> {
    let scaled = (v * SCALE).round_ties_even();
    #[allow(clippy::cast_possible_truncation, reason = "range checked")]
    (scaled.abs() < 4.0e18).then_some(scaled as i64)
}
