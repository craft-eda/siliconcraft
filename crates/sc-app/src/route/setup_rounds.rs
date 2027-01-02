//! `route.repair_setup`: the setup repair on the routed design, in rounds. A round is the setup
//! repair of `optimize` at the stage `final` (the changed cells placed on free sites),
//! `route.eco` for the nets it changed and `route.extract`, so the next round and the end read
//! the timer on extracted wires. A round is kept only when the state it makes is better than the
//! state it started from (see [`judge`]); the others are taken back with the mark of the
//! database, so the design is never worse than the one the step started with and at most one
//! saved state exists besides the current one. The eco and the mark are the ones of the antenna
//! repair (`antenna_rounds.rs`).

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use sc_drc::Scope;
use sc_route::codes::{SETUP_ROUND_BACK, SETUP_ROUNDS, SETUP_ROUNDS_PARAM};
use sc_timing::{El, Scenario};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::antenna_rounds::{is_eco_refusal, route_eco_step, totals};
use super::check::{Masks, check_design};
use super::extract::{ExtractCmd, ExtractParams};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(RepairSetupCmd));
}

/// The parameters of `route.repair_setup`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairSetupParams {
    /// An `OpenRCX` rules file for `route.extract`, used to extract the nets a round changed.
    /// Default: the tables of the loaded library (`APP1481` without them).
    pub rules: Option<String>,
    /// The most rounds to run, at least 1. There is no default.
    pub max_rounds: u32,
}

/// The timing figures of a state, read on its extracted wires.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct StateFigures {
    /// The worst setup slack in ps; `null` when no endpoint is timed.
    pub setup_wns_ps: Option<f64>,
    /// The sum of the negative setup slacks in ps.
    pub setup_tns_ps: f64,
    /// The endpoints with a negative setup slack.
    pub setup_violating: u64,
    /// The worst hold slack in ps; `null` when no endpoint is timed.
    pub hold_wns_ps: Option<f64>,
    /// The rule violations of the routing.
    pub rule_violations: u64,
}

/// One round.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SetupRoundOut {
    /// The number of the round, from 1.
    pub round: u32,
    /// Whether the round was kept (false: it was taken back).
    pub kept: bool,
    /// The cause when it was taken back: `rejected` or `stalled`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<String>,
    /// The nets the ECO routed again.
    pub nets_rerouted: u64,
    /// The nets left open by the round.
    pub opens: u64,
    /// The figures after the round.
    pub after: StateFigures,
}

/// The output of `route.repair_setup`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairSetupOut {
    /// Why the rounds ended: `met`, `no_fix`, `stalled`, `rejected` or `rounds`.
    pub stop: String,
    /// The rounds that ran, in order, the last one taken back when it was.
    pub rounds: Vec<SetupRoundOut>,
    /// The rounds kept.
    pub rounds_kept: u64,
    /// The figures at the start.
    pub before: StateFigures,
    /// The figures at the end.
    pub after: StateFigures,
    /// The cell area at the start, in square microns.
    pub area_um2_before: f64,
    /// The cell area at the end, in square microns.
    pub area_um2_after: f64,
}

/// The figures a state is judged by.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Figures {
    pub wns: Option<f64>,
    pub tns: f64,
    pub violating: u64,
    pub hold: Option<f64>,
    /// The sum of the negative hold slacks.
    pub hold_tns: f64,
}

impl Figures {
    fn out(&self, rules: u64) -> StateFigures {
        StateFigures {
            setup_wns_ps: self.wns.map(|x| x + 0.0),
            setup_tns_ps: self.tns + 0.0,
            setup_violating: self.violating,
            hold_wns_ps: self.hold.map(|x| x + 0.0),
            rule_violations: rules,
        }
    }

    /// Setup is met: an endpoint is timed and none is below 0, or none is timed.
    fn met(&self) -> bool {
        self.wns.is_none_or(|w| w >= 0.0)
    }
}

/// What one round made.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ran {
    /// A cell or a net changed.
    pub changed: bool,
    pub fig: Figures,
    pub rules: u64,
    pub opens: u64,
    pub rerouted: u64,
}

/// The state a round starts from and the floor of hold.
pub(super) struct Basis {
    pub best: Figures,
    pub rules: u64,
    /// The lowest worst hold slack a round may leave: 0 when the start is at or above 0, else
    /// the start's.
    pub hold_floor: f64,
    /// The lowest total negative hold slack a round may leave: the start's when the start is
    /// below 0, else none.
    pub hold_tns_floor: f64,
}

/// Why a round is taken back, `None` when it is the new best state. In this order: a net is
/// open or there are more rule violations than the state it started from (`rejected`), hold is
/// below its floor (`rejected`), then the worst setup slack and then the total negative slack
/// do not both rise (`stalled`: a higher worst slack, or the same and a higher total).
pub(super) fn judge(b: &Basis, r: &Ran) -> Option<(&'static str, String)> {
    if r.opens > 0 {
        return Some(("rejected", format!("{} nets are open", r.opens)));
    }
    if r.rules > b.rules {
        return Some((
            "rejected",
            format!("{} rule violations, {} before", r.rules, b.rules),
        ));
    }
    if let Some(h) = r.fig.hold
        && h < b.hold_floor
    {
        return Some((
            "rejected",
            format!(
                "worst hold slack {h:.1} ps is below its floor {:.1} ps",
                b.hold_floor
            ),
        ));
    }
    if r.fig.hold_tns < b.hold_tns_floor {
        return Some((
            "rejected",
            format!(
                "total negative hold slack {:.1} ps is below its floor {:.1} ps",
                r.fig.hold_tns, b.hold_tns_floor
            ),
        ));
    }
    let (w, wb) = (
        r.fig.wns.unwrap_or(f64::INFINITY),
        b.best.wns.unwrap_or(f64::INFINITY),
    );
    let better = match w.total_cmp(&wb) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => r.fig.tns > b.best.tns,
        std::cmp::Ordering::Less => false,
    };
    if better {
        None
    } else {
        Some((
            "stalled",
            format!(
                "worst setup slack {w:.1} ps and total {:.1} ps, {wb:.1} ps and {:.1} ps before",
                r.fig.tns, b.best.tns
            ),
        ))
    }
}

/// The steps of a round, behind a trait so the tests script them.
pub(super) trait Steps {
    /// The timing figures of the design as it is.
    fn measure(&mut self, ctx: &mut Ctx) -> Result<Figures, Diagnostic>;
    /// The rule violations of the routing.
    fn rules(&mut self, ctx: &mut Ctx) -> Result<u64, Diagnostic>;
    /// One round on the design: the repair, the ECO (it may keep `allowed` rule violations) and
    /// the extraction.
    fn round(&mut self, ctx: &mut Ctx, allowed: u64) -> Result<Ran, Diagnostic>;
}

struct Real<'a> {
    rules_file: Option<&'a str>,
}

impl Steps for Real<'_> {
    fn measure(&mut self, ctx: &mut Ctx) -> Result<Figures, Diagnostic> {
        let mut t = crate::timing::timer(ctx)?;
        let (wns, tns) = t.wns_tns(Scenario::WORST, El::Late)?;
        let violating = t.violating_endpoints(Scenario::WORST, El::Late)?.len() as u64;
        let (hold, hold_tns) = t.wns_tns(Scenario::WORST, El::Early)?;
        Ok(Figures {
            wns,
            tns,
            violating,
            hold,
            hold_tns,
        })
    }

    fn rules(&mut self, ctx: &mut Ctx) -> Result<u64, Diagnostic> {
        Ok(check_design(ctx, Scope::Routed, Masks::Router)?.3.len() as u64)
    }

    fn round(&mut self, ctx: &mut Ctx, allowed: u64) -> Result<Ran, Diagnostic> {
        let len = ctx.db.history().len();
        sc_cmd_timing::run_setup_final(ctx)?;
        if ctx.db.history().len() == len {
            let fig = self.measure(ctx)?;
            return Ok(Ran {
                changed: false,
                fig,
                rules: allowed,
                opens: 0,
                rerouted: 0,
            });
        }
        let eco = route_eco_step(ctx, allowed, &[])?;
        ExtractCmd.run(
            ctx,
            ExtractParams {
                rules: self.rules_file.map(str::to_owned),
                ..ExtractParams::default()
            },
        )?;
        let fig = self.measure(ctx)?;
        Ok(Ran {
            changed: true,
            fig,
            rules: eco.violations,
            opens: eco.opens,
            rerouted: eco.rerouted,
        })
    }
}

/// The worst hold slack a round may leave: 0 for a start at or above 0, else the start's.
fn hold_floor(start: f64) -> f64 {
    if start >= 0.0 { 0.0 } else { start }
}

fn check_params(p: &RepairSetupParams) -> Result<(), Diagnostic> {
    if p.max_rounds < 1 {
        return Err(Diagnostic::new(
            SETUP_ROUNDS_PARAM,
            format!("`max_rounds` is {}: it must be at least 1", p.max_rounds),
        ));
    }
    Ok(())
}

/// The rounds, under one mark over the whole step: an error anywhere takes every round back.
///
/// # Errors
/// A bad parameter (`RTE0083`), a cancel or a failing command.
pub(super) fn repair_setup_with(
    ctx: &mut Ctx,
    p: &RepairSetupParams,
    steps: &mut dyn Steps,
) -> Result<RepairSetupOut, Diagnostic> {
    check_params(p)?;
    let outer = ctx.db.mark();
    match rounds(ctx, p, steps) {
        Ok(out) => {
            ctx.db.release_mark(outer).map_err(Diagnostic::from)?;
            Ok(out)
        }
        Err(e) => {
            let _ = ctx.db.back_to(outer);
            Err(e)
        }
    }
}

fn rounds(
    ctx: &mut Ctx,
    p: &RepairSetupParams,
    steps: &mut dyn Steps,
) -> Result<RepairSetupOut, Diagnostic> {
    let start = steps.measure(ctx)?;
    let mut out = RepairSetupOut {
        stop: String::from("met"),
        rounds: Vec::new(),
        rounds_kept: 0,
        before: start.out(0),
        after: start.out(0),
        area_um2_before: 0.0,
        area_um2_after: 0.0,
    };
    out.area_um2_before = cell_area(ctx);
    out.area_um2_after = out.area_um2_before;
    // A design that meets setup costs the timing update and nothing else.
    if start.met() {
        report(ctx, &out);
        return Ok(out);
    }
    let rules0 = steps.rules(ctx)?;
    out.before.rule_violations = rules0;
    out.after.rule_violations = rules0;
    let mut basis = Basis {
        best: start,
        rules: rules0,
        hold_floor: start.hold.map_or(f64::NEG_INFINITY, hold_floor),
        hold_tns_floor: if start.hold.is_some_and(|h| h < 0.0) {
            start.hold_tns
        } else {
            f64::NEG_INFINITY
        },
    };
    out.stop = String::from("rounds");
    for round in 1..=p.max_rounds {
        if basis.best.met() {
            out.stop = String::from("met");
            break;
        }
        let mark = ctx.db.mark();
        let ran = match steps.round(ctx, basis.rules) {
            Ok(r) => r,
            Err(e) if is_eco_refusal(&e) => {
                ctx.db.back_to(mark).map_err(Diagnostic::from)?;
                out.stop = String::from("rejected");
                break;
            }
            Err(e) => return Err(e),
        };
        let mut ro = SetupRoundOut {
            round,
            kept: false,
            cause: None,
            nets_rerouted: ran.rerouted,
            opens: ran.opens,
            after: ran.fig.out(ran.rules),
        };
        if !ran.changed {
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            out.rounds.push(ro);
            out.stop = String::from("no_fix");
            break;
        }
        if let Some((stop, why)) = judge(&basis, &ran) {
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            ctx.env.emit(Diagnostic::new(
                SETUP_ROUND_BACK,
                format!("round {round} taken back: {why}"),
            ));
            ro.cause = Some(stop.to_owned());
            out.rounds.push(ro);
            stop.clone_into(&mut out.stop);
            break;
        }
        ctx.db.release_mark(mark).map_err(Diagnostic::from)?;
        ro.kept = true;
        out.rounds.push(ro);
        out.rounds_kept += 1;
        basis.best = ran.fig;
        basis.rules = ran.rules;
        out.after = ran.fig.out(ran.rules);
    }
    if out.stop == "rounds" && basis.best.met() {
        out.stop = String::from("met");
    }
    out.area_um2_after = cell_area(ctx);
    report(ctx, &out);
    Ok(out)
}

/// The area of the leaf cells of the design, in square microns.
fn cell_area(ctx: &Ctx) -> f64 {
    let snap = ctx.db.snapshot();
    snap.design
        .libs
        .as_deref()
        .map_or(0.0, |l| totals(&snap.design, l).area_um2)
}

fn report(ctx: &mut Ctx, out: &RepairSetupOut) {
    let ev = &mut ctx.env.events;
    ev.metric(
        None,
        "route.repair_setup.rounds",
        f64::from(u32::try_from(out.rounds.len()).unwrap_or(u32::MAX)),
    );
    if let Some(w) = out.before.setup_wns_ps {
        ev.metric(None, "route.repair_setup.wns_before", w);
    }
    if let Some(w) = out.after.setup_wns_ps {
        ev.metric(None, "route.repair_setup.wns_after", w);
    }
    let f = |x: Option<f64>| x.map_or_else(|| String::from("none"), |v| format!("{v:.1}"));
    ctx.env.emit(Diagnostic::new(
        SETUP_ROUNDS,
        format!(
            "stop `{}` after {} rounds kept of {} run; worst setup slack {} ps before, {} ps after; total {:.1} ps before, {:.1} ps after; worst hold slack {} ps before, {} ps after",
            out.stop,
            out.rounds_kept,
            out.rounds.len(),
            f(out.before.setup_wns_ps),
            f(out.after.setup_wns_ps),
            out.before.setup_tns_ps,
            out.after.setup_tns_ps,
            f(out.before.hold_wns_ps),
            f(out.after.hold_wns_ps),
        ),
    ));
}

struct RepairSetupCmd;

impl Command<Ctx> for RepairSetupCmd {
    type Params = RepairSetupParams;
    type Output = RepairSetupOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.repair_setup",
            "Repair the setup slack of a routed design in rounds of cell changes, ECO routing and extraction",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.rebuffer",
                "opt.repair_design",
                "opt.repair_timing",
                "opt.restructure",
                "opt.recovery",
                "opt.sizing",
                "check",
                "sat",
                "synth",
                "map",
                "run.self_check",
                "timing",
                "wire",
                "route.estimate",
                "kernel.backend.sta",
                "route.detailed",
                "route.pin_access",
                "run.effort",
            ],
            &["rules"],
        )
        .with_optional_phases(phases())
        .with_description(
            "Wins back the setup slack that routing loses. The timer reads the extracted wires (run `route.extract` before the step). A design that meets setup is left as it is and costs one timing update. Otherwise a round is the setup repair of `optimize` at the stage `final` (the phase `setup`, the changed cells placed on free sites, the clock nets and clock cells left as they are), `route.eco` for the nets the repair changed or whose cells moved, and `route.extract` for the new wires; the repair judges its own moves on estimates for the changed nets and the extracted wires for the others, and the round is judged on the extracted wires.\n\n\
            The states are compared in this order: a legal route first (no open net and no more rule violations than the state the round started from), then hold (a start at or above 0 stays at or above 0; a start below 0 does not get worse, in its worst slack and in its total negative slack), then the worst setup slack, then the total negative slack. A round that is not better is undone completely and ends the rounds, so the design is never worse than at the start and the best state is returned, also when that is the start. The rounds end at the first of: `met` (the worst setup slack is at or above 0), `no_fix` (a round changed no cell), `stalled` (a round did not raise the worst setup slack, nor the total at the same worst slack), `rejected` (a round left a net open, more rule violations or hold below its floor, or its ECO refused the wiring) and `rounds` (`max_rounds` rounds were kept). One saved state besides the current one is held at any time. The result is the same at any thread count.",
        )
        .with_examples(const { &[Example::script(
            "Repair the setup slack of a routed DEF",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.detailed -label detailed
route.extract -rules crates/craft-rcx-rules/data/sky130hd-rcx_patterns.rules -label extract
route.repair_setup -rules crates/craft-rcx-rules/data/sky130hd-rcx_patterns.rules -max_rounds 3 -label setup
",
        )]})
        .with_see_also(&["optimize", "route.eco", "route.extract", "route.repair_antennas"])
        .with_diagnostics(&[
            "RTE0081", "RTE0082", "RTE0083", "RTE0060", "RTE0061", "RTE0062", "EXT0001", "IO0002",
            "KRN0002", "KRN0003",
        ])
        .with_summary(&[
            "route.repair_setup.wns_before",
            "route.repair_setup.wns_after",
            "route.repair_setup.rounds",
        ])
        .with_analyses(&["timing"])
        .with_cancellable(true)
        .with_facts(
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Constraints,
                Fact::Floorplan,
                Fact::Placed,
                Fact::DetailedRouted,
                Fact::Parasitics,
            ],
            &[Fact::DetailedRouted, Fact::Parasitics],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairSetupParams) -> Result<RepairSetupOut, Diagnostic> {
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        if let Some(c) = design.corners.first()
            && super::extract::library_model(design, &c.rc)?.is_some()
        {
            super::extract::only_the_library(&[("rules", p.rules.is_some())])?;
        }
        let rules = p.rules.clone();
        repair_setup_with(
            ctx,
            &p,
            &mut Real {
                rules_file: rules.as_deref(),
            },
        )
    }
}

/// The phases of the commands a round runs, none twice.
fn phases() -> &'static [&'static str] {
    use std::sync::OnceLock;
    static P: OnceLock<&'static [&'static str]> = OnceLock::new();
    P.get_or_init(|| {
        let mut all: Vec<&'static str> =
            vec!["gather", "check", "build", "commit", "plan", "model"];
        for p in sc_cmd_timing::OPTIMIZE_PHASES
            .iter()
            .chain(super::detailed::PHASES)
            .chain(super::eco::OPTIONAL_PHASES)
        {
            if !all.contains(p) {
                all.push(p);
            }
        }
        Box::leak(all.into_boxed_slice())
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    fn fig(wns: f64, tns: f64, hold: f64) -> Figures {
        Figures {
            wns: Some(wns),
            tns,
            violating: 0,
            hold: Some(hold),
            hold_tns: hold.min(0.0),
        }
    }

    /// The figures of a state with a given total negative hold slack.
    fn fig_h(wns: f64, tns: f64, hold: f64, hold_tns: f64) -> Figures {
        Figures {
            hold_tns,
            ..fig(wns, tns, hold)
        }
    }

    fn ran(f: Figures, rules: u64, opens: u64) -> Ran {
        Ran {
            changed: true,
            fig: f,
            rules,
            opens,
            rerouted: 3,
        }
    }

    fn basis() -> Basis {
        Basis {
            best: fig(-200.0, -5000.0, 40.0),
            rules: 2,
            hold_floor: hold_floor(40.0),
            hold_tns_floor: f64::NEG_INFINITY,
        }
    }

    fn basis_from(hold: f64, hold_tns: f64) -> Basis {
        Basis {
            best: fig_h(-200.0, -5000.0, hold, hold_tns),
            rules: 2,
            hold_floor: hold_floor(hold),
            hold_tns_floor: if hold < 0.0 {
                hold_tns
            } else {
                f64::NEG_INFINITY
            },
        }
    }

    #[test]
    fn a_better_round_is_kept() {
        assert_eq!(
            judge(&basis(), &ran(fig(-150.0, -4000.0, 40.0), 2, 0)),
            None
        );
    }

    #[test]
    fn a_round_with_a_lower_worst_slack_is_stalled_whatever_the_total() {
        let (stop, why) = judge(&basis(), &ran(fig(-210.0, -100.0, 40.0), 2, 0)).unwrap();
        assert_eq!(stop, "stalled");
        assert!(why.contains("-210.0"), "{why}");
    }

    #[test]
    fn the_same_worst_slack_goes_by_the_total() {
        assert_eq!(
            judge(&basis(), &ran(fig(-200.0, -4999.0, 40.0), 2, 0)),
            None
        );
        assert!(judge(&basis(), &ran(fig(-200.0, -5000.0, 40.0), 2, 0)).is_some());
    }

    #[test]
    fn an_open_net_rejects_before_anything_else() {
        let (stop, why) = judge(&basis(), &ran(fig(-10.0, -1.0, 40.0), 2, 1)).unwrap();
        assert_eq!((stop, why.as_str()), ("rejected", "1 nets are open"));
    }

    #[test]
    fn one_more_rule_violation_rejects_and_as_many_do_not() {
        let (stop, why) = judge(&basis(), &ran(fig(-10.0, -1.0, 40.0), 3, 0)).unwrap();
        assert_eq!(stop, "rejected");
        assert!(why.contains("3 rule violations, 2 before"), "{why}");
        assert_eq!(judge(&basis(), &ran(fig(-10.0, -1.0, 40.0), 2, 0)), None);
    }

    #[test]
    fn a_start_above_zero_must_stay_at_or_above_zero() {
        // start +5: a round that ends at -1 is taken back.
        let b = basis_from(5.0, 0.0);
        let (stop, why) = judge(&b, &ran(fig(-10.0, -1.0, -1.0), 2, 0)).unwrap();
        assert_eq!(stop, "rejected");
        assert!(why.contains("worst hold slack -1.0"), "{why}");
        // start +200: a round that ends at +20 is kept.
        let b = basis_from(200.0, 0.0);
        assert_eq!(judge(&b, &ran(fig(-10.0, -1.0, 20.0), 2, 0)), None);
        // a round that ends at exactly 0 is kept.
        assert_eq!(judge(&b, &ran(fig(-10.0, -1.0, 0.0), 2, 0)), None);
    }

    #[test]
    fn a_start_below_zero_must_not_get_worse() {
        let b = basis_from(-20.0, -60.0);
        let (stop, why) = judge(&b, &ran(fig_h(-10.0, -1.0, -20.5, -60.0), 2, 0)).unwrap();
        assert_eq!(stop, "rejected");
        assert!(why.contains("-20.5"), "{why}");
        let (stop, why) = judge(&b, &ran(fig_h(-10.0, -1.0, -20.0, -61.0), 2, 0)).unwrap();
        assert_eq!(stop, "rejected");
        assert!(why.contains("total negative hold slack -61.0"), "{why}");
        assert_eq!(
            judge(&b, &ran(fig_h(-10.0, -1.0, -20.0, -60.0), 2, 0)),
            None
        );
        assert_eq!(judge(&b, &ran(fig_h(-10.0, -1.0, -5.0, -30.0), 2, 0)), None);
    }

    /// Scripted rounds: the figures each round makes.
    struct Script {
        measure: Figures,
        rules: u64,
        rounds: Vec<Ran>,
        called: u32,
        measured: u32,
    }

    impl Steps for Script {
        fn measure(&mut self, _: &mut Ctx) -> Result<Figures, Diagnostic> {
            self.measured += 1;
            Ok(self.measure)
        }
        fn rules(&mut self, _: &mut Ctx) -> Result<u64, Diagnostic> {
            Ok(self.rules)
        }
        fn round(&mut self, _: &mut Ctx, _: u64) -> Result<Ran, Diagnostic> {
            self.called += 1;
            Ok(self.rounds.remove(0))
        }
    }

    fn params(max_rounds: u32) -> RepairSetupParams {
        RepairSetupParams {
            rules: Some(String::new()),
            max_rounds,
        }
    }

    fn run(s: &mut Script, max_rounds: u32) -> RepairSetupOut {
        let mut ctx = Ctx::new(craft_db::Db::new());
        repair_setup_with(&mut ctx, &params(max_rounds), s).unwrap()
    }

    fn script(rounds: Vec<Ran>) -> Script {
        Script {
            measure: fig(-200.0, -5000.0, 40.0),
            rules: 2,
            rounds,
            called: 0,
            measured: 0,
        }
    }

    #[test]
    fn a_design_that_meets_setup_does_no_round_and_is_measured_once() {
        let mut s = script(vec![]);
        s.measure = fig(5.0, 0.0, 40.0);
        let out = run(&mut s, 3);
        assert_eq!((out.stop.as_str(), s.called, s.measured), ("met", 0, 1));
        assert_eq!(out.rounds_kept, 0);
        assert_eq!(out.after, out.before);
    }

    #[test]
    fn rounds_are_kept_while_they_gain_and_the_last_one_that_does_not_is_not() {
        let mut s = script(vec![
            ran(fig(-150.0, -4000.0, 40.0), 2, 0),
            ran(fig(-120.0, -3000.0, 35.0), 2, 0),
            ran(fig(-130.0, -2000.0, 35.0), 2, 0),
        ]);
        let out = run(&mut s, 5);
        assert_eq!(out.stop, "stalled");
        assert_eq!(
            out.rounds.iter().map(|r| r.kept).collect::<Vec<_>>(),
            [true, true, false]
        );
        assert_eq!(out.after.setup_wns_ps, Some(-120.0));
        assert_eq!(out.after.setup_tns_ps, -3000.0);
    }

    #[test]
    fn a_round_with_an_open_net_is_not_kept_and_the_start_is_the_result() {
        let mut s = script(vec![ran(fig(-50.0, -100.0, 40.0), 2, 1)]);
        let out = run(&mut s, 3);
        assert_eq!(out.stop, "rejected");
        assert_eq!(out.rounds_kept, 0);
        assert_eq!(out.after, out.before);
        assert_eq!(out.rounds[0].cause.as_deref(), Some("rejected"));
    }

    #[test]
    fn a_round_that_takes_hold_below_zero_is_not_kept() {
        let mut s = script(vec![ran(fig(-50.0, -100.0, -1.0), 2, 0)]);
        let out = run(&mut s, 3);
        assert_eq!((out.stop.as_str(), out.rounds_kept), ("rejected", 0));
    }

    #[test]
    fn the_rounds_stop_at_the_limit_and_when_setup_is_met() {
        let mut s = script(vec![
            ran(fig(-150.0, -4000.0, 40.0), 2, 0),
            ran(fig(-100.0, -3000.0, 40.0), 2, 0),
        ]);
        let out = run(&mut s, 2);
        assert_eq!((out.stop.as_str(), s.called), ("rounds", 2));
        let mut s = script(vec![ran(fig(3.0, 0.0, 40.0), 2, 0)]);
        let out = run(&mut s, 3);
        assert_eq!(
            (out.stop.as_str(), s.called, out.rounds_kept),
            ("met", 1, 1)
        );
        // Also when the last allowed round is the one that meets it.
        let mut s = script(vec![ran(fig(3.0, 0.0, 40.0), 2, 0)]);
        assert_eq!(run(&mut s, 1).stop, "met");
    }

    #[test]
    fn a_round_that_changes_nothing_ends_the_rounds() {
        let mut r = ran(fig(-200.0, -5000.0, 40.0), 2, 0);
        r.changed = false;
        let mut s = script(vec![r]);
        let out = run(&mut s, 3);
        assert_eq!((out.stop.as_str(), out.rounds_kept), ("no_fix", 0));
    }

    #[test]
    fn a_bad_parameter_is_refused_with_its_code() {
        let mut ctx = Ctx::new(craft_db::Db::new());
        let mut s = script(vec![]);
        {
            let p = RepairSetupParams {
                rules: Some(String::new()),
                max_rounds: 0,
            };
            let e = repair_setup_with(&mut ctx, &p, &mut s).unwrap_err();
            assert_eq!(e.code().as_str(), "RTE0083");
        }
    }
}
