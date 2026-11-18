//! Scenarios in one timer: one graph, one packed library per corner, the constraints of one
//! mode, and the values of each scenario.
//!
//! The timer keeps the values of scenario 0 in its own fields, as it always has. The values of
//! the scenarios 1 and up are parked in lanes. A reader of scenario `i` exchanges the
//! fields with the lane of `i` for the time of the read (`Timer::with_scenario`): the
//! exchange moves pointers only, and the passes and the checks are the ones of one scenario,
//! so a scenario gives what a timer of its corner alone gives, bit for bit.
//!
//! Memory: the graph, the levels, the constraint structure and the packed library of a
//! corner are held once. A lane holds the values of one scenario: arrays by vertex and slot,
//! the arc delays, the net loads, the tags and the small tables of the update. Peak memory of
//! an update is that of one scenario's scratch (the passes run one scenario at a time), so it
//! is bounded by threads times the largest level, as for one scenario, plus the lanes.
//!
//! Parallelism: each pass is parallel over the vertices of a level, as before; the
//! scenarios of a read or an update run one after the other, in scenario order, so the result
//! is identical at any thread count and the notes come in scenario order.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_db::constraints::{Constraints, DEFAULT_MODE};
use sc_db::{Corner, Design, ScenarioDef};

use crate::checks::latch::Seeds;
use crate::codes::{IMPLICIT_SCENARIO_MODE, NO_LIBRARY, SCENARIO_MODES};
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
    pub(crate) fn single(libs: &sc_db::LibSet) -> Views {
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

    /// The views of the design `d` and the constraints of the one mode its scenarios are in.
    ///
    /// # Errors
    /// `TIM0108` without a library set. `TIM0802` when no scenario is declared and the
    /// constraint files are in other modes than `default`. `TIM0803` when the scenarios are in
    /// more than one mode.
    pub(crate) fn of_design(d: &Design) -> Result<(Views, Cow<'_, Constraints>), Diagnostic> {
        if d.libs.is_none() || d.corners.is_empty() {
            return Err(Diagnostic::new(NO_LIBRARY, "the design has no library set"));
        }
        let modes = d.constraints.modes();
        if d.scenarios.is_empty() && modes.len() > 1 && !modes.contains(&DEFAULT_MODE) {
            return Err(Diagnostic::new(
                IMPLICIT_SCENARIO_MODE,
                format!(
                    "no scenario is declared and no constraint file is in the mode `{DEFAULT_MODE}` \
                     (modes: {}); declare the scenarios",
                    modes.join(", ")
                ),
            ));
        }
        let scenarios = sc_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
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

/// The values of one parked scenario: every field of the timer that a scenario owns. The
/// fields have the names and meanings of the fields of [`Timer`].
pub(crate) struct Lane {
    pub(crate) lib: Arc<PackedLib>,
    pub(crate) loads: Vec<NetLoad>,
    pub(crate) ct: crate::prop::clock::ClockTimes,
    pub(crate) clock_times: ClockTimesState,
    pub(crate) vals: Values,
    pub(crate) tags: TagTable,
    pub(crate) arc_delay: ArcDelays,
    pub(crate) init: Vec<Vec<(usize, Arr)>>,
    pub(crate) v_clamped: Vec<u32>,
    pub(crate) v_clamped_ideal: Vec<u32>,
    pub(crate) v_overload: Vec<u32>,
    pub(crate) v_dropped: Vec<bool>,
    pub(crate) v_fallbacks: BTreeMap<u32, VFallbacks>,
    pub(crate) tag_levels: TagLevels,
    pub(crate) pending: Pending,
    pub(crate) figures: crate::figures::Figures,
    pub(crate) seeds: Seeds,
    pub(crate) latch_rounds: u32,
    pub(crate) unsettled: Vec<u32>,
    pub(crate) clipped: Vec<u32>,
    pub(crate) untimed: Vec<u32>,
    pub(crate) notes: Vec<Diagnostic>,
    pub(crate) path_notes: Vec<Diagnostic>,
    pub(crate) stale: bool,
    /// The loads and the value arrays are of an older graph: make them again before use.
    pub(crate) rebuild: bool,
}

/// The parked lanes: scenario `i + 1` is `0[i]`. A lane is taken out while it is in use.
#[derive(Default)]
pub(crate) struct Lanes(pub(crate) Vec<Option<Lane>>);

impl Lane {
    /// A lane with nothing computed.
    pub(crate) fn new(lib: Arc<PackedLib>, loads: Vec<NetLoad>, graph: &Graph) -> Lane {
        Lane {
            lib,
            loads,
            ct: crate::prop::clock::ClockTimes::default(),
            clock_times: ClockTimesState::OutOfDate,
            vals: Values::new(graph),
            tags: TagTable::new(),
            arc_delay: ArcDelays::default(),
            init: Vec::new(),
            v_clamped: Vec::new(),
            v_clamped_ideal: Vec::new(),
            v_overload: Vec::new(),
            v_dropped: Vec::new(),
            v_fallbacks: BTreeMap::new(),
            tag_levels: TagLevels::default(),
            pending: Pending::default(),
            figures: crate::figures::Figures::default(),
            seeds: Seeds::new(),
            latch_rounds: 0,
            unsettled: Vec::new(),
            clipped: Vec::new(),
            untimed: Vec::new(),
            notes: Vec::new(),
            path_notes: Vec::new(),
            stale: true,
            rebuild: false,
        }
    }

    /// Exchanges the fields of this lane with those of `t`.
    pub(crate) fn swap(&mut self, t: &mut Timer) {
        use std::mem::swap;
        swap(&mut self.lib, &mut t.lib);
        swap(&mut self.loads, &mut t.loads);
        swap(&mut self.ct, &mut t.ct);
        swap(&mut self.clock_times, &mut t.clock_times);
        swap(&mut self.vals, &mut t.vals);
        swap(&mut self.tags, &mut t.tags);
        swap(&mut self.arc_delay, &mut t.arc_delay);
        swap(&mut self.init, &mut t.init);
        swap(&mut self.v_clamped, &mut t.v_clamped);
        swap(&mut self.v_clamped_ideal, &mut t.v_clamped_ideal);
        swap(&mut self.v_overload, &mut t.v_overload);
        swap(&mut self.v_dropped, &mut t.v_dropped);
        swap(&mut self.v_fallbacks, &mut t.v_fallbacks);
        swap(&mut self.tag_levels, &mut t.tag_levels);
        swap(&mut self.pending, &mut t.pending);
        swap(&mut self.figures, &mut t.figures);
        swap(&mut self.seeds, &mut t.seeds);
        swap(&mut self.latch_rounds, &mut t.latch_rounds);
        swap(&mut self.unsettled, &mut t.unsettled);
        swap(&mut self.clipped, &mut t.clipped);
        swap(&mut self.untimed, &mut t.untimed);
        swap(&mut self.notes, &mut t.notes);
        swap(&mut self.path_notes, &mut t.path_notes);
        swap(&mut self.stale, &mut t.stale);
        swap(&mut self.rebuild, &mut t.lane_rebuild);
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

    /// Runs `f` with the values of scenario `sc` in place of those of scenario 0, and puts
    /// them back after, also when `f` fails. The arrays are exchanged, not copied.
    pub(crate) fn with_scenario<R>(
        &mut self,
        sc: u16,
        f: impl FnOnce(&mut Timer) -> Result<R, Diagnostic>,
    ) -> Result<R, Diagnostic> {
        if sc == 0 {
            return f(self);
        }
        if self.lane_in {
            return Err(invariant(
                "a scenario was read while another one was in place",
            ));
        }
        let i = usize::from(sc) - 1;
        let mut lane = self
            .lanes
            .0
            .get_mut(i)
            .and_then(Option::take)
            .ok_or_else(|| invariant(format!("scenario {sc} has no values")))?;
        lane.swap(self);
        self.lane_in = true;
        self.refresh_lane();
        let r = f(self);
        self.lane_in = false;
        lane.swap(self);
        self.lanes.0[i] = Some(lane);
        r
    }

    /// Makes the loads and the arrays of the scenario in place again when a sync, a renumbering
    /// or an edit of the graph left them of an older graph.
    fn refresh_lane(&mut self) {
        if !self.lane_rebuild {
            return;
        }
        let nn = self.graph.nets.driver.len();
        let (graph, lib, res, info) = (&self.graph, &self.lib, &self.res, &self.info);
        self.loads = sc_kernel::map_range(nn, |n| crate::timer::net_load(graph, lib, res, info, n));
        self.vals = Values::new(&self.graph);
        self.v_clamped.clear();
        self.v_clamped_ideal.clear();
        self.v_overload.clear();
        self.v_dropped.clear();
        self.v_fallbacks.clear();
        self.stale = true;
        self.lane_rebuild = false;
    }

    /// Marks the values of every scenario but 0 as of an older graph: the next read makes
    /// them again.
    pub(crate) fn invalidate_lanes(&mut self) {
        for l in self.lanes.0.iter_mut().flatten() {
            l.rebuild = true;
            l.stale = true;
        }
    }

    /// Brings the values of the scenarios `list` up to date.
    pub(crate) fn ensure_scenarios(&mut self, list: &[u16]) -> Result<(), Diagnostic> {
        for &s in list {
            self.with_scenario(s, Timer::ensure)?;
        }
        Ok(())
    }
}
