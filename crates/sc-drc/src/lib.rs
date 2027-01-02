//! The design rule engine: rule queries for the router and checks of routed shapes, one
//! implementation of every rule for both (extension point E7 of the routing design).
//!
//! - [`rules`]: [`Tech`], the rules of each layer compiled from the library, and the queries
//!   (spacing by width and parallel run length, end of line, cut spacing, enclosure, minimum
//!   width, area and step).
//! - [`shape`]: the shapes with their owner and class, and the check [`Scope`].
//! - [`extract`]: the shapes of a design.
//! - [`antenna`]: the antenna check of the routed nets (ratios of the gates against the layer rules).
//! - [`poly`]: the exact union of touching rectangles: area, maximal rectangles, slices,
//!   boundary loops and holes.
//! - [`engine`]: [`Engine`], the polygons and the region index, built in parallel and changed
//!   by edits.
//! - [`check`]: the checks of a region ([`Engine::check_region`]); [`lef58`]: those of the
//!   `LEF58_*` property rules and `MINIMUMCUT`; [`adjacent`]: the adjacent cut rules.
//! - [`right_way`]: [`OnGrid`], the one rule that reads the route segments of the design
//!   (`LEF58_RIGHTWAYONGRIDONLY`, a wire is not a shape of the engine).
//! - [`partition`]: the windows of a full check, sized by cost.
//! - [`store`]: the shape store and the check by tiles ([`check_tiled`]), a full check without one
//!   engine of every shape.
//! - [`via_in_pin`]: a pin with `LEF58_VIAINPINONLY` is reached by a via inside it only.
//! - [`violation`]: [`Violation`] and [`Rule`], one diagnostic code per rule kind.
//! - [`codes`]: the diagnostic codes (`DRC`).
//!
//! A full check ([`check_full`]) runs the windows in parallel and merges the results in a
//! canonical order, so it is the same at any thread count. An incremental check is
//! [`Engine::edit`] followed by [`Engine::check_region`] on the changed region grown by
//! the reach of an edit ([`Tech::max_edit_reach`]).

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "geometry: the sides l, r, b, t, the rectangles a, b and the polygon p"
)]

pub mod adjacent;
pub mod anatomy;
pub mod antenna;
mod area;
pub mod check;
pub mod codes;
pub mod engine;
mod eol_enclosure;
mod eol_keepout;
pub mod extract;
pub mod index;
pub mod lef58;
mod masks;
pub mod partition;
pub mod poly;
pub mod ports;
pub mod right_way;
pub mod rules;
pub mod shape;
pub mod store;
mod tables;
pub mod via_in_pin;
pub mod violation;

pub use codes::CODES;
pub use engine::Engine;
pub use partition::Partition;
pub use right_way::OnGrid;
pub use rules::Tech;
pub use shape::{Class, Owner, Scope, Shape};
pub use store::{Store, Tiled, check_tiled, check_tiled_shorts};
pub use violation::{Measure, Rule, Violation};

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;

/// Every violation of `e`, by windows of `how` in parallel; sorted.
///
/// # Errors
/// The first error of a task (none today).
pub fn check_full(e: &Engine, how: Partition) -> Result<Vec<Violation>, Diagnostic> {
    check_windows(
        e,
        &partition::windows(e, how)?,
        &craft_kernel::Job::default(),
    )
}

/// Every violation of `e` whose owning point lies in one of `windows`, which run in parallel;
/// sorted. Work stealing over many windows of about equal cost evens out the tail. Peak memory
/// beyond the engine: threads times the items of the largest window, plus the violations.
///
/// # Errors
/// `KRN0003` when `job` is cancelled.
pub fn check_windows(
    e: &Engine,
    windows: &[Rect],
    job: &craft_kernel::Job,
) -> Result<Vec<Violation>, Diagnostic> {
    let parts = craft_kernel::try_map(windows, |_, w| {
        job.check()?;
        Ok(e.check_region(*w))
    })?;
    let mut out: Vec<Violation> = parts.into_iter().flatten().collect();
    violation::canonical(&mut out);
    Ok(out)
}
