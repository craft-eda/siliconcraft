//! The step of the engine as a pass on a netlist.

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_buffer::Sizes;
use sc_core::id::LibCellId;
use sc_kernel::Env;
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;
use sc_timing::Rules;

use super::legacy::{Changes, Search, SearchCfg};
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
pub struct Optimize {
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
    /// The label of the commits and the prefix of the metrics.
    pub label: &'static str,
    /// The clock nets and the objects the constraints name, which no buffer removal touches.
    pub remove_guard: crate::remove::Guard,
    /// What the last run did.
    pub out: Outcome,
}

impl Optimize {
    /// The description of the pass. Its check is exempt: every edit keeps the function of what
    /// it changes (a cell of the same footprint, two pins of a symmetric function, a buffer, a
    /// removed buffer, a copy of a gate), and `run.self_check` runs the independent check of
    /// the edits that add or move pins.
    pub const META: PassMeta = PassMeta::new(
        "optimize",
        "Repair the setup slack of a placed netlist by the moves of the published search (unbuffer, Vt swap, size up, pin swap, buffer, clone, split), endpoint by endpoint",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&["opt", "timing", "wire", "run.self_check"])
    .with_codes(&["OPT0004", "OPT0117", "OPT0119", "OPT0123", "OPT0125", "OPT0126", "OPT0127"])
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

impl Pass<NetlistSubject> for Optimize {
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
