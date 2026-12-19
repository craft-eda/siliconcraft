//! The step of the engine as a pass on a netlist.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_buffer::Sizes;
use sc_core::id::LibCellId;
use sc_kernel::{Cx, Env, fail_in};
use sc_synth::DontUse;

use crate::engine::read::site_area;
use crate::{OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, usable_buffers};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;
use sc_timing::Rules;

use super::legacy::{Changes, DECREASING_MAX, Search, SearchCfg, StopRule};
use super::report::StepReport;

/// What a run of the pass did: its report and the changes it made. Before a run, and for a run
/// that failed, it is the empty outcome of a step that did nothing.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The rounds, the families and the figures.
    pub report: StepReport,
    /// What the step changed in the design.
    pub changes: Changes,
}

/// The pass that optimises the timing of a placed netlist: the legacy setup repair, then its
/// last gasp.
pub struct RepairSetup {
    /// The sizes of the cells.
    pub sizes: Sizes,
    /// The area of one core site in um^2.
    pub site_um2: f64,
    /// What steers the design-rule reads of the timer.
    pub rules: Rules,
    /// The buffers a split may insert.
    pub buffers: Vec<LibCellId>,
    /// Whether the changed cells are placed in each round.
    pub legalize: bool,
    /// The margin: the slack an endpoint is repaired to, in fs.
    pub margin_fs: i64,
    /// When a phase stops: its patience and its most passes.
    pub stop: StopRule,
    /// The band of the judgement in percent of the shortest clock period.
    pub wns_band_pct: f64,
    /// The passes in a row that do not improve an endpoint before it is left.
    pub stuck_passes: u32,
    /// How often the main phase goes back to a worst endpoint it left stuck.
    pub revisits: u32,
    /// The label of the commits and the prefix of the metrics.
    pub label: &'static str,
    /// The clock nets and the objects the constraints name, which no buffer removal touches.
    pub remove_guard: crate::remove::Guard,
    /// What the last run did.
    pub out: Outcome,
}

impl RepairSetup {
    /// The pass for the committed design of `cx` from the knobs `opt`, `opt.buffer`,
    /// `opt.repair_timing` and `synth.dont_use`: the sizes, the buffers a split may insert, the
    /// margin, the rules of the design-rule reads and the guard of the buffer removal (the clock
    /// network and the objects the constraints name stay, as for `remove_buffers` with every
    /// buffer). The timer is built once for the guard.
    ///
    /// # Errors
    /// The errors of the knobs, of `synth.dont_use`, of the buffer list, of the library and of
    /// the guard.
    pub fn from_knobs(
        cx: &mut Cx<'_>,
        legalize: bool,
        label: &'static str,
    ) -> Result<Self, Diagnostic> {
        let ok = OptKnobs::from_values(&cx.env.knobs)?;
        let bk = OptBufferKnobs::from_values(&cx.env.knobs)?;
        let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
        };
        let snap = cx.db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let site = site_area(libs, ": the area of a move is counted in sites")?;
        let buffers = match usable_buffers(libs, &ok.buffers, &dont_use) {
            Ok(ids) => ids,
            Err(diags) => return Err(fail_in(cx.env, diags, "choosing the buffers")),
        };
        let fallback = (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        });
        #[allow(clippy::cast_possible_truncation, reason = "a margin in fs")]
        let margin_fs = (rk.setup_margin * 1000.0).round() as i64;
        let all = crate::remove::candidates_of(
            &snap,
            crate::remove::Scope::All(&crate::remove::Guard::default()),
        )?;
        let remove_guard = crate::remove_guard::guard(cx, &snap, libs, &all)?;
        Ok(RepairSetup {
            remove_guard,
            sizes: Sizes::new(libs, |n| dont_use.matches(n)),
            site_um2: site,
            rules: Rules {
                fanout_fallback: fallback,
                margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
            },
            buffers,
            legalize,
            margin_fs,
            // The range of both knobs starts at 1, so the magnitude is the value.
            stop: StopRule {
                patience: rk.patience.unsigned_abs(),
                max_passes: rk.max_passes.unsigned_abs(),
            },
            wns_band_pct: rk.wns_band_pct,
            // The ranges of both knobs start at 0 or 1 and end far below `u32::MAX`.
            stuck_passes: u32::try_from(rk.stuck_passes).unwrap_or(DECREASING_MAX),
            revisits: u32::try_from(rk.revisits).unwrap_or(0),
            label,
            out: Outcome::default(),
        })
    }

    /// The description of the pass. Its check is exempt: every edit keeps the function of what
    /// it changes (a cell of the same footprint, two pins of a symmetric function, a buffer, a
    /// removed buffer, a copy of a gate), and `run.self_check` runs the independent check of
    /// the edits that add or move pins.
    pub const META: PassMeta = PassMeta::new(
        "repair_setup",
        "Repair the setup slack of a placed netlist by the moves of the published search (unbuffer, Vt swap, size up, pin swap, buffer, clone, split), endpoint by endpoint",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&["opt", "timing", "wire", "run.self_check"])
    .with_codes(&[
        "OPT0004", "OPT0117", "OPT0119", "OPT0123", "OPT0125", "OPT0126", "OPT0144", "OPT0142",
        "OPT0143", "OPT0148",
    ])
    .with_phases(&["repair"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit keeps the function of what it changes and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for RepairSetup {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = Outcome::default();
        let check = sc_synth::self_check_on(&env.knobs)?;
        let live = env.live.clone();
        let mut an = sc_kernel::take(env);
        let cfg = SearchCfg {
            margin_fs: self.margin_fs,
            sizes: &self.sizes,
            site_um2: self.site_um2,
            rules: self.rules,
            buffers: &self.buffers,
            legalize: self.legalize,
            check,
            label: self.label,
            stop: self.stop,
            wns_band_pct: self.wns_band_pct,
            stuck_passes: self.stuck_passes,
            revisits: self.revisits,
            remove_guard: &self.remove_guard,
        };
        let r =
            Search::new(subject.db_mut(), &mut an, env, cfg).and_then(|search| search.run(&live));
        match &r {
            Ok(_) => {}
            Err(_) => an.fail(),
        }
        env.analyses = an;
        let (report, changes) = r?;
        self.out = Outcome { report, changes };
        Ok(())
    }
}
