//! Scenarios in one timer: one graph, one packed library per corner, the constraints of one
//! mode, and the values of each scenario.
//!
//! The timer holds one `ScenarioState` per scenario in `Timer::sv`, scenario 0 at index 0.
//! The code of one scenario works on `sv[Timer::cur]`; `Timer::with_scenario` sets `cur` for
//! the time of a read. No state moves. A scenario gives what a timer of its corner alone
//! gives, bit for bit.
//!
//! Memory: the graph, the levels, the constraint structure and the packed library of a
//! corner are held once. A state holds the values of one scenario: arrays by vertex and slot,
//! the arc delays, the net loads, the tags and the small tables of the update. A full run
//! does the scenarios in one pass over the levels (`prop::fwd::forward_many`,
//! `prop::bwd::backward_many`): a piece of a level holds as many vertex records as for one
//! scenario, so the peak scratch is bounded by threads times the largest piece, plus the
//! per-level buffers of each scenario and the states.
//!
//! Parallelism: the level tasks of a full run loop over the scenarios inside each task, the
//! placement and the barrier of a level run the scenarios in parallel, and every scenario's
//! result is the one of a run on its own, so the result is identical at any thread count.
//! A sync patches the graph once and the state of every scenario, and an incremental update
//! runs the frontier of each scenario in scenario order; the notes of the scenarios are merged
//! in scenario order.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::constraints::{Constraints, DEFAULT_MODE};
use craft_db::{Corner, Design, ScenarioDef};
use craft_kernel::Job;

use crate::checks::latch::Seeds;
use crate::codes::{IMPLICIT_SCENARIO_MODE, NO_LIBRARY, SCENARIO_MODES, SCENARIO_NO_MODE};
use crate::delay::PackedLib;
use crate::graph::{Graph, Values};
use crate::incr::Pending;
use crate::incr::tag_levels::TagLevels;
use crate::prop::delays::ArcDelays;
use crate::prop::fwd::VFallbacks;
use crate::prop::tags::TagTable;
use crate::prop::{Arr, NetLoad};
use crate::timer::{ClockTimesState, Timer, invariant};
use crate::types::{El, Scenario};

/// The corners and scenarios a timer is built for.
#[derive(Clone, Debug)]
pub(crate) struct Views {
    /// The corners of the design, corner 0 first.
    pub(crate) corners: Vec<Corner>,
    /// The scenarios in declaration order: never empty.
    pub(crate) scenarios: Vec<ScenarioDef>,
}

impl Views {
    /// One corner with the library set `libs` and the one implicit scenario.
    pub(crate) fn single(libs: &craft_db::LibSet) -> Views {
        let arc = Arc::new(libs.clone());
        let corner = Corner::base(&arc);
        let scenarios = vec![ScenarioDef {
            name: DEFAULT_MODE.to_owned(),
            corner: corner.name.clone(),
            mode: DEFAULT_MODE.to_owned(),
            setup: true,
            hold: true,
        }];
        Views {
            corners: vec![corner],
            scenarios,
        }
    }

    /// The views of one scenario in the first corner and the mode `mode`, with the constraints
    /// of that mode, whatever scenarios the design declares: for a query that is made once per
    /// mode.
    ///
    /// # Errors
    /// `TIM0108` without a library set.
    pub(crate) fn of_mode<'a>(
        d: &'a Design,
        mode: &str,
    ) -> Result<(Views, Cow<'a, Constraints>), Diagnostic> {
        if d.libs.is_none() || d.corners.is_empty() {
            return Err(Diagnostic::new(NO_LIBRARY, "the design has no library set"));
        }
        let scenarios = vec![ScenarioDef {
            name: mode.to_owned(),
            corner: d.corners[0].name.clone(),
            mode: mode.to_owned(),
            setup: true,
            hold: true,
        }];
        let cons = if d.constraints.modes().len() <= 1 {
            Cow::Borrowed(&*d.constraints)
        } else {
            Cow::Owned(d.constraints.of_mode(mode))
        };
        Ok((
            Views {
                corners: d.corners.clone(),
                scenarios,
            },
            cons,
        ))
    }

    /// The views of the design `d` and the constraints of the one mode its scenarios are in.
    ///
    /// # Errors
    /// `TIM0108` without a library set. `TIM0802` when no scenario is declared and the
    /// constraint files are in other modes than `default`. `TIM0803` when the scenarios are in
    /// more than one mode.
    pub(crate) fn of_design(d: &Design) -> Result<(Views, Cow<'_, Constraints>), Diagnostic> {
        Views::of_design_in(d, None)
    }

    /// [`Views::of_design`] for the scenarios of the mode `only` (all the corners the design
    /// declares for it), when it is given: for a design whose scenarios are in several modes.
    /// With no scenario declared, the implicit scenario is of that mode.
    ///
    /// # Errors
    /// As [`Views::of_design`]; `TIM0820` when the design has no such mode.
    pub(crate) fn of_design_in<'a>(
        d: &'a Design,
        only: Option<&str>,
    ) -> Result<(Views, Cow<'a, Constraints>), Diagnostic> {
        if d.libs.is_none() || d.corners.is_empty() {
            return Err(Diagnostic::new(NO_LIBRARY, "the design has no library set"));
        }
        let modes = d.constraints.modes();
        if only.is_none()
            && d.scenarios.is_empty()
            && modes.len() > 1
            && !modes.contains(&DEFAULT_MODE)
        {
            return Err(Diagnostic::new(
                IMPLICIT_SCENARIO_MODE,
                format!(
                    "no scenario is declared and no constraint file is in the mode `{DEFAULT_MODE}` \
                     (modes: {}); declare the scenarios",
                    modes.join(", ")
                ),
            ));
        }
        let mut scenarios =
            craft_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
        if let Some(m) = only {
            if d.scenarios.is_empty()
                && (modes.contains(&m) || (modes.is_empty() && m == DEFAULT_MODE))
            {
                m.clone_into(&mut scenarios[0].mode);
            }
            scenarios.retain(|s| s.mode == m);
            if scenarios.is_empty() {
                let mut have: Vec<&str> = if d.scenarios.is_empty() {
                    modes.clone()
                } else {
                    d.scenarios.iter().map(|s| s.mode.as_str()).collect()
                };
                have.dedup();
                return Err(Diagnostic::new(
                    SCENARIO_NO_MODE,
                    format!(
                        "the design has no scenario in the mode `{m}` (modes of its scenarios: {})",
                        have.join(", ")
                    ),
                ));
            }
        }
        let mode = scenarios[0].mode.clone();
        if let Some(other) = scenarios.iter().find(|s| s.mode != mode) {
            return Err(Diagnostic::new(
                SCENARIO_MODES,
                format!(
                    "scenario {} is in the mode {} and scenario {} in the mode {}; one timer \
                     times the scenarios of one mode",
                    scenarios[0].name, mode, other.name, other.mode
                ),
            ));
        }
        // One mode: its files only. With one mode in all, that is every file, as it was.
        let cons = if modes.len() <= 1 {
            Cow::Borrowed(&*d.constraints)
        } else {
            Cow::Owned(d.constraints.of_mode(&mode))
        };
        Ok((
            Views {
                corners: d.corners.clone(),
                scenarios,
            },
            cons,
        ))
    }

    /// The index of the corner of scenario `s`.
    ///
    /// # Errors
    /// `TIM0001` when the scenario names a corner the design does not have: the database
    /// checks that a scenario names a corner, so this is an invariant.
    pub(crate) fn corner_of(&self, s: &ScenarioDef) -> Result<usize, Diagnostic> {
        self.corners
            .iter()
            .position(|c| c.name == s.corner)
            .ok_or_else(|| {
                invariant(format!(
                    "scenario {} names the corner {}, which the design does not have",
                    s.name, s.corner
                ))
            })
    }
}

/// The state of one scenario: everything the timer holds per scenario. The fields are
/// independent, so a pass can borrow them one by one (`let ScenarioState { vals, tags, .. } =
/// &mut sv[s]`), and the states of two scenarios are disjoint elements of `Timer::sv`
/// (`iter_mut`, `split_at_mut`), so level tasks can run over `sv` in parallel.
pub(crate) struct ScenarioState {
    pub(crate) lib: Arc<PackedLib>,
    pub(crate) loads: Vec<NetLoad>,
    pub(crate) ct: crate::prop::clock::ClockTimes,
    pub(crate) clock_times: ClockTimesState,
    pub(crate) vals: Values,
    pub(crate) tags: TagTable,
    pub(crate) arc_delay: ArcDelays,
    pub(crate) init: Vec<Vec<(usize, Arr)>>,
    pub(crate) v_dropped: Vec<bool>,
    pub(crate) v_fallbacks: BTreeMap<u32, VFallbacks>,
    pub(crate) tag_levels: TagLevels,
    pub(crate) pending: Pending,
    pub(crate) figures: crate::figures::Figures,
    pub(crate) seeds: Seeds,
    pub(crate) latch_rounds: u32,
    /// How the last time borrowing iteration went, when it settled with no clip and no stop and
    /// nothing has changed the seeds since; `None` while one runs or after one that failed
    /// (`incr::latch_fast`).
    pub(crate) latch_trace: Option<crate::incr::latch_fast::LatchTrace>,
    /// The vertices the edits since the last settle changed the inputs of (the vertices marked
    /// for the forward pass, and the data pins of the endpoints marked), as of the sync: they
    /// stay after a partial pass took them out of the frontier.
    pub(crate) latch_start: BTreeSet<u32>,
    /// The data pins of latches the forward pass computed since the last settle.
    pub(crate) latch_seen: BTreeSet<u32>,
    /// The output pins of latches whose borrow moved since the last `DrcReady::take_latch_moves`
    /// (the data-to-output arc reads the held slew and the tags of the borrow, so the slew of
    /// the output and of what it drives can change with no change of a net or of the slew at the
    /// data pin). At most one entry per latch output.
    pub(crate) latch_moved: std::sync::Mutex<BTreeSet<u32>>,
    pub(crate) unsettled: Vec<u32>,
    pub(crate) clipped: Vec<u32>,
    pub(crate) untimed: Vec<u32>,
    /// The notes of the values, as of the last [`Timer::settle_notes`].
    pub(crate) notes: Vec<Diagnostic>,
    /// The values changed since `notes` were made: the next reader makes them again.
    pub(crate) notes_stale: bool,
    pub(crate) path_notes: Vec<Diagnostic>,
    pub(crate) stale: bool,
    /// The clock times were refreshed (`Timer::settle_clock_times`) and no value was read
    /// since: a second refresh would pay a pre-pass for each edit, so it makes the scenario
    /// stale instead.
    pub(crate) clock_unread: bool,
    /// The full runs of this scenario so far.
    pub(crate) runs: u64,
    /// The comparison of the one move a sync saw committed, made when the update ends: of
    /// this scenario's values only.
    pub(crate) cone_check: Option<crate::incr::cone::ConeCheck>,
}

impl ScenarioState {
    /// A state with nothing computed.
    pub(crate) fn new(lib: Arc<PackedLib>, loads: Vec<NetLoad>, graph: &Graph) -> ScenarioState {
        ScenarioState {
            lib,
            loads,
            ct: crate::prop::clock::ClockTimes::default(),
            clock_times: ClockTimesState::OutOfDate,
            vals: Values::new(graph),
            tags: TagTable::new(),
            arc_delay: ArcDelays::default(),
            init: Vec::new(),
            v_dropped: Vec::new(),
            v_fallbacks: BTreeMap::new(),
            tag_levels: TagLevels::default(),
            pending: Pending::default(),
            notes_stale: false,
            figures: crate::figures::Figures::default(),
            seeds: Seeds::new(),
            latch_rounds: 0,
            latch_trace: None,
            latch_start: BTreeSet::new(),
            latch_seen: BTreeSet::new(),
            latch_moved: std::sync::Mutex::new(BTreeSet::new()),
            unsettled: Vec::new(),
            clipped: Vec::new(),
            untimed: Vec::new(),
            notes: Vec::new(),
            path_notes: Vec::new(),
            stale: true,
            clock_unread: false,
            runs: 0,
            cone_check: None,
        }
    }
}

impl Timer {
    /// The scenarios the timer times, in declaration order: the index of a scenario is its
    /// [`Scenario`].
    #[must_use]
    pub fn scenarios(&self) -> &[ScenarioDef] {
        &self.scenarios
    }

    /// The scenarios a query for `sc` and side `el` reads, in scenario order: `sc` itself, or
    /// for [`Scenario::WORST`] the scenarios whose checks include the side (setup for late,
    /// hold for early).
    ///
    /// # Errors
    /// `TIM0001` for a scenario the timer does not have.
    pub(crate) fn scenario_list(
        &self,
        sc: Scenario,
        el: Option<El>,
    ) -> Result<Vec<u16>, Diagnostic> {
        if sc == Scenario::WORST {
            let side = |s: &ScenarioDef| match el {
                Some(El::Late) => s.setup,
                Some(El::Early) => s.hold,
                None => true,
            };
            return Ok((0..self.scenarios.len())
                .filter(|&i| side(&self.scenarios[i]))
                .map(|i| u16::try_from(i).unwrap_or(u16::MAX))
                .collect());
        }
        if usize::from(sc.0) < self.scenarios.len() {
            return Ok(vec![sc.0]);
        }
        let have = self.scenarios.len();
        Err(invariant(if have == 1 {
            format!(
                "scenario {} does not exist; the timer has scenario 0 only",
                sc.0
            )
        } else {
            format!(
                "scenario {} does not exist; the timer has the scenarios 0 to {}",
                sc.0,
                have - 1
            )
        }))
    }

    /// The same as [`Timer::scenario_list`] for a query that does not name a side and
    /// refuses [`Scenario::WORST`]: a minimum over scenarios is not defined for it.
    ///
    /// # Errors
    /// `TIM0001` for `WORST` or a scenario the timer does not have.
    pub(crate) fn one_scenario(&self, sc: Scenario) -> Result<u16, Diagnostic> {
        if sc == Scenario::WORST {
            return Err(invariant(
                "the worst over the scenarios is not defined for this query; name one scenario",
            ));
        }
        self.scenario_list(sc, None).map(|l| l[0])
    }

    /// The notes `pick` takes from each scenario, in scenario order. With more than one scenario
    /// each message starts with the name of its scenario.
    pub(crate) fn merged(&self, pick: impl Fn(&ScenarioState) -> &[Diagnostic]) -> Vec<Diagnostic> {
        if self.sv.len() == 1 {
            return pick(&self.sv[0]).to_vec();
        }
        self.sv
            .iter()
            .zip(&self.scenarios)
            .flat_map(|(st, def)| {
                pick(st).iter().map(move |d| {
                    let mut d = d.clone();
                    d.message = format!("scenario {}: {}", def.name, d.message);
                    d
                })
            })
            .collect()
    }

    /// Runs `f` with scenario `sc` as the one the code of one scenario works on. Nothing moves.
    pub(crate) fn with_scenario<R>(
        &mut self,
        sc: u16,
        f: impl FnOnce(&mut Timer) -> Result<R, Diagnostic>,
    ) -> Result<R, Diagnostic> {
        self.assert_home();
        let i = usize::from(sc);
        if i >= self.sv.len() {
            return Err(invariant(format!("scenario {sc} has no values")));
        }
        self.at(i, f)
    }

    /// Runs `f` with scenario `s` (an index of `sv`) in place and puts the one before back,
    /// also when `f` fails.
    pub(crate) fn at<R>(
        &mut self,
        s: usize,
        f: impl FnOnce(&mut Timer) -> Result<R, Diagnostic>,
    ) -> Result<R, Diagnostic> {
        let mut g = CurGuard::set(self, s);
        f(&mut g)
    }

    /// Checks, in a debug build, that the cursor is at rest: a public `&mut self` entry runs
    /// only when no guard and no readiness token holds the cursor elsewhere.
    #[inline]
    pub(crate) fn assert_home(&self) {
        debug_assert_eq!(
            self.cur, 0,
            "the scenario cursor is not at rest at a public entry"
        );
    }

    /// Brings the values of the scenarios `list` up to date: the stale ones in one full run
    /// (one pass over the levels), the others by the propagation a sync left pending.
    pub(crate) fn ensure_scenarios(&mut self, list: &[u16]) -> Result<(), Diagnostic> {
        let idx: Vec<usize> = list.iter().map(|&s| usize::from(s)).collect();
        self.update_scenarios(&idx, &Job::new(None))
    }

    /// As [`Timer::ensure_scenarios`] for every scenario, with `job`.
    pub(crate) fn update_scenarios(&mut self, list: &[usize], job: &Job) -> Result<(), Diagnostic> {
        self.usable()?;
        if let Some(&s) = list.iter().find(|&&s| s >= self.sv.len()) {
            return Err(invariant(format!("scenario {s} has no values")));
        }
        let stale: Vec<usize> = list.iter().copied().filter(|&s| self.sv[s].stale).collect();
        if !stale.is_empty() {
            self.update_values_of(&stale, job)?;
        }
        for &s in list {
            let was_stale = stale.contains(&s);
            self.at(s, |t| {
                if !was_stale {
                    t.update_pending(job)?;
                }
                t.settle_cone_check(job)
            })?;
        }
        Ok(())
    }
}

/// Holds the scenario cursor of a timer at `s` and puts the one before back when it drops, on
/// every path: a return, an error or an unwinding panic. It derefs to the timer.
pub(crate) struct CurGuard<'a> {
    t: &'a mut Timer,
    old: usize,
}

impl<'a> CurGuard<'a> {
    /// Sets the cursor of `t` to `s`.
    pub(crate) fn set(t: &'a mut Timer, s: usize) -> CurGuard<'a> {
        let old = std::mem::replace(&mut t.cur, s);
        CurGuard { t, old }
    }
}

impl std::ops::Deref for CurGuard<'_> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.t
    }
}

impl std::ops::DerefMut for CurGuard<'_> {
    fn deref_mut(&mut self) -> &mut Timer {
        self.t
    }
}

impl Drop for CurGuard<'_> {
    fn drop(&mut self) {
        self.t.cur = self.old;
    }
}

/// The borrow a readiness guard holds: the timer, exclusively, with its cursor at the scenario
/// of the token. The cursor goes back to 0 when it drops, also when a reader panics, so no later
/// reader sees the scenario of the token. While it lives nothing else can move the cursor.
pub(crate) struct Held<'a> {
    t: &'a mut Timer,
    s: usize,
}

impl<'a> Held<'a> {
    /// Puts the cursor of `t` at `s`.
    pub(crate) fn new(t: &'a mut Timer, s: usize) -> Held<'a> {
        t.cur = s;
        Held { t, s }
    }

    /// The timer for reading and the scenario its cursor is at.
    pub(crate) fn get(&self) -> (&Timer, usize) {
        (self.t, self.s)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.t.cur = 0;
    }
}
