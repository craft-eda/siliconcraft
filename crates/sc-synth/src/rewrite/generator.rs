//! Generators of a round: where it starts, how far its regions grow and how one is covered.
//!
//! [`RemapGenerator`] is the remap of the epsilon-critical region (Singh et al. 1988): the gates
//! within epsilon of the worst slack, grown by the halo, covered for delay and then for area
//! under the required times (Kukimoto et al. 1998), with cells that have two outputs as
//! candidates beside single-output cells; or the area recovery under required times (Chen and
//! Chu 2004): the gates the critical set leaves out, never a cell with two outputs, no halo.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, ModuleId};
use sc_db::library::PinDirection;
use sc_db::{Design, MasterRef};

use crate::net_region::{GateInst, NetRegion};
use crate::{
    Critical, MapOpts, MatchLib, ModuleTimes, RegionCover, RegionRun, TimerError, cover_region,
    critical_epsilon,
};

/// What a generator makes of one region ([`RegionGenerator::choose`]).
pub enum Choice {
    /// The cover of the region as it was read.
    Same(RegionCover),
    /// The region is left as it is, for the reason named.
    Skip(&'static str),
    /// Another subject for the outputs of the region: the same function on the same leaves and
    /// output nets, and its cover, and the name of the candidate.
    Other(Box<Candidate>),
}

/// A candidate subject of a region, with its cover.
pub struct Candidate {
    /// The region with the candidate's nodes: the leaves and the output nets of the region read.
    pub region: NetRegion,
    /// The cover of the candidate.
    pub cover: RegionCover,
    /// The candidate's name.
    pub name: String,
}

/// How a scoped round chooses its seeds and covers its regions. This is the region path of
/// the timing remap, not the plug-in interface of a later window engine.
pub trait RegionGenerator: Sync {
    /// The seeds of the round per module, in the order of `gates`, and the notes of choosing
    /// them. `slack_ps` is the slack of each gate in module, then instance order; `worst` is
    /// the least finite one.
    fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>);
    /// The levels of fan-in gates the regions grow by.
    fn halo(&self) -> u32;
    /// Whether gates that read the same two nets belong to one region (a cover with groups
    /// puts a cell with two outputs back only when both roots are in the region).
    fn siblings(&self) -> bool {
        false
    }
    /// Whether a region whose cover is not smaller than its cells is left as it is (a rewrite
    /// for area never makes a region bigger).
    fn shrink_only(&self) -> bool {
        false
    }
    /// The regions of the round, when the generator gives them itself: never grown and never cut
    /// by cost. `None` grows the seeds by the halo and cuts them by cost.
    fn regions(
        &self,
        _d: &Design,
        _seeds: &[(ModuleId, Vec<InstId>)],
    ) -> Option<Vec<(ModuleId, Vec<InstId>)>> {
        None
    }
    /// What becomes of one region: by default its cover ([`RegionGenerator::rewrite`]).
    ///
    /// # Errors
    /// The errors of `cover_region`.
    fn choose(
        &self,
        _d: &Design,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
    ) -> Result<Choice, Diagnostic> {
        self.rewrite(r, times, lib, opts).map(Choice::Same)
    }
    /// The cover of one region.
    ///
    /// # Errors
    /// The errors of `cover_region`.
    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
    ) -> Result<RegionCover, Diagnostic>;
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
    /// The name of the timing model, for the note of the epsilon.
    pub model: String,
    /// The measured timer error of the model, when there is one.
    pub measured: Option<TimerError>,
}

impl Selector {
    /// The selector for the worst slack `worst`, and the note about its epsilon. A worst slack
    /// that is met picks no gate and has no epsilon.
    ///
    /// # Panics
    /// On a mode the knob registry does not allow.
    #[must_use]
    pub fn critical(&self, worst: Option<f64>) -> (Critical, Option<Diagnostic>) {
        let mut note = None;
        let epsilon = match (self.mode.as_str(), worst) {
            ("wns_range", Some(wns)) if wns < 0.0 => {
                let (eps, n) = critical_epsilon(
                    wns,
                    self.range,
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
}

impl<'a> RemapGenerator<'a> {
    /// The remap of the critical region.
    #[must_use]
    pub fn critical(run: RegionRun<'a>, select: Selector, halo: u32) -> Self {
        RemapGenerator {
            run,
            select,
            scope: Scope::Critical { halo },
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
        }
    }
}

impl RegionGenerator for RemapGenerator<'_> {
    fn seeds(
        &self,
        d: &Design,
        gates: &[(ModuleId, Vec<GateInst>)],
        slack_ps: &[f64],
        worst: Option<f64>,
    ) -> (Vec<Vec<InstId>>, Vec<Diagnostic>) {
        let (critical, note) = self.select.critical(worst);
        let picked = critical.pick(slack_ps, &flat_ids(gates));
        let mut at = 0;
        let mut out = Vec::with_capacity(gates.len());
        for (_, g) in gates {
            out.push(match &self.scope {
                Scope::Critical { .. } => g
                    .iter()
                    .enumerate()
                    .filter(|(k, _)| picked[at + k])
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
        (out, note.into_iter().collect())
    }

    fn halo(&self) -> u32 {
        match self.scope {
            Scope::Critical { halo } => halo,
            Scope::Area { .. } => 0,
        }
    }

    fn siblings(&self) -> bool {
        match self.scope {
            Scope::Critical { .. } => false,
            Scope::Area { two_outputs, .. } => two_outputs,
        }
    }

    fn shrink_only(&self) -> bool {
        match self.scope {
            Scope::Critical { .. } => false,
            Scope::Area { shrink_only, .. } => shrink_only,
        }
    }

    fn rewrite(
        &self,
        r: &NetRegion,
        times: &ModuleTimes,
        lib: &MatchLib,
        opts: &MapOpts,
    ) -> Result<RegionCover, Diagnostic> {
        cover_region(
            &r.ir, r.module, &r.nets, &r.region, &r.outputs, times, lib, opts, &self.run,
        )
    }
}
