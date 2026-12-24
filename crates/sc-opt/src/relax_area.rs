//! `relax_area` as a pass of the runner on a [`BitSubject`]: where a trial map shows slack, the
//! area forms run (knobs `logic_opt.relax_area` and `logic_opt.relax_area_margin`).
//!
//! The stage `logic_opt` runs the pass last, after the default pipeline, and refuses a pipeline
//! that names it anywhere else (`SYN0940`): the second run numbers its commands on after the
//! first one, which is unique only when no entry follows the pass. The pass is one unit:
//! - the checks before the trial: a design with no region that [`DissolveAdders`] ends and no
//!   `fx` that the don't-care step would change has nothing to apply (`SYN0939`), and a design
//!   whose constraints have no clock has no period to take the margin from (`SYN0938`). Both
//!   make no trial map. Whether an endpoint is timed is known only from the timer, so a design
//!   with no timed endpoint pays for the trial and gets `SYN0937`;
//! - the trial: it maps the Bit IR once in a fork of the database (`crate::trial_map::trial`,
//!   the trial of the stage `datapath`) and times it with the constraints of the design. The
//!   slack is the worst slack of the endpoints of the timer of the trial (`GainView::figures`),
//!   and of the timer of each unit when the trial is timed as units. It is never a number that
//!   is not a number: an endpoint with no slack is not in the figure;
//! - the decision ([`decide`]): the worst slack must be at least `logic_opt.relax_area_margin`
//!   of the clock period. The period is the longest period of the clocks of the constraints
//!   (`crate::engine::legacy::longest_period`): the timer view gives no period for the
//!   capture clock of one endpoint without a walk of every endpoint, and the gate needs a slack
//!   of at least the margin times the period, so the longest period asks for the most slack,
//!   which is the strict choice (the least period would be lenient for an endpoint of a slower
//!   clock). A design with no timed endpoint or with no clock gets a note and no change;
//! - the area forms, only when the gate passes: [`DissolveAdders`] ends the adder and carry
//!   regions with an operand that is all constant, then the commands that the caller gave as the
//!   script run once more, in their order, with the don't-care step of `fx` on (a script with
//!   no `fx` gets the note `SYN0941`). The script is the one of the default pipeline including
//!   `expand_xor`: ending a region hands its gates to the script, and a first round does not
//!   prove that no XOR row is left (the frozen rows of an array read and the rows a later pass
//!   makes again), so `expand_xor` runs first, as in the first round; it opens only a module
//!   that has an XOR row.
//!
//! A refused gate changes nothing: the Bit IR is bit for bit the one of the pass before it.
//!
//! The regions that the pass ended and those the commands lost are in [`RelaxReport`]; the stage
//! ends their records in its transaction, as for the commands of the script.
//!
//! Library and constraints: the pass reads them through the trial, but a design with no
//! constraints must still run the stage `logic_opt`, and a contract can only require a fact, not
//! read it when there is one. The stage contract therefore holds `Bit` only and the pass
//! declares the reads in [`RelaxArea::META`].
//!
//! Parallel: the trial map, the timer build and the commands of the script are parallel as in
//! the stage `map` and the stage `logic_opt`. The reads of the slack are one call for each timer
//! (serial, constant in the design: the figures are kept by the timer), the checks before the
//! trial are one scan over the region roles and the constraint commands, and the two AND counts
//! are one scan over the rows: edit-sized parts next to the trial map and the script round.
//! [`DissolveAdders`] is serial and linear in the regions and rows, see there. Memory: while the
//! trial is timed, one netlist in a fork and its timer; both are dropped before the script runs,
//! so the peak is that of the larger of the trial and the script, not the sum.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::{KnobValues, Knobs as _};
use sc_bit::{BitIr, NodeKind};
use sc_core::id::DpRegionId;
use sc_db::Db;
use sc_db::constraints::Cmd;
use sc_kernel::{Analyses, Env};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, run_pass_at};
use sc_synth::codes::{SYN0207, SYN0934, SYN0935, SYN0937, SYN0938, SYN0939, SYN0941};
use sc_synth::rewrite::RewriteRefinement;
use sc_synth::{
    BitSubject, DissolveAdders, ExpandXor, LogicCommand, LogicOptKnobs, MapKnobs, MatchLib,
    ScriptCommand, StepReport, SynthKnobs,
};

use crate::engine::legacy::longest_period;
use crate::hooks::{RelaxFault, armed};
use crate::trial_map::{Trial, map_opts, trial};

/// One entry of the script that runs once more: a command of the default pipeline of the stage
/// `logic_opt`, built by the caller with the options and the knobs of its first run.
#[derive(Debug)]
pub enum Step {
    /// The pass `expand_xor`, with the occurrence of its first run.
    ExpandXor(u32),
    /// A command of the script (`balance`, `rewrite`, ...), its `occurrence` that of its first run.
    Command(Box<LogicCommand>),
}

impl Step {
    /// The step for the entry `name` of a pipeline, built from `values` (the knobs of the entry)
    /// and numbered `occurrence` among the entries of its name; `None` for a name that is no
    /// entry of the script (`relax_area` itself). `keep_mux` is the library of the commands that
    /// leave the four-way multiplexers alone (`logic_opt.keep_mux`). The one builder of the steps
    /// of the first run and of the second one.
    ///
    /// # Errors
    /// `SYN0925` for a knob of the command that is missing, of another type or out of range.
    pub fn build(
        name: &str,
        values: &KnobValues,
        occurrence: u32,
        keep_mux: Option<&Arc<MatchLib>>,
    ) -> Result<Option<Step>, Diagnostic> {
        if name == ExpandXor::META.name {
            return Ok(Some(Step::ExpandXor(occurrence)));
        }
        if !LogicCommand::METAS.iter().any(|m| m.name == name) {
            return Ok(None);
        }
        let mut cmd = LogicCommand::from_knobs(name, values)?;
        cmd.occurrence = occurrence;
        if let Some(lib) = keep_mux {
            cmd = cmd.with_keep_mux(lib.clone());
        }
        Ok(Some(Step::Command(Box::new(cmd))))
    }

    /// The name of the pass.
    fn name(&self) -> &'static str {
        match self {
            Step::ExpandXor(_) => ExpandXor::META.name,
            Step::Command(c) => LogicCommand::meta_of(c.command).name,
        }
    }

    /// Whether the step is an `fx` and whether its don't-care step is off.
    fn fx_dc_off(&self) -> Option<bool> {
        match self {
            Step::Command(c) => match c.command {
                ScriptCommand::Fx { dc_conflicts, .. } => Some(dc_conflicts.is_none()),
                _ => None,
            },
            Step::ExpandXor(_) => None,
        }
    }
}

/// What the gate decided.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// The worst slack of the trial is at least the margin: the area forms run.
    Met,
    /// The worst slack is below the margin.
    Missed,
    /// The timer of the trial has no timed endpoint.
    NoEndpoint,
    /// No clock in the constraints to take the margin from.
    NoClock,
    /// No region to end and no don't-care step to turn on: no trial map ran.
    NothingToApply,
}

/// The decision of the gate. `worst` is the worst slack of the trial in ps (`None` with no timed
/// endpoint), `period` the longest clock period in ps and `margin` the share of it that `worst`
/// must reach.
///
/// The faults of the rules (test only): `NoMargin` passes whatever the margin, `NoEndpointCheck`
/// passes a design with no timed endpoint, `NoClockCheck` passes a design with no period,
/// `MarginInPs` reads the margin as ps and not as a share of the period.
#[must_use]
pub fn decide(worst: Option<f64>, period: Option<f64>, margin: f64) -> Gate {
    let Some(worst) = worst else {
        return if armed(RelaxFault::NoEndpointCheck) {
            Gate::Met
        } else {
            Gate::NoEndpoint
        };
    };
    let Some(period) = period else {
        return if armed(RelaxFault::NoClockCheck) {
            Gate::Met
        } else {
            Gate::NoClock
        };
    };
    let need = if armed(RelaxFault::MarginInPs) {
        margin
    } else {
        margin * period
    };
    if worst >= need || armed(RelaxFault::NoMargin) {
        Gate::Met
    } else {
        Gate::Missed
    }
}

/// The worst of two slacks in ps; a missing one is no slack.
fn worse(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

/// The worst slack of the endpoints of the timers of the trial: that of the design, and that of
/// each unit when the trial is timed as units. `None` with no timed endpoint. The figure is kept
/// by the timer, so the read costs nothing in the size of the design.
fn worst_slack(env: &Env, t: &mut Trial) -> Result<Option<f64>, Diagnostic> {
    let mut worst = t.prov.gain(&t.fork, env)?.figures()?.wns_ps;
    for u in &mut t.units {
        env.job.check()?;
        worst = worse(worst, u.prov.gain(u.copy.db(), env)?.figures()?.wns_ps);
    }
    Ok(worst)
}

/// Whether the constraints of `db` hold a clock (`create_clock` with a period or
/// `create_generated_clock`), in any mode: the check before the trial map. A clock with a period
/// that does not hold is found by the timer (`period` of the report is then `None`).
fn has_clock(db: &Db) -> bool {
    let snap = db.snapshot();
    snap.design.constraints.cmds.iter().any(|c| match &c.cmd {
        Cmd::CreateClock { period, .. } => period.is_finite() && *period > 0.0,
        Cmd::CreateGeneratedClock { .. } => true,
        _ => false,
    })
}

/// What the last run of the pass did.
#[derive(Clone, Debug, Default)]
pub struct RelaxReport {
    /// The worst slack of the trial in ps; `None` with no timed endpoint or no trial.
    pub worst_slack_ps: Option<f64>,
    /// The longest clock period in ps, if the trial found a clock.
    pub period_ps: Option<f64>,
    /// The slack the gate asked for in ps (the margin of the period), if there is a period.
    pub need_ps: Option<f64>,
    /// The decision; `None` before the first run.
    pub gate: Option<Gate>,
    /// The regions that [`DissolveAdders`] ended, ascending.
    pub ended: Vec<DpRegionId>,
    /// The regions that the commands of the script lost, ascending: the caller ends them too.
    pub lost: Vec<DpRegionId>,
    /// The reports of the commands of the script, in order.
    pub steps: Vec<StepReport>,
    /// The AND rows of the Bit IR before the area forms and after them (an XOR row counts as
    /// three), both 0 when the gate refused.
    pub ands_before: u64,
    /// See `ands_before`.
    pub ands_after: u64,
}

/// The pass: see the module.
pub struct RelaxArea<'a> {
    /// The database of the design, borrowed for the trial map (written into a fork of it).
    db: &'a Db,
    /// The usable library of the stage, for the trial map.
    lib: Arc<MatchLib>,
    /// The script that runs once more.
    script: Vec<Step>,
    /// What the last run did.
    pub report: RelaxReport,
}

impl<'a> RelaxArea<'a> {
    /// A pass that reads the constraints of `db`, maps the trial with `lib` (the usable library
    /// of the stage) and runs `script` once more when the gate passes.
    #[must_use]
    pub fn new(db: &'a Db, lib: Arc<MatchLib>, script: Vec<Step>) -> Self {
        RelaxArea {
            db,
            lib,
            script,
            report: RelaxReport::default(),
        }
    }

    /// The description of the pass. It reads the library and the constraints through the trial
    /// map but requires the Bit IR only: a design with no constraints runs the stage and the pass
    /// notes it (`SYN0938`), and the contract of a stage has no form for a read that is optional.
    pub const META: PassMeta = PassMeta::new(
        "relax_area",
        "Apply the area forms where a trial map shows slack",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit, Fact::Library, Fact::Constraints], &[Fact::Bit])
    .with_knobs(&[
        "logic_opt",
        "map",
        "synth",
        "opt",
        "timing",
        "wire",
        "run.self_check",
    ])
    .with_phases(&["relax_area_trial", "relax_area"])
    .with_codes(&[
        "SYN0207", "SYN0918", "SYN0921", "SYN0923", "SYN0924", "SYN0934", "SYN0935", "SYN0937",
        "SYN0938", "SYN0939", "SYN0941", "OPT0235", "OPT0236", "OPT0237", "TIM0001", "TIM0828",
        "APP1439",
    ])
    .with_metrics(&[
        "least_slack_ps",
        "margin_ps",
        "gate_passed",
        "regions_ended",
        "ands_before",
        "ands_after",
    ])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<BitSubject> for RelaxArea<'_> {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.report = RelaxReport::default();
        let knobs = LogicOptKnobs::from_values(&env.knobs)?;
        let margin = knobs.relax_area_margin;
        if let Some(gate) = self.before_trial(subject) {
            self.report.gate = Some(gate);
            self.note_gate(env, margin);
            self.metrics(env);
            return Ok(());
        }
        let mut an = sc_kernel::take(env);
        let r = {
            let _phase = env.live.phase("relax_area_trial");
            self.trial_times(subject, env, &mut an)
        };
        let (worst, period) = sc_kernel::put_back(env, an, r)?;
        let gate = decide(worst, period, margin);
        let r = &mut self.report;
        r.worst_slack_ps = worst;
        r.period_ps = period;
        r.need_ps = period.map(|p| margin * p);
        r.gate = Some(gate);
        self.note_gate(env, margin);
        if gate != Gate::Met {
            self.metrics(env);
            return Ok(());
        }
        let _phase = env.live.phase("relax_area");
        if !self.script.iter().any(|s| s.fx_dc_off().is_some()) && !armed(RelaxFault::NoFxNote) {
            env.emit(Diagnostic::new(
                SYN0941,
                "the pass `relax_area` has no `fx` among the entries it runs again: the don't-care step has nowhere to run",
            ));
        }
        self.report.ands_before = and_rows(&subject.ir);
        self.area_forms(subject, env, &knobs)?;
        self.report.ands_after = and_rows(&subject.ir);
        self.metrics(env);
        env.emit(Diagnostic::new(
            SYN0935,
            format!(
                "the pass `relax_area` applied the area forms: the worst slack of the trial map is {:.1} ps ({:.2} % of the clock period of {:.1} ps), {} adder regions ended, {} AND rows before and {} after",
                worst.unwrap_or(f64::NAN),
                100.0 * worst.unwrap_or(f64::NAN) / period.unwrap_or(f64::NAN),
                period.unwrap_or(f64::NAN),
                self.report.ended.len(),
                self.report.ands_before,
                self.report.ands_after
            ),
        ));
        Ok(())
    }
}

impl RelaxArea<'_> {
    /// The decision that needs no trial map, if there is one: nothing to apply, or no clock. The
    /// faults `NoSkip` and `NoClockCheck` leave the check out.
    fn before_trial(&self, subject: &BitSubject) -> Option<Gate> {
        let dc_pending = self.script.iter().any(|s| s.fx_dc_off() == Some(true));
        if !armed(RelaxFault::NoSkip)
            && !dc_pending
            && DissolveAdders::default().regions(subject).is_empty()
        {
            return Some(Gate::NothingToApply);
        }
        if !armed(RelaxFault::NoClockCheck) && !has_clock(self.db) {
            return Some(Gate::NoClock);
        }
        None
    }

    /// The worst slack of the endpoints and the longest clock period, from one trial map. The
    /// trial is dropped before this returns.
    fn trial_times(
        &self,
        subject: &BitSubject,
        env: &mut Env,
        an: &mut Analyses,
    ) -> Result<(Option<f64>, Option<f64>), Diagnostic> {
        env.job.check()?;
        let map = MapKnobs::from_values(&env.knobs)?;
        SynthKnobs::from_values(&env.knobs)?;
        let Some(libs) = subject.libs.as_deref() else {
            return Err(Diagnostic::new(
                SYN0207,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let bit = &subject.ir;
        let mut t = trial(env, self.db, an, bit, &self.lib, libs, &map_opts(&map, 0))?;
        let read = worst_slack(env, &mut t).and_then(|worst| {
            let period = t
                .prov
                .gain(&t.fork, env)
                .map(|g| longest_period(g.timer_mut()))?;
            Ok((worst, period))
        });
        t.discard(an);
        read
    }

    /// The note of a gate that did not pass.
    fn note_gate(&self, env: &mut Env, margin: f64) {
        let r = &self.report;
        let msg = match r.gate {
            Some(Gate::Missed) => (
                SYN0934,
                format!(
                    "the pass `relax_area` made no change: the worst slack of the trial map is {:.1} ps, below {:.1} ps ({:.1} % of the clock period of {:.1} ps)",
                    r.worst_slack_ps.unwrap_or(f64::NAN),
                    r.need_ps.unwrap_or(f64::NAN),
                    margin * 100.0,
                    r.period_ps.unwrap_or(f64::NAN)
                ),
            ),
            Some(Gate::NoEndpoint) => (
                SYN0937,
                "the pass `relax_area` made no change: the timer of the trial map has no timed endpoint"
                    .to_owned(),
            ),
            Some(Gate::NoClock) => (
                SYN0938,
                "the pass `relax_area` made no change: the constraints have no clock to take the margin from"
                    .to_owned(),
            ),
            Some(Gate::NothingToApply) => (
                SYN0939,
                "the pass `relax_area` made no change and ran no trial map: no adder region has an operand that is all constant and the don't-care step of every `fx` is on"
                    .to_owned(),
            ),
            _ => return,
        };
        env.emit(Diagnostic::new(msg.0, msg.1));
    }

    /// The metrics of the pass, recorded once at its end: the gate and what it measured, and the
    /// counts when the area forms ran.
    fn metrics(&self, env: &mut Env) {
        let r = &self.report;
        let mut rows: Vec<(&str, f64)> = Vec::new();
        if let Some(worst) = r.worst_slack_ps {
            rows.push(("least_slack_ps", worst));
        }
        if let Some(need) = r.need_ps {
            rows.push(("margin_ps", need));
        }
        rows.push((
            "gate_passed",
            f64::from(u8::from(r.gate == Some(Gate::Met))),
        ));
        if r.gate == Some(Gate::Met) {
            #[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
            {
                rows.push(("regions_ended", r.ended.len() as f64));
                rows.push(("ands_before", r.ands_before as f64));
                rows.push(("ands_after", r.ands_after as f64));
            }
        }
        for (name, v) in rows {
            env.events
                .metric(None, &format!("synth.relax_area.{name}"), v);
        }
    }

    /// The area forms: the regions end, then the script runs once more.
    fn area_forms(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
        knobs: &LogicOptKnobs,
    ) -> Result<(), Diagnostic> {
        let mut dissolve = DissolveAdders::default();
        if !armed(RelaxFault::KeepAdders) {
            run_pass_at(env, 0, &mut dissolve, subject, &RewriteRefinement)?;
        }
        self.report.ended = std::mem::take(&mut dissolve.report.regions);
        if armed(RelaxFault::NoScript) {
            self.report.lost = self.report.ended.clone();
            return Ok(());
        }
        // The second run numbers on after the first one, so the phases and metric keys differ.
        let same = |name: &str| {
            u32::try_from(self.script.iter().filter(|s| s.name() == name).count())
                .unwrap_or(u32::MAX)
        };
        let again: Vec<u32> = self.script.iter().map(|s| same(s.name())).collect();
        let mut lost: Vec<DpRegionId> = Vec::new();
        for (step, again) in self.script.iter_mut().zip(again) {
            env.job.check()?;
            match step {
                Step::ExpandXor(first) => {
                    if armed(RelaxFault::NoExpandXor) {
                        continue;
                    }
                    let mut pass = ExpandXor::default();
                    run_pass_at(env, *first + again, &mut pass, subject, &RewriteRefinement)?;
                    lost.extend(pass.report.lost.iter().copied());
                }
                Step::Command(cmd) => {
                    let first = cmd.occurrence;
                    if !armed(RelaxFault::NoDc)
                        && let ScriptCommand::Fx {
                            rounds,
                            dc_conflicts: None,
                        } = cmd.command
                    {
                        cmd.command = ScriptCommand::Fx {
                            rounds,
                            dc_conflicts: Some(u64::try_from(knobs.fx_dc_conflicts).unwrap_or(0)),
                        };
                    }
                    cmd.occurrence = first + again;
                    let check = cmd.check();
                    let at = cmd.occurrence;
                    let ran = run_pass_at(env, at, &mut **cmd, subject, &check);
                    cmd.occurrence = first;
                    ran?;
                    for d in std::mem::take(&mut cmd.report.notes) {
                        env.emit(d);
                    }
                    lost.extend(cmd.report.lost.iter().copied());
                    self.report.steps.push(std::mem::take(&mut cmd.report));
                }
            }
        }
        lost.extend(self.report.ended.iter().copied());
        lost.sort_unstable();
        lost.dedup();
        self.report.lost = lost;
        Ok(())
    }
}

/// The AND rows of `bit`, an XOR row counting as three (the AND count of the AIG of the stage).
/// One scan over the rows: serial, linear, an edit-sized part next to the trial map. The stage
/// counts the ANDs of its AIGs in `census_of` (`sc-cmd-synth`, layer 4, which this crate must not
/// use) and that count exports an AIG of every module; a scan of the rows gives the same figure
/// for a report that is read once.
fn and_rows(bit: &BitIr) -> u64 {
    let mut n = 0u64;
    for m in bit.modules() {
        for x in bit.nodes_of(m) {
            if !bit.is_alive(x) {
                continue;
            }
            match bit.node_kind(x) {
                NodeKind::And => n += 1,
                NodeKind::Xor => n += 3,
                _ => {}
            }
        }
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gate: the margin is a share of the period, no endpoint and no clock are their own
    /// outcomes, and the margin itself passes.
    #[test]
    fn the_gate_reads_the_margin_as_a_share_of_the_period() {
        let p = Some(1000.0);
        assert_eq!(decide(Some(50.0), p, 0.05), Gate::Met, "equal passes");
        assert_eq!(decide(Some(49.9), p, 0.05), Gate::Missed);
        assert_eq!(decide(Some(-3.0), p, 0.0), Gate::Missed);
        assert_eq!(decide(Some(0.0), p, 0.0), Gate::Met);
        assert_eq!(decide(None, p, 0.05), Gate::NoEndpoint);
        assert_eq!(decide(Some(500.0), None, 0.05), Gate::NoClock);
    }

    /// The worst of the timers is the least slack, and a timer with no endpoint is no slack.
    #[test]
    fn the_worst_slack_skips_a_timer_with_no_endpoint() {
        assert_eq!(worse(Some(3.0), Some(-2.0)), Some(-2.0));
        assert_eq!(worse(None, Some(4.0)), Some(4.0));
        assert_eq!(worse(Some(4.0), None), Some(4.0));
        assert_eq!(worse(None, None), None);
    }
}
