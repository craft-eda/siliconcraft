//! `timing.summary`: the figures of `timing.report` as JSON: worst slack, total negative slack and
//! failing endpoints per capture clock and for the whole design, and a slack histogram per check.

use std::collections::BTreeMap;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_kernel::Ctx;
use sc_timing::checks::EndKind;
use sc_timing::path::TNS_SCALE;
use sc_timing::path::{Check, PathClass, PathGroup};
use sc_timing::report::summary::auto_histogram;
use sc_timing::{ClockId, El, Scenario, Timer, TimingKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{KNOBS, scenario_of, timer};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(SummaryCmd));
}

fn z(x: f64) -> f64 {
    x + 0.0
}

fn finite(x: f64) -> Option<f64> {
    x.is_finite().then(|| z(x))
}

/// The parameters of `timing.summary`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SummaryParams {
    /// The name of a scenario (`timing.scenarios`). Without it the figures are the worst over
    /// the scenarios; with one scenario the same.
    #[serde(default)]
    pub scenario: Option<String>,
}

/// WNS, TNS and failing endpoints of one check.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct Figures {
    /// The worst slack in ps; `null` when no endpoint is timed for this clock and check.
    pub wns: Option<f64>,
    /// The sum of the negative slacks in ps.
    pub tns: f64,
    /// The number of endpoints with a negative slack.
    pub failing: u32,
}

/// One row of the summary: a capture clock.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ClockRow {
    /// The clock name, or `(unclocked)` for the checks with no capture clock.
    pub name: String,
    /// The period in ps; `null` for a clock without one.
    pub period: Option<f64>,
    /// The setup figures.
    pub setup: Figures,
    /// The hold figures.
    pub hold: Figures,
}

/// A slack histogram of the timed endpoints of one check. Bin `i` is the slacks from
/// `first + i * width` up to but not including `first + (i + 1) * width` in ps.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct HistogramOut {
    /// The width of a bin in ps.
    pub width: f64,
    /// The lower edge of the first bin in ps.
    pub first: f64,
    /// The count of each bin; empty when no endpoint is timed.
    pub counts: Vec<u64>,
}

/// The figures of one check over the whole design.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct CheckSummary {
    /// `setup` or `hold`.
    pub check: String,
    /// The endpoints with a slack for this check.
    pub timed: u64,
    /// The whole design: every timed endpoint once, with its worst slack.
    pub total: Figures,
    /// The histogram of the timed endpoints.
    pub histogram: HistogramOut,
}

/// The figures of one scenario.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct ScenarioFigures {
    /// The name of the scenario.
    pub name: String,
    /// Its corner.
    pub corner: String,
    /// Its mode.
    pub mode: String,
    /// The setup figures of the scenario; empty when it does not cover setup.
    pub setup: Figures,
    /// The hold figures of the scenario; empty when it does not cover hold.
    pub hold: Figures,
}

/// The output of `timing.summary`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct SummaryOut {
    /// The wire model of the timer: `timing.wire` with `auto` resolved.
    pub wire_model: String,
    /// The clock mode of the timer: `timing.clocks` with `auto` resolved (`sdc`, `propagated` or `ideal`).
    pub clock_mode: String,
    /// The corner of the library set the timer was built with.
    pub corner: String,
    /// The endpoints of the design, timed or not.
    pub endpoints: u64,
    /// One row per capture clock, in clock order, the unclocked row last.
    pub clocks: Vec<ClockRow>,
    /// Setup, then hold.
    pub checks: Vec<CheckSummary>,
    /// With more than one scenario: the figures of each scenario in scenario order, whatever
    /// `scenario` asks for. Absent with one scenario.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scenarios: Vec<ScenarioFigures>,
}

fn figures(wns: f64, tns: f64, failing: u32) -> Figures {
    Figures {
        wns: finite(wns),
        tns: z(tns),
        failing,
    }
}

fn blank_row(name: String, period: Option<f64>) -> ClockRow {
    let empty = Figures {
        wns: None,
        tns: 0.0,
        failing: 0,
    };
    ClockRow {
        name,
        period,
        setup: empty.clone(),
        hold: empty,
    }
}

fn check_name(c: Check) -> &'static str {
    match c {
        Check::Setup => "setup",
        Check::Hold => "hold",
    }
}

/// The figures of each scenario, in scenario order: the worst slack, the total negative slack
/// and the failing endpoints of each side the scenario covers. Empty with one scenario.
///
/// # Errors
/// The errors of the slack figures.
pub(crate) fn scenario_figures(t: &mut Timer) -> Result<Vec<ScenarioFigures>, Diagnostic> {
    if t.scenarios().len() < 2 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for i in 0..t.scenarios().len() {
        let def = t.scenarios()[i].clone();
        let sc = Scenario(u16::try_from(i).unwrap_or(u16::MAX));
        let mut side = |covers: bool, el: El| -> Result<Figures, Diagnostic> {
            if !covers {
                return Ok(figures(f64::NAN, 0.0, 0));
            }
            let (wns, tns) = t.wns_tns(sc, el)?;
            let failing = u32::try_from(t.violating_endpoints(sc, el)?.len()).unwrap_or(u32::MAX);
            Ok(figures(wns.unwrap_or(f64::NAN), tns, failing))
        };
        out.push(ScenarioFigures {
            setup: side(def.setup, El::Late)?,
            hold: side(def.hold, El::Early)?,
            name: def.name,
            corner: def.corner,
            mode: def.mode,
        });
    }
    Ok(out)
}

/// The summary of an updated timer: the rows of [`Timer::summary`] (the table of `timing.report`)
/// and the histogram of the endpoint slacks of each check.
pub(crate) fn summarise(
    t: &mut Timer,
    wire_model: String,
    corner: String,
    sc: Scenario,
) -> Result<SummaryOut, Diagnostic> {
    let rows = t.summary(sc)?;
    let mut clocks: Vec<ClockRow> = t
        .resolved()
        .clocks
        .iter()
        .map(|c| blank_row(c.name.clone(), finite(c.period)))
        .collect();
    let mut unclocked: Option<ClockRow> = None;
    for r in rows.iter().filter(|r| r.class == PathClass::All) {
        let slot = match r.group {
            PathGroup::Total => continue,
            PathGroup::Clock(ClockId(i)) => match clocks.get_mut(i as usize) {
                Some(c) => c,
                None => continue,
            },
            PathGroup::Unclocked => unclocked
                .get_or_insert_with(|| blank_row(sc_timing::path::UNCLOCKED_NAME.to_owned(), None)),
        };
        let f = figures(r.wns, r.tns, r.violators);
        match r.check {
            Check::Setup => slot.setup = f,
            Check::Hold => slot.hold = f,
        }
    }
    clocks.extend(unclocked);
    let mut checks = Vec::new();
    for check in [Check::Setup, Check::Hold] {
        let slacks: Vec<f64> = t
            .endpoint_slacks(sc, check.el())?
            .into_iter()
            .map(|(_, s)| s)
            .collect();
        let total = rows
            .iter()
            .find(|r| r.check == check && r.group == PathGroup::Total)
            .map_or_else(
                || figures(f64::NAN, 0.0, 0),
                |r| figures(r.wns, r.tns, r.violators),
            );
        let h = auto_histogram(&slacks);
        checks.push(CheckSummary {
            check: check_name(check).to_owned(),
            timed: slacks.len() as u64,
            total,
            histogram: HistogramOut {
                width: h.width,
                first: h.first,
                counts: h.counts,
            },
        });
    }
    Ok(SummaryOut {
        wire_model,
        clock_mode: t.clocks_name().to_owned(),
        corner,
        endpoints: t.endpoints().len() as u64,
        clocks,
        checks,
        scenarios: scenario_figures(t)?,
    })
}

/// The figures of a group and a check, summed over the units.
#[derive(Default)]
struct Sum {
    wns: Option<f64>,
    /// In the fixed point of `TNS_SCALE`: an exact integer sum.
    tns: i128,
    failing: u64,
}

/// The figures of a sum over the units.
fn sum_figures(g: &Sum) -> Figures {
    Figures {
        wns: g.wns.and_then(finite),
        tns: z(TNS_SCALE.to_f64_wide(g.tns)),
        failing: u32::try_from(g.failing).unwrap_or(u32::MAX),
    }
}

/// One row per capture clock in clock order, the unclocked row last, from the sums of the groups.
fn clock_rows(top: &Timer, groups: &BTreeMap<(PathGroup, Check), Sum>) -> Vec<ClockRow> {
    let mut clocks: Vec<ClockRow> = top
        .resolved()
        .clocks
        .iter()
        .map(|c| blank_row(c.name.clone(), finite(c.period)))
        .collect();
    let mut unclocked: Option<ClockRow> = None;
    for (&(group, check), g) in groups {
        let slot = match group {
            PathGroup::Total => continue,
            PathGroup::Clock(ClockId(i)) => match clocks.get_mut(i as usize) {
                Some(c) => c,
                None => continue,
            },
            PathGroup::Unclocked => unclocked
                .get_or_insert_with(|| blank_row(sc_timing::path::UNCLOCKED_NAME.to_owned(), None)),
        };
        match check {
            Check::Setup => slot.setup = sum_figures(g),
            Check::Hold => slot.hold = sum_figures(g),
        }
    }
    clocks.extend(unclocked);
    clocks
}

/// The summary of a design read as units (`units::units`): the top and each block, the block
/// counted once for each of its instances.
///
/// The rows of each unit are those of `Timer::summary_with` without the endpoints that end at the
/// required times of the other side of a block boundary (the input pins of the cut cells in the
/// top, the output ports in a block), so a path that crosses a block counts at the endpoint where
/// it ends, once. The worst slack of a group is the least over the units. The total negative
/// slack is the sum in the fixed point of the timer (`2^-20` ps, an integer) of the top and of
/// each block times its instances, converted once at the end; the failing endpoints add the
/// same way. A block is read in the worst context of its instances: the worst times of every port
/// over all instances at once, which can be worse than the context of any one instance. So the
/// worst slack can be pessimistic and the sums are an upper bound. The clock rows and the groups
/// `(total)` and `(unclocked)` follow the same rule, per clock and check. The histogram has the
/// bin width and first edge of the slacks of all units and counts each endpoint of a block once
/// for each instance; `timed` and `endpoints` count the same way and leave the boundary
/// endpoints out.
///
/// # Errors
/// The errors of the slack figures and of an unknown scenario name (the design has one scenario).
fn summarise_units(
    units: &mut [super::units::Unit],
    scenario: Option<&str>,
    corner: String,
) -> Result<SummaryOut, Diagnostic> {
    let sc = scenario_of(&units[0].timer, scenario)?;
    let mut groups: BTreeMap<(PathGroup, Check), Sum> = BTreeMap::new();
    let mut endpoints = 0_u64;
    let mut slacks: [Vec<(f64, u64)>; 2] = [Vec::new(), Vec::new()];
    let mut timed = [0_u64; 2];
    for u in units.iter_mut() {
        let w = u.instances;
        for r in u
            .timer
            .summary_with(sc, false)?
            .into_iter()
            .filter(|r| r.class == PathClass::All)
        {
            let g = groups.entry((r.group, r.check)).or_default();
            g.wns = Some(g.wns.map_or(r.wns, |a| a.min(r.wns)));
            g.tns = g
                .tns
                .saturating_add(r.tns_fixed.saturating_mul(i128::from(w)));
            g.failing = g
                .failing
                .saturating_add(u64::from(r.violators).saturating_mul(w));
        }
        endpoints = endpoints.saturating_add(
            w.saturating_mul(
                u.timer
                    .endpoints()
                    .iter()
                    .filter(|e| e.kind != EndKind::Boundary)
                    .count() as u64,
            ),
        );
        for (k, check) in [Check::Setup, Check::Hold].into_iter().enumerate() {
            for (i, s) in u.timer.endpoint_slacks(sc, check.el())? {
                if u.timer.endpoints()[i].kind != EndKind::Boundary {
                    slacks[k].push((s, w));
                    timed[k] = timed[k].saturating_add(w);
                }
            }
        }
    }
    let top = &units[0].timer;
    let clocks = clock_rows(top, &groups);
    let figs = sum_figures;
    let mut checks = Vec::new();
    for (k, check) in [Check::Setup, Check::Hold].into_iter().enumerate() {
        let h = sc_timing::report::summary::weighted_histogram(slacks[k].iter().copied());
        checks.push(CheckSummary {
            check: check_name(check).to_owned(),
            timed: timed[k],
            total: groups
                .get(&(PathGroup::Total, check))
                .map_or_else(|| figures(f64::NAN, 0.0, 0), figs),
            histogram: HistogramOut {
                width: h.width,
                first: h.first,
                counts: h.counts,
            },
        });
    }
    Ok(SummaryOut {
        wire_model: top.wire_name().to_owned(),
        clock_mode: top.clocks_name().to_owned(),
        corner,
        endpoints,
        clocks,
        checks,
        scenarios: Vec::new(),
    })
}

struct SummaryCmd;

impl Command<Ctx> for SummaryCmd {
    type Params = SummaryParams;
    type Output = SummaryOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "timing.summary",
            "Give the timing summary as data",
            CommandKind::Query,
            Stability::Experimental,
            KNOBS,
            &[],
        )
        .with_description(
            "Returns the figures of the summary of `timing.report` as data: for each capture clock and for the whole design the worst slack (WNS), the total negative slack (TNS) and the number of failing endpoints, for setup and hold, and a slack histogram of the timed endpoints of each check. The rows are those of the table of `timing.report` (the rows for all classes), the histogram has the smallest width of 1, 2 or 5 times a power of ten in ps for which at most 64 bins span the slacks, with 0 always on a bin edge. The output also names the wire model (`timing.wire`) and the corner of the library set. With more than one scenario (`timing.scenarios`) the figures are the worst over the scenarios, or those of the scenario named by `scenario` (an unknown name is `APP1425`), and `scenarios` lists the figures of each scenario.\n\n\
            The viewer server runs the command on the timer of the served checkpoint. The command builds the timer from the committed design and changes nothing. With `timing.wire = steiner` the design must be placed (`TIM0404`).\n\n\
            A design with a block that several instances use (`design.block`) is read as units: the top with its blocks cut, and each block as a design of its own, with the times at the ports exchanged between them. A block is read once, in the worst context of its instances (the worst times of every port over all instances, which can be worse than the context of any one instance), and counts once for each instance. A path across a block counts where it ends, once. The worst slack is the least over the units and can be pessimistic; the total negative slack is the sum over the units with each block times its instances, summed in the fixed point of the timer, and the failing endpoints add the same way, so these sums are an upper bound, equal to the design with a copy per instance when the contexts are equal. The histogram counts each endpoint of a block once for each instance. The units time the first scenario, without a wire model or a buffered-net model; a design they cannot read is refused with the code of the reason and the advice to run `synthesize -from uniquify -to uniquify` first.",
        )
        .with_examples(const { &[
            Example::script(
                "Give the summary of a small design",
                r"knob set diag.policy {TIM0304 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
timing.summary -label summary
",
            ),
        ]})
        .with_see_also(&["timing.report", "timing.paths"])
        .with_diagnostics(&["TIM0404", "APP1425", "APP1471", "TIM0832", "DB0225"])
        .with_plain_strings(&["scenario"])
        .with_phases(&["build", "update"])
        .with_serving(craft_api::command::Serving::WithTimer)
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Constraints], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: SummaryParams) -> Result<SummaryOut, Diagnostic> {
        // On a served view the summary of the worst was made once when the timer was built, by
        // this function, and the timer never changes after: it is returned without taking the
        // timer. A named scenario is made from the timer.
        if let Some(model) = super::served_model(ctx) {
            let Some(name) = p.scenario.as_deref() else {
                return Ok(model.summary().clone());
            };
            // `timer` leases the timer of the served view here; it builds none.
            let mut t = super::timer(ctx)?;
            let sc = scenario_of(&t, Some(name))?;
            return summarise(
                &mut t,
                model.summary().wire_model.clone(),
                model.summary().corner.clone(),
                sc,
            );
        }
        let corner = ctx
            .db
            .snapshot()
            .design
            .libs
            .as_ref()
            .map_or_else(String::new, |l| l.corner.clone());
        let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
        if let Some(mut units) = super::units::units(ctx, knobs, false)? {
            return summarise_units(&mut units, p.scenario.as_deref(), corner);
        }
        let mut t = timer(ctx)?;
        let wire = t.wire_name().to_owned();
        let sc = scenario_of(&t, p.scenario.as_deref())?;
        summarise(&mut t, wire, corner, sc)
    }
}
