//! Global placement.
//!
//! - [`spectral`]: the 2-D cosine and sine-cosine transforms behind the electrostatic
//!   potential and field.
//! - [`mod@wa`]: the weighted-average wirelength and its gradient, the wirelength term of the
//!   objective.
//! - [`density`]: the electrostatic density model: bins, charges, potential, field, overflow.
//! - [`filler`]: the fillers that fill the whitespace to the target density.
//! - [`init`]: the start: the centre of the region with Gaussian noise, or the committed positions.
//! - [`schedule`]: the first penalty factor, its update and the smoothing parameter.
//! - [`nesterov`]: the solver, [`global`].
//! - [`GpState`]: the positions the optimiser moves.

pub mod density;
pub mod filler;
pub mod init;
pub mod nesterov;
pub mod pin_density;
pub mod routability;
pub(crate) mod rows;
pub mod schedule;
pub mod spectral;
pub mod wa;

use std::ops::Range;

use crate::model::PlaceModel;

pub use density::Density;
pub use filler::FillerPlan;
pub use init::Init;
pub use nesterov::{AfterMacros, GpResult, global, global_routable, global_with};
pub use routability::{Fixed, Provision, Route};
pub use wa::wa;
pub(crate) use wa::{PinIndex, wa_indexed};

/// The state of global placement: the lower-left corner of every object, as `f64`.
///
/// Indices `0..fillers.start` are the objects of the [`PlaceModel`], in model order; the
/// `fillers` range follows them. Fillers have no pins. Movable objects are not one range of the
/// model (a fixed instance can sit between two movable ones), so `movable` lists their indices
/// in ascending order.
#[derive(Clone, Debug, PartialEq)]
pub struct GpState {
    /// Lower-left `x` of every object and filler.
    pub x: Vec<f64>,
    /// Lower-left `y` of every object and filler.
    pub y: Vec<f64>,
    /// The fillers, after the objects. Empty when there are none.
    pub fillers: Range<usize>,
    /// The indices of the movable objects, ascending.
    pub movable: Vec<usize>,
}

impl GpState {
    /// The snapshot positions of the model, with `fillers` filler slots at the origin (the
    /// caller sets their positions).
    #[must_use]
    pub fn new(m: &PlaceModel, fillers: usize) -> Self {
        let n = m.objs.len();
        let pad = std::iter::repeat_n(0.0, fillers);
        Self {
            x: m.objs
                .at
                .iter()
                .map(|p| f64::from(p.x))
                .chain(pad.clone())
                .collect(),
            y: m.objs
                .at
                .iter()
                .map(|p| f64::from(p.y))
                .chain(pad)
                .collect(),
            fillers: n..n + fillers,
            movable: (0..n).filter(|&i| m.objs.movable[i]).collect(),
        }
    }
}
