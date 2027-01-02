//! Test faults of the rewrite engine.
//!
//! [`Hooks`] is a plain value that every caller builds with [`Hooks::current`]. In a normal
//! build it holds nothing and every fault is off. With the feature `testing` the faults are
//! fields, set for the calling thread by the functions of [`Hooks`] that return an `Armed`
//! guard; the fault ends when the guard is dropped, also on a panic. A thread that sets nothing
//! never sees the faults of another, so the result of a command does not depend on what else
//! runs in the process. A command copies the faults once, on its own thread, when it calls
//! [`Hooks::current`], and the workers of a wave read that copy. A command that runs on a pool
//! thread (`craft_kernel::run_at`) needs its faults set on that thread, inside the closure.

#[cfg(feature = "testing")]
use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

use crate::map::Relax;

/// What a thread has set.
#[cfg(feature = "testing")]
#[derive(Clone, Copy)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch for each test fault, each read on its own"
)]
struct Settings {
    corrupt: bool,
    /// The first round (counted from 1) in which the corruption acts; 0 is every round.
    from_round: u32,
    /// The rounds started since the corruption was set.
    round: u32,
    /// The region whose cover the area gate sees as too large; -1 none.
    inflate: i64,
    /// Regions of more than this many gates have a cover that reads a constant; -1 none.
    const_above: i64,
    /// The critical band is a share of the worst slack, not of the delay of the worst path.
    band_of_slack: bool,
    /// No region is covered in an arrival-driven form.
    no_forms: bool,
    /// A round that takes an arrival-driven form is not run a second way.
    no_contest: bool,
    /// The two ways of a round tie only on equal worst slacks.
    no_tie_band: bool,
    /// A round that changes nothing ends the loop: the band is never doubled.
    no_widen: bool,
    /// A region with a miss relaxes every output to its latest delay-optimal arrival.
    relax_latest: bool,
    target_gain: bool,
    /// The delay cover takes the identity as the incumbent wiring whatever it costs.
    identity_incumbent: bool,
    /// The covers take a cell with two outputs wherever it fits, whatever
    /// `map.multi_output_critical` says.
    groups_in_range: bool,
    /// A cell with two outputs must leave no slack at its roots: the range has no width.
    range_no_width: bool,
    /// The range holds for every cell with two outputs, whatever its family.
    range_any_family: bool,
    /// The range picks no seed.
    range_no_seeds: bool,
}

#[cfg(feature = "testing")]
const OFF: Settings = Settings {
    corrupt: false,
    from_round: 0,
    round: 0,
    inflate: -1,
    const_above: -1,
    band_of_slack: false,
    no_forms: false,
    no_contest: false,
    no_tie_band: false,
    no_widen: false,
    relax_latest: false,
    target_gain: false,
    identity_incumbent: false,
    groups_in_range: false,
    range_no_width: false,
    range_any_family: false,
    range_no_seeds: false,
};

#[cfg(feature = "testing")]
thread_local! {
    static SETTINGS: Cell<Settings> = const { Cell::new(OFF) };
}

/// The faults a test may arm inside a round. All are off unless a test sets one (feature
/// `testing`).
#[derive(Debug, Default)]
pub struct Hooks {
    #[cfg(feature = "testing")]
    set: Option<Settings>,
    round: AtomicU32,
}

#[cfg(feature = "testing")]
impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("corrupt", &self.corrupt)
            .field("from_round", &self.from_round)
            .finish_non_exhaustive()
    }
}

impl Hooks {
    /// The faults that the calling thread has set (none in a normal build).
    #[must_use]
    pub fn current() -> Hooks {
        #[cfg(feature = "testing")]
        {
            let set = SETTINGS.with(Cell::get);
            Hooks {
                round: AtomicU32::new(set.round),
                set: Some(set),
            }
        }
        #[cfg(not(feature = "testing"))]
        Hooks::default()
    }

    /// A round starts.
    pub fn begin_round(&self) {
        self.round.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "testing")]
        update(|s| s.round = s.round.saturating_add(1));
    }

    /// Whether the first splice of each wave loses the connections of its first new gate before
    /// the region check reads the netlist.
    #[must_use]
    pub fn armed(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.corrupt && self.round.load(Ordering::Relaxed) >= s.from_round;
        }
        false
    }

    /// The area added to the cover of region `index` (by its place in the plan) before the gate
    /// of the area recovery.
    #[must_use]
    pub fn inflated(&self, index: usize) -> f64 {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set
            && s.inflate == i64::try_from(index).unwrap_or(-2)
        {
            return 1.0e6;
        }
        let _ = index;
        0.0
    }

    /// Whether the cover of a region of `gates` gates is made to read a constant.
    #[must_use]
    pub fn constant_cover(&self, gates: usize) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.const_above >= 0 && i64::try_from(gates).unwrap_or(i64::MAX) > s.const_above;
        }
        let _ = gates;
        false
    }

    /// Whether the critical band is read as a share of the magnitude of the worst slack in
    /// place of the delay of the worst path: the band then moves with the clock period.
    #[must_use]
    pub fn band_of_slack(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.band_of_slack;
        }
        false
    }
}

impl Hooks {
    /// Whether no region is covered in an arrival-driven form, whatever the caller asks for.
    #[must_use]
    pub fn no_forms(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.no_forms;
        }
        false
    }

    /// Whether a round that takes an arrival-driven form stays as it is, with no second way of
    /// the round to compare it with (`Rounds::plain` is not read).
    #[must_use]
    pub fn no_contest(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.no_contest;
        }
        false
    }

    /// Whether the two ways of a round are compared with no tie band: the higher worst slack
    /// stays whatever the distance (`RoundHooks::tie_band` is not read).
    #[must_use]
    pub fn no_tie_band(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.no_tie_band;
        }
        false
    }

    /// Whether a round that makes no edit or is taken back with a stop ends the loop whatever
    /// `Rounds::widen` says.
    #[must_use]
    pub fn no_widen(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.no_widen;
        }
        false
    }

    /// The relaxation of the covers of a command: `mode`, the value of `map.relax`, unless a
    /// test set the fault of the latest arrival.
    #[must_use]
    pub fn relax(&self, mode: Relax) -> Relax {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set
            && s.relax_latest
        {
            return Relax::Latest;
        }
        mode
    }

    /// The gain the covers of a command price a cell at: `how`, the value of `map.cell_gain`,
    /// unless a test set the fault of the target gain.
    #[must_use]
    pub fn cell_gain(&self, how: crate::CellGain) -> crate::CellGain {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set
            && s.target_gain
        {
            return crate::CellGain::Target;
        }
        how
    }

    /// Whether the delay cover keeps no wiring of a cell with several outputs from one pass to
    /// the next, so that the identity is always the incumbent.
    #[must_use]
    pub fn identity_incumbent(&self) -> bool {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            return s.identity_incumbent;
        }
        false
    }
}

impl Hooks {
    /// The critical range in which the covers of a command take no cell with two outputs:
    /// `range`, from `map.multi_output_critical`, unless a test set a fault of the range.
    #[must_use]
    pub fn group_range(&self, range: Option<super::GroupRange>) -> Option<super::GroupRange> {
        #[cfg(feature = "testing")]
        if let Some(s) = &self.set {
            if s.groups_in_range {
                return None;
            }
            if s.range_no_width {
                return range.map(|r| super::GroupRange { share: 0.0, ..r });
            }
            if s.range_any_family {
                return range.map(|r| super::GroupRange {
                    any_family: true,
                    ..r
                });
            }
            if s.range_no_seeds {
                return range.map(|r| super::GroupRange {
                    no_seeds: true,
                    ..r
                });
            }
        }
        range
    }
}

#[cfg(feature = "testing")]
fn update(f: impl FnOnce(&mut Settings)) {
    SETTINGS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
}

/// The faults of a thread as they were before a test set one; dropping it puts them back.
#[cfg(feature = "testing")]
#[must_use = "the fault ends when the guard is dropped"]
pub struct Armed {
    before: Settings,
}

#[cfg(feature = "testing")]
impl Drop for Armed {
    fn drop(&mut self) {
        SETTINGS.with(|s| s.set(self.before));
    }
}

#[cfg(feature = "testing")]
fn arm(f: impl FnOnce(&mut Settings)) -> Armed {
    let before = SETTINGS.with(Cell::get);
    update(f);
    Armed { before }
}

#[cfg(feature = "testing")]
impl Hooks {
    /// Every splice loses the connections of its first new gate (the region check must fail),
    /// in every round, for the calling thread.
    pub fn corrupt_splices() -> Armed {
        arm(|s| {
            s.from_round = 0;
            s.round = 0;
            s.corrupt = true;
        })
    }

    /// As [`Hooks::corrupt_splices`], from round `round` of a loop of rounds (counted from 1).
    pub fn corrupt_from_round(round: u32) -> Armed {
        arm(|s| {
            s.from_round = round;
            s.round = 0;
            s.corrupt = true;
        })
    }

    /// The cover of region `index` of every plan looks a million um2 larger to the gate of the
    /// area recovery.
    pub fn inflate_cover_of_region(index: usize) -> Armed {
        let v = i64::try_from(index).unwrap_or(i64::MAX);
        arm(|s| s.inflate = v)
    }

    /// The critical band of every round is a share of the magnitude of the worst slack, not of
    /// the delay of the worst path.
    pub fn band_of_worst_slack() -> Armed {
        arm(|s| s.band_of_slack = true)
    }

    /// No region is covered in an arrival-driven form.
    pub fn no_arrival_forms() -> Armed {
        arm(|s| s.no_forms = true)
    }

    /// A round that takes an arrival-driven form is not compared with the round without them.
    pub fn no_second_way() -> Armed {
        arm(|s| s.no_contest = true)
    }

    /// The two ways of a round are compared by their worst slack with no tie band.
    pub fn ties_on_equal_slack_only() -> Armed {
        arm(|s| s.no_tie_band = true)
    }

    /// A round that makes no edit or is no gain ends the loop: the next round never reads a
    /// doubled band.
    pub fn never_widens() -> Armed {
        arm(|s| s.no_widen = true)
    }

    /// A region with a miss relaxes every output to at least the latest delay-optimal arrival of
    /// the region, not by its worst slack.
    pub fn relax_to_latest() -> Armed {
        arm(|s| s.relax_latest = true)
    }

    /// The covers take a cell with two outputs wherever it fits, whatever
    /// `map.multi_output_critical` says.
    pub fn groups_in_range() -> Armed {
        arm(|s| s.groups_in_range = true)
    }

    /// The critical range of `map.multi_output_critical` has no width: a cell with two outputs
    /// only has to meet the required times of its roots in a pass under required times.
    pub fn range_no_width() -> Armed {
        arm(|s| s.range_no_width = true)
    }

    /// The critical range of `map.multi_output_critical` holds for every cell with two
    /// outputs, also one whose family has another drive.
    pub fn range_any_family() -> Armed {
        arm(|s| s.range_any_family = true)
    }

    /// The critical range of `map.multi_output_critical` picks no seed: a cell with two outputs
    /// inside it is covered again only where the selector picks it.
    pub fn range_no_seeds() -> Armed {
        arm(|s| s.range_no_seeds = true)
    }

    /// The covers price every cell at the target gain, whatever `map.cell_gain` says.
    pub fn cells_at_target_gain() -> Armed {
        arm(|s| s.target_gain = true)
    }

    /// Every pass of the delay cover takes the identity wiring of a cell with several outputs as
    /// the incumbent, whatever wiring the required times were made over.
    pub fn incumbent_is_identity() -> Armed {
        arm(|s| s.identity_incumbent = true)
    }

    /// The cover of every region of more than `gates` gates reads a constant (a cover that
    /// ties a pin of a cell does, as the cover of a large region of `ibex.minimal` at a tight
    /// target does).
    pub fn constant_cover_above(gates: usize) -> Armed {
        let v = i64::try_from(gates).unwrap_or(i64::MAX);
        arm(|s| s.const_above = v)
    }
}
