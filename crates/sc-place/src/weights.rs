//! Net weights for global placement.
//!
//! [`NetWeigher`] gives one weight per net to [`crate::gp::global`], which multiplies the
//! wirelength term of each net by it ([`crate::gp::wa()`]). The solver asks for weights once
//! before its first gradient and once at the start of every iteration, with the positions of
//! the reference solution.

use sc_api::diag::Diagnostic;
use sc_kernel::Job;

use crate::model::PlaceModel;

/// A source of net weights.
pub trait NetWeigher {
    /// One weight per net of `m` (dead nets included), each finite and at least 1, for the
    /// lower-left corners `x` and `y` of the objects (fillers follow the objects and have no
    /// nets). `job` is the job of the solver, for charges and cancellation.
    ///
    /// # Errors
    ///
    /// Any diagnostic stops global placement with that diagnostic.
    fn weights(
        &mut self,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic>;
}
