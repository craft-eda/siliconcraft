//! Generators of a round: where it starts, how far its regions grow and how one is covered.
//!
//! [`RemapGenerator`] is the remap of the epsilon-critical region (Singh et al. 1988): the gates
//! within epsilon of the worst slack, grown by the halo, covered for delay and then for area
//! under the required times (Kukimoto et al. 1998), with cells that have two outputs as
//! candidates beside single-output cells; or the area recovery under required times (Chen and
//! Chu 2004): the gates the critical set leaves out, never a cell with two outputs, no halo.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, ModuleId};
use craft_db::library::PinDirection;
use craft_db::{Design, MasterRef};

use crate::codes::{SYN0401, SYN0405, SYN0407};
use crate::map::decompose::{Decompose, Decomposed, decompose, worst_slack};
use crate::net_region::{GateInst, NetRegion};
use crate::{
    BandIn, Critical, Fs, GroupMargin, MapOpts, MatchLib, ModuleTimes, RegionCover, RegionRun,
    TimerError, cover_region, critical_band_ps, critical_epsilon,
};

/// What the generator made of one region.
pub(super) enum Rewritten {
    /// Its cover.
    Covered(Covered),
    /// No usable cell covers a node of the region (the diagnostic of the cover: `SYN0401`,
    /// `SYN0405` or `SYN0407`), and the generator leaves such a region as it is.
    Uncovered(Diagnostic),
}

/// Whether `d` says that no cell the mapping may choose implements a node: no cell at all
/// (`SYN0401`), only cells that may not be chosen (`SYN0405`) or only cells kept out for
/// their special purpose (`SYN0407`).
fn no_usable_cell(d: &Diagnostic) -> bool {
    [SYN0401, SYN0405, SYN0407]
        .iter()
        .any(|c| c.as_str() == d.code().as_str())
}

/// The cover of one region and the form of the region it was made for.
pub(super) struct Covered {
    pub(super) cover: RegionCover,
    /// The arrival-driven form of the region whose cover won; `None` for the cover of the
    /// region as the netlist has it.
    pub(super) form: Option<Box<Decomposed>>,
    /// Whether an arrival-driven form of the region was made and has a node no usable cell
    /// covers, and the cover is that of the region as the netlist has it.
    pub(super) form_uncovered: bool,
}

/// How the critical gates are picked: the knobs `map.critical*` and what the epsilon of
/// `wns_range` is read from.
#[derive(Clone, Debug)]
pub struct Selector {
    /// `map.critical`.
    pub mode: String,
    /// `map.critical_slack`.
    pub slack_ps: f64,
    /// `map.critical_percent`.
    pub percent: f64,
    /// `map.critical_range`.
    pub range: f64,
    /// Whether `map.critical_range` was given.
    pub range_given: bool,
    /// `map.critical_narrow`.
    pub narrow: f64,
    /// The name of the timing model, for the note of the epsilon.
    pub model: String,
    /// The measured timer error of the model, when there is one.
    pub measured: Option<TimerError>,
}

impl Selector {
    /// The selector for the worst slack `worst`, and the note about its epsilon. `path_ps` is
    /// the delay of the worst path, which the epsilon of `wns_range` is a share of
    /// (`critical_epsilon`), doubled `widened` times (`Rounds::widened` of the round driver). A
    /// worst slack that is met picks no gate and has no epsilon.
    ///
    /// # Panics
    /// On a mode the knob registry does not allow.
    #[must_use]
    pub fn critical(
        &self,
        worst: Option<f64>,
        path_ps: Option<f64>,
        widened: u32,
    ) -> (Critical, Option<Diagnostic>) {
        let mut note = None;
        let epsilon = match (self.mode.as_str(), worst, path_ps) {
            ("wns_range", Some(wns), Some(path)) if wns < 0.0 => {
                let (eps, n) = critical_epsilon(
                    BandIn {
                        path_ps: path,
                        wns_ps: wns,
                        range: self.range,
                        narrow: self.narrow,
                        widened,
                    },
                    self.range_given,
                    self.measured.as_ref(),
                    &self.model,
                );
                note = n;
                eps
            }
            _ => 0.0,
        };
        #[allow(
            clippy::expect_used,
            reason = "the knob registry keeps map.critical to its values"
        )]
        let c = Critical::from_knobs(&self.mode, self.slack_ps, epsilon, self.percent)
            .expect("a selector of the knob");
        (c, note)
    }
}

/// Whether the cell of `i` has more than one output pin.
fn two_outputs(d: &Design, i: InstId) -> bool {
    let (MasterRef::LibCell(c), Some(libs)) = (*d.insts.master.get(i.raw()), d.libs.as_deref())
    else {
        return false;
    };
    libs.master(c)
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count()
        > 1
}

fn flat_ids(gates: &[(ModuleId, Vec<GateInst>)]) -> Vec<u32> {
    gates
        .iter()
        .flat_map(|(_, g)| g.iter().map(|x| x.inst.raw()))
        .collect()
}

/// The seeds of a round ([`RemapGenerator::seeds`]).
pub(super) struct Seeds {
    /// The seeds per module, in the order of the gates.
    pub(super) modules: Vec<Vec<InstId>>,
    /// The notes of choosing them.
    pub(super) notes: Vec<Diagnostic>,
    /// The rule of the covers of the round for the cells with two outputs and one drive: the
    /// width of the range of [`RemapGenerator::guarding_groups`], `None` without the rule.
    pub(super) group_margin: Option<GroupMargin>,
}

/// Which gates a remap starts from.
enum Scope<'a> {
    /// The gates `select` picks grown by `halo`; the delay cover and then the area cover under
    /// the required times, with groups. The caller sizes what the round touched.
    Critical { halo: u32 },
    /// The gates the selector leaves out (the ones in `only` when given), halo 0, no sizing.
    /// With `shrink_only` a region whose cover is not smaller than its cells is left as it is.
    /// With `two_outputs` the cells with two outputs are seeds too and `run.groups` lets the
    /// cover put them back. The seeds are instances: a cell with two outputs is one gate, so
    /// it is one seed and a region takes it whole (the splice deletes it once). Without it a
    /// cell with two outputs is never taken.
    Area {
        only: Option<&'a BTreeSet<InstId>>,
        two_outputs: bool,
        shrink_only: bool,
    },
}

/// The timing remap: the first generator of the engine.
pub struct RemapGenerator<'a> {
    run: RegionRun<'a>,
    select: Selector,
    scope: Scope<'a>,
    /// The arrival-driven decomposition of a region before its cover; off unless asked for.
    decompose: Option<Decompose>,
    /// Whether a region with a node no usable cell covers is left as it is; off unless asked
    /// for.
    leave_uncovered: bool,
    /// The fault of the tests: an arrival-driven form is taken when the worst output slack of
    /// its cover is lower, not higher. Off in a normal build.
    worse_form: bool,
    /// The critical range that takes no cell with two outputs; off unless asked for.
    guard: Option<GroupRange>,
}

/// The critical range of a round in which no cell with two outputs is left
/// (`map.multi_output_critical`): the band of [`critical_band_ps`] for the shares
/// `map.critical_range` and `map.critical_narrow` of the delay of the worst path, the rule of
/// the critical band of the remap.
///
/// The rule is for the cells with two outputs and one drive
/// ([`MatchLib::multi_one_drive`]): no step after the cover can size such a cell. A cell
/// whose family has another drive is left to the cover and to the sizing, as without the
/// rule.
///
/// In a round with a worst slack below zero the range is `width` ps wide
/// ([`GroupRange::width_ps`]). A cell of the rule whose slack is below zero and within the
/// width of the worst slack is a seed of the round beside the gates the selector picks. The
/// covers of the round take such a cell only at a root that keeps the width as slack
/// (`RegionRun::group_margin`), never in the delay pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroupRange {
    /// The share of the delay of the worst path.
    pub share: f64,
    /// The share of that delay below which a worst slack halves the range
    /// (`map.critical_narrow`).
    pub narrow: f64,
    /// The fault of the tests: the rule holds for every cell with two outputs, whatever its
    /// family. Off in a normal build.
    pub any_family: bool,
    /// The fault of the tests: the rule picks no seed, so a cell of the rule goes only where
    /// the selector picks it. Off in a normal build.
    pub no_seeds: bool,
}

impl GroupRange {
    /// The width of the range in ps for the worst slack `worst` of a round and the delay
    /// `path_ps` of its worst path; 0 for a worst slack that is met.
    #[must_use]
    pub fn width_ps(&self, worst: Option<f64>, path_ps: Option<f64>) -> f64 {
        match (worst, path_ps) {
            (Some(wns), Some(path)) if wns < 0.0 => {
                critical_band_ps(self.share, self.narrow, path, wns)
                    .0
                    .max(0.0)
            }
            _ => 0.0,
        }
    }
}

impl<'a> RemapGenerator<'a> {
    /// The same generator, which leaves a region as it is when no usable cell covers a node
    /// of it (`SYN0437`), where the cover would fail the round. For a pass on a netlist that
    /// is legal as it is: a cell of the region may have a function no single usable cell has
    /// (one output of a half adder cell in a library with no XOR cell). The synthesis remap
    /// does not ask for it.
    #[must_use]
    pub fn leaving_uncovered(mut self, on: bool) -> Self {
        self.leave_uncovered = on;
        self
    }

    /// The same generator with the arrival-driven decomposition `how` of each region
    /// (`map/decompose.rs`): a region whose cover misses a required time is also covered in
    /// each form `how` has (`Decompose::forms`), and the cover with the highest worst output
    /// slack by the cover's own times is taken; of equal ones the form of the netlist, then the
    /// earlier form.
    #[must_use]
    pub fn decomposing(mut self, how: Option<Decompose>) -> Self {
        self.decompose = how;
        self
    }

    /// The same generator with the critical range `range` for the cells with two outputs
    /// ([`GroupRange`]); `None` is the generator without the rule.
    #[must_use]
    pub fn guarding_groups(mut self, range: Option<GroupRange>) -> Self {
        self.guard = range;
        self
    }

    /// The same generator with the fault of the tests: an arrival-driven form is taken when
    /// the worst output slack of its cover is lower than that of the covers before it.
    #[cfg(feature = "testing")]
    #[must_use]
    pub fn taking_the_worse_form(mut self, on: bool) -> Self {
        self.worse_form = on;
        self
    }

    /// The remap of the critical region.
    #[must_use]
    pub fn critical(run: RegionRun<'a>, select: Selector, halo: u32) -> Self {
        RemapGenerator {
            run,
            select,
            scope: Scope::Critical { halo },
            decompose: None,
            leave_uncovered: false,
            worse_form: false,
            guard: None,
        }
    }

    /// The area recovery.
    #[must_use]
    pub fn area(
        run: RegionRun<'a>,
        select: Selector,
        only: Option<&'a BTreeSet<InstId>>,
        two_outputs: bool,
        shrink_only: bool,
    ) -> Self {
        RemapGenerator {
            run,
            select,
            scope: Scope::Area {
                only,
                two_outputs,
                shrink_only,
            },
            decompose: None,
            leave_uncovered: false,
            worse_form: false,
            guard: None,
        }
    }
}

impl RemapGenerator<'_> {
    /// The seeds of the round per module, in the order of `gates`, and the notes of choosing
    /// them. `slack_ps` is the slack of each gate in module, then instance order; `worst` is
    /// the least finite one and `path_ps` the delay of the worst path; the band of
    /// `wns_range` is doubled `widened` times.
    pub(super) fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        (worst, path_ps): (Option<f64>, Option<f64>),
        widened: u32,
        lib: &MatchLib,
    ) -> Seeds {
        let (critical, note) = self.select.critical(worst, path_ps, widened);
        let width_ps = self.guard.map(|g| g.width_ps(worst, path_ps));
        // A round with no range (a worst slack that is met) has no rule.
        let any_family = self.guard.is_some_and(|g| g.any_family);
        let margin = width_ps
            .filter(|w| *w > 0.0)
            .and_then(crate::fs_of_ps)
            .map(|margin| GroupMargin { margin, any_family });
        // A cell with two outputs inside the range: below zero and within the width of the
        // worst slack.
        let seeding = self.guard.is_some_and(|g| !g.no_seeds);
        let in_range = |s: f64| {
            seeding
                && matches!((width_ps, worst), (Some(w), Some(wns)) if s.is_finite() && s < 0.0 && s <= wns + w)
        };
        // A cell of the rule: two outputs and, unless the fault is set, one drive.
        let of_rule = |i: InstId| match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(_) if any_family => self::two_outputs(d, i),
            MasterRef::LibCell(c) => lib.multi_one_drive(c),
            MasterRef::Module(_) => false,
        };
        let picked = critical.pick(slack_ps, &flat_ids(gates));
        let mut at = 0;
        let mut out = Vec::with_capacity(gates.len());
        for (_, g) in gates {
            out.push(match &self.scope {
                Scope::Critical { .. } => g
                    .iter()
                    .enumerate()
                    .filter(|(k, x)| {
                        picked[at + k] || (in_range(slack_ps[at + k]) && of_rule(x.inst))
                    })
                    .map(|(_, x)| x.inst)
                    .collect(),
                Scope::Area {
                    only, two_outputs, ..
                } => g
                    .iter()
                    .enumerate()
                    .filter(|(k, x)| {
                        !picked[at + k]
                            && (*two_outputs || !self::two_outputs(d, x.inst))
                            && only.is_none_or(|o| o.contains(&x.inst))
                    })
                    .map(|(_, x)| x.inst)
                    .collect(),
            });
            at += g.len();
        }
        Seeds {
            modules: out,
            notes: note.into_iter().collect(),
            group_margin: margin,
        }
    }

    /// The levels of fan-in gates the regions grow by.
    pub(super) fn halo(&self) -> u32 {
        match self.scope {
            Scope::Critical { halo } => halo,
            Scope::Area { .. } => 0,
        }
    }

    /// Whether gates that read the same two nets belong to one region (a cover with groups
    /// puts a cell with two outputs back only when both roots are in the region).
    pub(super) fn siblings(&self) -> bool {
        match self.scope {
            Scope::Critical { .. } => false,
            Scope::Area { two_outputs, .. } => two_outputs,
        }
    }

    /// Whether a region whose cover is not smaller than its cells is left as it is (a rewrite
    /// for area never makes a region bigger).
    pub(super) fn shrink_only(&self) -> bool {
        match self.scope {
            Scope::Critical { .. } => false,
            Scope::Area { shrink_only, .. } => shrink_only,
        }
    }

    /// The cover of one region: of the form the netlist has, or of one of its arrival-driven
    /// forms when the generator decomposes and that cover is better. The forms are covered
    /// only when the first cover misses a required time, and the cover of a form is taken only
    /// when its worst output slack is higher than that of every cover before it, each by its
    /// own times: a decomposition can also lose, and a region that meets its times keeps its
    /// form.
    ///
    /// A generator that leaves uncovered regions gives `Rewritten::Uncovered` for a region
    /// whose own form has a node no usable cell covers; an arrival-driven form with such a
    /// node is left out, and the region is counted when its own form is then the cover.
    ///
    /// # Errors
    /// The errors of `cover_region` and of `decompose`.
    pub(super) fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
        group_margin: Option<GroupMargin>,
    ) -> Result<Rewritten, Diagnostic> {
        let run = RegionRun {
            group_margin,
            ..self.run
        };
        let cover = match cover_region(
            &r.ir, r.module, &r.nets, &r.region, &r.outputs, times, lib, opts, &run,
        ) {
            Ok(c) => c,
            Err(d) if self.leave_uncovered && no_usable_cell(&d) => {
                return Ok(Rewritten::Uncovered(d));
            }
            Err(d) => return Err(d),
        };
        let plain = Covered {
            cover,
            form: None,
            form_uncovered: false,
        };
        self.decomposed(r, times, lib, opts, &run, plain)
            .map(Rewritten::Covered)
    }

    /// The cover `plain` of the region, or the cover of one of its arrival-driven forms when
    /// the generator decomposes and that cover is better.
    fn decomposed(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
        run: &RegionRun<'_>,
        plain: Covered,
    ) -> Result<Covered, Diagnostic> {
        let Some(how) = self.decompose else {
            return Ok(plain);
        };
        let Some(base) = worst_slack(&plain.cover, times, &r.outputs).filter(|s| *s < 0) else {
            return Ok(plain);
        };
        let (mut best, mut best_slack, mut uncovered) = (plain, base, false);
        for form in how.forms() {
            let Some(form) = decompose(r, times, how, form)? else {
                continue;
            };
            let cover = match cover_region(
                &form.ir,
                r.module,
                &form.nets,
                &form.region,
                &form.outputs,
                &form.times,
                lib,
                opts,
                run,
            ) {
                Ok(c) => c,
                // The form of the netlist has a cover and this form has none: it is left out.
                Err(d) if self.leave_uncovered && no_usable_cell(&d) => {
                    uncovered = true;
                    continue;
                }
                Err(d) => return Err(d),
            };
            let slack = worst_slack(&cover, &form.times, &form.outputs);
            let wins = |s: Fs| {
                if self.worse_form {
                    s < best_slack
                } else {
                    s > best_slack
                }
            };
            if let Some(s) = slack.filter(|s| wins(*s)) {
                best_slack = s;
                best = Covered {
                    cover,
                    form: Some(Box::new(form)),
                    form_uncovered: false,
                };
            }
        }
        best.form_uncovered = uncovered && best.form.is_none();
        Ok(best)
    }
}
