//! `late_cofactor` as a pass of the runner on a [`BitSubject`]: the late roots of the Bit IR,
//! chosen by the slack of a trial map, cofactored on their late signal before the map.
//!
//! The pass maps the Bit IR once into a fork of the database it borrows and times it with the
//! step model of the flow (`crate::trial_map::trial`, shared with the pass `datapath`). From
//! that trial each module gets:
//! - the late nodes: the nodes whose net misses its required time by at least
//!   `logic_opt.late_cofactor_min_miss` gate units (`is_root_below`). A node with no net, a
//!   slack of `+inf` (no required time) or a smaller miss is none. A root is a late node that
//!   an output slot reads (a register data pin, a port, a cell or instance pin) and that is an
//!   AND gate the session may rebuild; the body picks the roots in the session of the module;
//! - the arrivals. By default (`logic_opt.late_cofactor_unit_levels`) they are the unit levels of
//!   the Bit IR: every cut point at 0, a gate one unit above its latest fanin, and the arrivals of
//!   the trial are dropped. With the knob off, a node whose literal (or its complement) has a net
//!   with an arrival takes that arrival in gate units (rounded to the nearest unit, below 0 is 0)
//!   when the net still names its signal: the node is a cut point (no gate of the cover) or the
//!   cells of its gates are still in the timed design (the timing remap of the trial replaces the
//!   cells of its regions and reuses their inner nets for other signals; with units or copies
//!   only the cut points are read). A node without one is one unit above its latest fanin
//!   (`craft_logic::cofactor::settle_arrivals`).
//!
//! The margin gate (`margin_gate`): the pass acts only when the worst slack of the trial
//! (`crate::trial_map::worst_and_period`, the reads of the gate of `relax_area`) is below minus
//! `logic_opt.late_cofactor_margin` of the longest clock period. A smaller miss is the note
//! `SYN0945` and no change, before the times of the nodes are read. With no clock period there
//! is no share to take: the gate does not apply and the note `SYN0946` says so.
//!
//! The readers of a select signal are charged by the body (`craft_logic::late_cofactor`, "Select
//! fanout"): the pass gives it the stage gain of the step model (`timing.gain_target`) and the
//! delay of one stage of its buffer tree (`CellLine::stage`), and the charge is
//! `LateTimes::select_charge`, the stage count of the gain regime.
//!
//! The gate unit is the one of the arrival-driven forms of the remap (`sc_synth::Decompose::of`
//! on the step model: the delay of the smallest usable 2-input AND cell, else the inverter, at
//! the reference load).
//!
//! With no node that misses in any module the pass opens no session, changes nothing and gives
//! the note `SYN0931` (with one in some module the body opens every module, as the commands of
//! the script do, and edits only those with a root); with no gate unit it gives `SYN0933`.
//! Whether a node that misses is a root (an output slot reads it and it is an AND gate that is
//! not frozen) is known only in the session of its module: when no module has a root, the body
//! tries nothing, gives no `SYN0930` and the pass gives the note `SYN0942`. Else it runs the
//! body [`ScriptCommand::LateCofactor`] of `sc-synth` (one session per module, the commit and
//! compaction of the commands of the script)
//! with those times: the trials, the rank by gain per gate (the gain is the arrival gain capped
//! at the negative slack), the budget and the rounds are in `craft_logic::late_cofactor`. A later
//! round reads the arrivals that the replacements left by unit delay over the changed cones; no
//! second trial map is made.
//!
//! No cleanup runs on the touched cones after the commit: the cofactors are built balanced
//! already (`craft_logic::cofactor`), and a `balance` or `rewrite` limited to a region has no entry
//! point in `craft-logic` today (both run on the whole session).
//!
//! The check is [`LateRefinement`]: the output comparison by simulation of the commands of the
//! script (`CompactionRefinement`) when the body ran, and the same comparison with the nodes
//! paired by id when the pass changed nothing.
//!
//! Parallel: the trial map and the timer build are parallel as in the stage `map`; the timing
//! remap of the trial is the one of the stage `datapath` (`crate::trial_map`), and in its phases
//! `cover` and `recover` one thread is busy for most of the wall time (measured on the design
//! page, "Run time and memory"). The reads of the times are one boundary read and
//! one slack read for each module (and each copy or unit), parallel inside the timer; the body is
//! parallel per root (see `craft_logic::late_cofactor`).
//!
//! Memory bound: the trial is one netlist in a fork of the database and its timer, as large as
//! the mapped design and dropped before the body runs; then the times of each module (12 bytes
//! for each node with a net); then the body, threads times one scratch session (a cone of at
//! most eight times `logic_opt.late_cofactor_window` gates and the cofactors of at most
//! `logic_opt.late_cofactor_candidates` candidates, two windows each), next to the arrays of the
//! session of the module (its levels and the arrival of each node). The serial parts of the body
//! (the commit in rank order, the walk that settles the arrivals, the table of arrivals of a
//! module) are stated in `craft_logic::late_cofactor` and in `sc-synth` `late_in_module`.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_bit::BModuleId;
use craft_db::Db;
use craft_kernel::{Analyses, Env, fail_in};
use craft_pass::{Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta};
use sc_synth::codes::{SYN0931, SYN0933, SYN0942, SYN0945, SYN0946};
use sc_synth::rewrite::{CompactionRefinement, Renumbering};
use sc_synth::{
    BitSubject, CellLine, Decompose, DontUse, Fs, LateModule, LateParams, LateTimes, LogicCommand,
    LogicOptKnobs, MapKnobs, MatchLib, ScriptCommand, StepFaults, StepReport, SynthKnobs, fs_of_ps,
};
use sc_timing::TimingKnobs;

use crate::hooks::{LateCofactorFault, armed};
use crate::trial_map::{Trial, map_opts, node_times, trial, worst_and_period};

/// The faults of the pass, read once on the caller: those of the body as the faults of its
/// sessions (`StepFaults::session`), and those of the selection (the slack gate, the least miss
/// and the unit levels).
#[derive(Clone, Copy, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each rule is its own independent switch of the tests"
)]
struct Faults {
    step: StepFaults,
    met_roots: bool,
    miss_ignored: bool,
    trial_arrivals_kept: bool,
    margin_ignored: bool,
    margin_in_ps: bool,
    no_root_note_dropped: bool,
    no_period_note_dropped: bool,
}

impl Faults {
    fn current() -> Faults {
        let on = |f: LateCofactorFault| armed(f);
        let mut step = StepFaults::default();
        let s = &mut step.session;
        s.cofactor_polarity_swapped = on(LateCofactorFault::PolaritySwapped);
        s.cofactor_no_gain = on(LateCofactorFault::NoGain);
        s.cofactor_window_unbounded = on(LateCofactorFault::WindowUnbounded);
        s.cofactor_earliest = on(LateCofactorFault::Earliest);
        s.late_gain_uncapped = on(LateCofactorFault::GainUncapped);
        s.late_budget_ignored = on(LateCofactorFault::BudgetIgnored);
        s.late_made_per_trial = on(LateCofactorFault::MadePerTrial);
        s.late_unfixed_at_zero = on(LateCofactorFault::UnfixedAtZero);
        s.late_fanout_free = on(LateCofactorFault::FanoutFree);
        s.late_fanout_per_root = on(LateCofactorFault::FanoutPerRoot);
        step.late_zero_root_note = on(LateCofactorFault::ZeroRootNoteKept);
        Faults {
            step,
            met_roots: on(LateCofactorFault::MetRootsTaken),
            miss_ignored: on(LateCofactorFault::MissIgnored),
            trial_arrivals_kept: on(LateCofactorFault::TrialArrivalsKept),
            margin_ignored: on(LateCofactorFault::MarginIgnored),
            margin_in_ps: on(LateCofactorFault::MarginInPs),
            no_root_note_dropped: on(LateCofactorFault::NoRootNoteDropped),
            no_period_note_dropped: on(LateCofactorFault::NoPeriodNoteDropped),
        }
    }
}

/// The cofactoring of the late roots of the Bit IR on the slack of a trial map.
pub struct LateCofactor<'a> {
    /// The database of the design, borrowed for the run: the trial map is written into a fork of
    /// it, so the constraints and the library of the design are the ones of the step.
    db: &'a Db,
    /// The body of the pass: the command of the script with the times.
    inner: LogicCommand,
    /// What the last run did, summed over the modules (zero when nothing ran).
    pub report: StepReport,
    /// Whether the last run made the trial map and found a root (the body ran).
    pub ran: bool,
}

impl<'a> LateCofactor<'a> {
    /// A pass that reads the constraints of `db`.
    #[must_use]
    pub fn new(db: &'a Db) -> Self {
        LateCofactor {
            db,
            inner: LogicCommand::new(ScriptCommand::LateCofactor(LateParams {
                depth: 0,
                window: 0,
                candidates: 0,
                budget: 0,
                min_gain: 0,
                rounds: 0,
                unit_fs: 0,
            })),
            report: StepReport::default(),
            ran: false,
        }
    }

    /// The pass with the four-way multiplexer shapes of `lib` frozen (`logic_opt.keep_mux`), as
    /// the commands of the script have them.
    #[must_use]
    pub fn with_keep_mux(mut self, lib: Arc<MatchLib>) -> Self {
        self.inner = self.inner.with_keep_mux(lib);
        self
    }

    /// The check of the pass.
    #[must_use]
    pub fn check(&self) -> LateRefinement {
        LateRefinement(self.inner.check())
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "late_cofactor",
        "Cofactor the late roots of the stored body (by the slack of a trial map) on their late signal",
        IrKind::Bit,
    )
    .with_parts(
        &[Fact::Bit, Fact::Library, Fact::Constraints],
        &[Fact::Bit],
    )
    .with_knobs(&[
        "logic_opt",
        "map",
        "synth",
        "opt",
        "timing",
        "wire",
        "run.self_check",
    ])
    .with_phases(&["late_cofactor_trial", "late_cofactor"])
    .with_codes(&[
        "SYN0207", "SYN0918", "SYN0921", "SYN0923", "SYN0924", "SYN0925", "SYN0927", "SYN0930", "SYN0931",
        "SYN0932", "SYN0933", "SYN0942", "SYN0945", "SYN0946", "OPT0235", "OPT0236", "OPT0237", "TIM0828",
    ])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

/// The check of [`LateCofactor`]: `CompactionRefinement` on the maps of the body, or the nodes
/// paired by id when the pass changed nothing (`None`).
pub struct LateRefinement(CompactionRefinement);

impl Check<BitSubject> for LateRefinement {
    type Evidence = Option<Renumbering>;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        maps: &Option<Renumbering>,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        match maps {
            Some(m) => self.0.check(before, after, m, env, patterns),
            None => CompactionRefinement { pair_by_id: true }.check(
                before,
                after,
                &Vec::new(),
                env,
                patterns,
            ),
        }
    }
}

impl Pass<BitSubject> for LateCofactor<'_> {
    type Evidence = Option<Renumbering>;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
    ) -> Result<Option<Renumbering>, Diagnostic> {
        self.report = StepReport::default();
        self.ran = false;
        let knobs = LogicOptKnobs::from_values(&env.knobs)?;
        if !knobs.late_cofactor {
            return Ok(None);
        }
        let faults = Faults::current();
        let mut an = craft_kernel::take(env);
        let r = {
            let _phase = env.live.phase("late_cofactor_trial");
            self.times(subject, env, &mut an, &knobs, faults)
        };
        let Some(times) = craft_kernel::put_back(env, an, r)? else {
            return Ok(None);
        };
        let clamp = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
        self.inner.command = ScriptCommand::LateCofactor(LateParams {
            depth: clamp(knobs.late_cofactor_depth),
            window: clamp(knobs.late_cofactor_window) as usize,
            candidates: clamp(knobs.late_cofactor_candidates) as usize,
            budget: 0,
            min_gain: clamp(knobs.late_cofactor_min_gain),
            rounds: clamp(knobs.late_cofactor_rounds),
            unit_fs: times.unit_fs,
        });
        self.inner.faults = faults.step;
        let late: usize = times.modules.iter().map(|(_, m)| m.slack_fs.len()).sum();
        self.inner.late_times = Some(Arc::new(times));
        let maps = self.inner.run(subject, env)?;
        self.report = std::mem::take(&mut self.inner.report);
        // Which late node is a root is known only in the session of its module (an output slot
        // reads it and it is a gate the session may rebuild), so the sessions were opened; with
        // no root in any of them the body tried nothing and gave no note.
        if self.report.late.roots == 0 && !faults.no_root_note_dropped {
            env.emit(Diagnostic::new(
                SYN0942,
                format!(
                    "the pass `late_cofactor` made no change: {late} nodes miss their required time in the trial map by at least `logic_opt.late_cofactor_min_miss` gate units and none is a gate the pass may rebuild that a register, a port or a cell reads"
                ),
            ));
        }
        self.ran = true;
        Ok(Some(maps))
    }
}

impl LateCofactor<'_> {
    /// The times of every module from one trial map: `None` (with its note) when the step model
    /// has no gate unit or no module has a late node.
    fn times(
        &self,
        subject: &BitSubject,
        env: &mut Env,
        an: &mut Analyses,
        knobs: &LogicOptKnobs,
        faults: Faults,
    ) -> Result<Option<LateTimes>, Diagnostic> {
        env.job.check()?;
        let map = MapKnobs::from_values(&env.knobs)?;
        SynthKnobs::from_values(&env.knobs)?;
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let dont_use = match DontUse::from_knobs(&env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(env, diags, "reading synth.dont_use")),
        };
        let Some(libs) = subject.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_synth::codes::SYN0207,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let lib = match MatchLib::new(libs, &dont_use) {
            Ok(l) => l,
            Err(diags) => return Err(fail_in(env, diags, "reading the usable library")),
        };
        let line = CellLine::gain(libs, &lib, &tk);
        let Some(unit) = Decompose::of(&line, libs, &lib).map(|d| d.unit) else {
            env.emit(Diagnostic::new(
                SYN0933,
                "the pass `late_cofactor` made no change: the step model has no delay for the reference cell of the library, so the arrivals have no gate unit",
            ));
            return Ok(None);
        };
        let bit = &subject.ir;
        let mut t = trial(env, self.db, an, bit, &lib, libs, &map_opts(&map, 0))?;
        let min_miss = if faults.miss_ignored {
            0
        } else {
            knobs.late_cofactor_min_miss
        };
        let miss = is_root_below(min_miss, unit);
        let read = worst_and_period(env, &mut t).and_then(|(worst, period)| {
            let gate = margin_gate(
                worst,
                period,
                knobs.late_cofactor_margin,
                faults.margin_in_ps,
            );
            if matches!(gate, Margin::Within { .. }) && !faults.margin_ignored {
                return Ok((gate, Vec::new()));
            }
            module_times(env, &mut t, bit, unit, miss, faults.met_roots).map(|m| (gate, m))
        });
        t.discard(an);
        let (gate, mut modules) = read?;
        if let Margin::Within {
            worst,
            need,
            period,
        } = gate
            && !faults.margin_ignored
        {
            env.emit(Diagnostic::new(
                SYN0945,
                format!(
                    "the pass `late_cofactor` made no change: the worst slack of the trial map is {worst:.1} ps, not below {need:.1} ps ({:.1} % of the clock period of {period:.1} ps)",
                    knobs.late_cofactor_margin * 100.0
                ),
            ));
            return Ok(None);
        }
        if knobs.late_cofactor_unit_levels && !faults.trial_arrivals_kept {
            for (_, m) in &mut modules {
                m.arrival.clear();
            }
        }
        let late: usize = modules.iter().map(|(_, m)| m.slack_fs.len()).sum();
        if late == 0 {
            env.emit(Diagnostic::new(
                SYN0931,
                "the pass `late_cofactor` made no change: no node that a register, a port or a cell reads misses its required time in the trial map by at least `logic_opt.late_cofactor_min_miss` gate units",
            ));
            return Ok(None);
        }
        if gate == Margin::NoPeriod && !faults.no_period_note_dropped {
            env.emit(Diagnostic::new(
                SYN0946,
                "the pass `late_cofactor` ran without its margin gate: the constraints have no clock with a period to take `logic_opt.late_cofactor_margin` from",
            ));
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a share in the range of its knob, 0 to 1000 percent"
        )]
        let budget_milli_pct = (knobs.late_cofactor_budget_pct * 1000.0).round().max(0.0) as u64;
        Ok(Some(LateTimes {
            unit_fs: unit,
            tree_gain: tk.gain_target,
            stage_fs: line.stage(),
            budget_milli_pct,
            modules,
        }))
    }
}

/// What the margin gate decided.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Margin {
    /// The worst slack is below minus the margin, or the trial has no negative slack (then the
    /// root scan finds no root and says so): the pass goes on.
    Acts,
    /// A negative slack and no clock period to take the margin from: the gate does not apply.
    NoPeriod,
    /// The trial misses by less than the margin: the worst slack, the slack the gate asks for
    /// and the period, in ps.
    Within { worst: f64, need: f64, period: f64 },
}

/// The margin gate. `worst` is the worst slack of the trial in ps (`None` with no timed
/// endpoint), `period` the longest clock period in ps and `margin` the share of it that the
/// trial must miss by. `in_ps` (a fault of the tests) reads the margin as ps.
fn margin_gate(worst: Option<f64>, period: Option<f64>, margin: f64, in_ps: bool) -> Margin {
    let Some(worst) = worst.filter(|w| *w < 0.0) else {
        return Margin::Acts;
    };
    let Some(period) = period else {
        return Margin::NoPeriod;
    };
    let need = -(if in_ps { margin } else { margin * period });
    if worst < need || margin <= 0.0 {
        Margin::Acts
    } else {
        Margin::Within {
            worst,
            need,
            period,
        }
    }
}

/// The slack in fs at or below which a node is a root: minus `min_miss` gate units of `unit`
/// fs (0 for no least miss, so every negative slack is a root).
fn is_root_below(min_miss: i64, unit: Fs) -> Fs {
    min_miss.max(0).saturating_mul(unit.max(0)).saturating_neg()
}

/// The late nodes and arrivals of each module of `bit` from the node times of the trial
/// ([`node_times`]), ascending by module; a module with no late node is left out. An arrival is
/// kept only where the net still carries the signal of its node (`NodeTime::arrival_trusted`).
fn module_times(
    env: &Env,
    t: &mut Trial,
    bit: &craft_bit::BitIr,
    unit: Fs,
    miss: Fs,
    met_roots: bool,
) -> Result<Vec<(BModuleId, LateModule)>, Diagnostic> {
    let mut out = Vec::new();
    for (m, times) in node_times(env, t, bit)? {
        let mut lm = LateModule::default();
        for x in &times {
            if !x.arrival.is_nan()
                && x.arrival_trusted
                && let Some(fs) = fs_of_ps(x.arrival)
            {
                let level = (fs.max(0) + unit / 2) / unit.max(1);
                lm.arrival
                    .push((x.node, u32::try_from(level).unwrap_or(u32::MAX)));
            }
            let slack = if x.slack.is_finite() {
                fs_of_ps(x.slack)
            } else {
                None
            };
            match slack {
                Some(s) if s < 0 && s <= miss => lm.slack_fs.push((x.node, s)),
                Some(_) if met_roots => lm.slack_fs.push((x.node, -1)),
                _ => {}
            }
        }
        if !lm.slack_fs.is_empty() {
            out.push((m, lm));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A least miss of two gate units of 10 ps keeps a node at -20 ps and leaves one at
    /// -19.999 ps; no least miss keeps every negative slack.
    #[test]
    fn a_node_that_misses_by_less_than_the_least_miss_is_no_root() {
        assert_eq!(is_root_below(2, 10_000), -20_000);
        assert!(-20_000 <= is_root_below(2, 10_000));
        assert!(-19_999 > is_root_below(2, 10_000));
        assert_eq!(is_root_below(0, 10_000), 0);
        assert_eq!(is_root_below(-3, 10_000), 0);
    }

    /// The gate: the margin is a share of the period, a miss of exactly the margin is within
    /// it, a met trial and a margin of 0 go on, and no period is its own outcome.
    #[test]
    fn the_margin_gate_reads_the_margin_as_a_share_of_the_period() {
        let p = Some(1000.0);
        let within = |worst: f64| Margin::Within {
            worst,
            need: -100.0,
            period: 1000.0,
        };
        assert_eq!(margin_gate(Some(-100.1), p, 0.10, false), Margin::Acts);
        assert_eq!(margin_gate(Some(-100.0), p, 0.10, false), within(-100.0));
        assert_eq!(margin_gate(Some(-3.0), p, 0.10, false), within(-3.0));
        assert_eq!(margin_gate(Some(-3.0), p, 0.0, false), Margin::Acts);
        assert_eq!(margin_gate(Some(5.0), p, 0.10, false), Margin::Acts);
        assert_eq!(margin_gate(None, p, 0.10, false), Margin::Acts);
        assert_eq!(margin_gate(Some(-3.0), None, 0.10, false), Margin::NoPeriod);
        // the fault: 0.10 ps, so a miss of 3 ps is beyond it
        assert_eq!(margin_gate(Some(-3.0), p, 0.10, true), Margin::Acts);
    }
}
