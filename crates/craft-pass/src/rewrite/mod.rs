//! The generic rewrite driver: one round loop and one wave engine for every target.
//!
//! A [`Target`] is the thing that is rewritten (the mapped netlist, the Bit IR) and a
//! [`Generator`] is a rewrite that runs on it (the timing remap, a cut rewrite). The driver
//! knows neither: it runs the rounds of a generator on a target and keeps the rules of the
//! order, the claims and the seeding in one place.
//!
//! One round ([`run_round`]):
//!
//! 1. [`Generator::seeds`] (serial) names the sites of the round. With [`Seeding::DirtyAfterFirst`]
//!    a round after the first is told the dirty sites of the one before;
//! 2. the sites go in waves. Under [`Layout::Disjoint`] they keep the order of the seeds and a wave
//!    holds `4 * threads` of them; under [`Layout::Claims`] they are sorted by `(priority
//!    descending, site)` and a wave has the constant size of [`RoundCfg::claim_wave`];
//! 3. per wave: [`Target::prepare`] (serial) makes the windows, [`Generator::rewrite`]
//!    (parallel, reads the window and the target, never writes) makes the replacements, [`Target::splice`] (serial, in
//!    order) applies them and [`Generator::check`] (parallel) checks each splice;
//! 4. [`Target::end_round`] (serial) finishes the round (the sweep of what the splices freed);
//! 5. the dirty sites of the round are made from the edits of the splices ([`dirty`]).
//!
//! # Layouts
//!
//! - `Disjoint`: the windows of the round share nothing, so each reads only the state at the
//!   start of the round and the result cannot depend on the size of a wave. Splices go in the
//!   order of the seeds.
//! - `Claims`: windows may overlap. A window states a [`Footprint`] (what it reads and what it
//!   writes) and the round holds one [`ClaimIndex`] (a target that edits its live state in its splices,
//!   [`Target::splices_in_place`], holds one for each wave: the windows of a wave are made from
//!   the same state, so only they can conflict). Within a wave the replacements are resolved in
//!   `(gain descending, site)` order. A window whose footprint conflicts with an earlier
//!   accepted one is, for such a target, made again in a later wave of the round, from the state the
//!   splices left, until no site is left (each wave retires its first proposal, so the queue
//!   ends), and else dirty in the next round. A window
//!   whose splice would close a cycle ([`Target::closes_cycle`]) is dropped and its site is
//!   dirty in the next round. The wave size is a constant, never a
//!   function of the thread count, so the result is the same at any thread count.
//!
//! # Serial and parallel
//!
//! Serial: the seeds, `prepare`, claim resolution, `splice` and `end_round` (each is the size
//! of the edits or of one wave), and the dirty walk (bounded by the edits and `k` levels).
//! Parallel: `rewrite` and `check`, one task per window, by `craft_kernel::try_map`. Memory: the
//! windows and replacements of one wave, the claim index of the wave (proportional to the
//! footprints accepted), and what the target's `prepare` keeps per window.

pub mod claims;
pub mod dirty;
mod drive;
mod engine;
mod target;

pub use claims::{ClaimIndex, Footprint};
pub use dirty::{Edits, dirty_nodes};
pub use drive::{Ended, Step, drive};
pub use engine::{RoundCfg, RoundOut, run_round};
pub use target::{Fail, Gain, Generator, Layout, Phases, Priority, Seeding, Target};
