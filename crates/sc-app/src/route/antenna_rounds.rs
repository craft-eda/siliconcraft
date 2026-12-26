//! `route.repair_antennas`: the rounds of the antenna repair as one step. A round is
//! `route.antenna` (jumpers), `route.diodes` and `route.eco` on the design as the round before
//! left it; the three commands are the ones that run alone, called in order, so there is no
//! second implementation of any of them. The rounds end when no antenna violation is left, when a
//! round can change nothing, when it does not lower the violations, when it leaves more rule
//! violations or open nets than there were, or at the bound on rounds. A round that is
//! no better is taken back with the mark of the database, so the design is never worse than the
//! one the step started with.

use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_db::{Design, LibSet, MasterRef, RouteKind, SegForm};
use sc_drc::Scope;
use sc_drc::antenna;
use sc_kernel::Ctx;
use sc_route::codes::{
    ANTENNA_NO_WIRING, ANTENNA_ROUND_BACK, ANTENNA_ROUNDS, ANTENNA_ROUNDS_PARAM,
    ANTENNA_ROUNDS_REMAIN,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::antenna_repair::{AntennaRepairCmd, AntennaRepairOut, AntennaRepairParams};
use super::check::{RequireParam, check_design, layer_name};
use super::diodes::{DiodesCmd, DiodesOut, DiodesParams, FillersParam};
use super::eco::{self, RouteEcoCmd, RouteEcoParams};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RepairAntennasCmd));
}

/// The parameters of `route.repair_antennas`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairAntennasParams {
    /// Whether violations left at the end fail the step (`clean`) or are only reported
    /// (`report`). There is no default. In both cases the design is legal: no round that left
    /// rule violations or open nets is kept.
    pub require: RequireParam,
    /// The most rounds to run, at least 1. There is no default.
    pub max_rounds: u32,
    /// How far from its gate a diode may sit on a free site before the cells around it move, in
    /// microns, as for `route.diodes`. There is no default.
    pub reach_um: f64,
    /// What to do with filler cells, as for `route.diodes`. There is no default.
    pub fillers: FillersParam,
    /// The antenna cell to use, as for `route.diodes`.
    #[serde(default)]
    pub cell: Option<String>,
}

/// The violations of one layer before and after a round.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundLayer {
    /// The layer name.
    pub layer: String,
    /// The violations before the round.
    pub before: u64,
    /// The violations after the round.
    pub after: u64,
}

/// One round.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundOut {
    /// The number of the round, from 1.
    pub name: String,
    /// Whether the round was kept (false: it was taken back).
    pub kept: bool,
    /// The antenna violations before the round.
    pub violations_before: u64,
    /// The antenna violations after the round.
    pub violations_after: u64,
    /// The violations by layer, for the layers with a violation before or after.
    pub layers: Vec<RoundLayer>,
    /// The hops of the jumper step.
    pub hops: u64,
    /// The diodes added.
    pub diodes: u64,
    /// The cells that moved to make room for diodes.
    pub cells_moved: u64,
    /// The nets routed again by the ECO.
    pub nets_rerouted: u64,
    /// The rule violations after the round.
    pub rule_violations: u64,
    /// The nets left open by the round.
    pub opens: u64,
    /// The wire after the round, in DBU of centre line.
    pub wire_dbu: u64,
    /// The vias after the round.
    pub vias: u64,
    /// The gates the diode step left with a violation, by reason.
    pub gates_left: BTreeMap<String, u64>,
}

/// The output of `route.repair_antennas`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairAntennasOut {
    /// Why the rounds ended: `clean`, `no_fix`, `stalled`, `rejected` or `rounds`.
    pub stop: String,
    /// The rounds that ran, in order, the last one taken back when it was.
    pub rounds: Vec<RoundOut>,
    /// The rounds kept.
    pub rounds_kept: u64,
    /// The antenna violations before the first round.
    pub violations_before: u64,
    /// The antenna violations at the end.
    pub violations_after: u64,
    /// The rule violations before the first round.
    pub rule_violations_before: u64,
    /// The rule violations at the end.
    pub rule_violations_after: u64,
    /// The hops of the rounds kept.
    pub hops: u64,
    /// The diodes of the rounds kept.
    pub diodes: u64,
    /// The wire before, in DBU of centre line.
    pub wire_dbu_before: u64,
    /// The wire at the end.
    pub wire_dbu_after: u64,
    /// The vias before.
    pub vias_before: u64,
    /// The vias at the end.
    pub vias_after: u64,
    /// The cell instances before.
    pub cells_before: u64,
    /// The cell instances at the end.
    pub cells_after: u64,
    /// The cell area before, in square microns.
    pub area_um2_before: f64,
    /// The cell area at the end, in square microns.
    pub area_um2_after: f64,
}

impl RepairAntennasOut {
    /// The output of no round: the figures at the start are also the figures at the end.
    fn at_start(violations: u64, rule_violations: u64, start: &Totals) -> Self {
        Self {
            stop: String::from("clean"),
            rounds: Vec::new(),
            rounds_kept: 0,
            violations_before: violations,
            violations_after: violations,
            rule_violations_before: rule_violations,
            rule_violations_after: rule_violations,
            hops: 0,
            diodes: 0,
            wire_dbu_before: start.wire_dbu,
            wire_dbu_after: start.wire_dbu,
            vias_before: start.vias,
            vias_after: start.vias,
            cells_before: start.cells,
            cells_after: start.cells,
            area_um2_before: start.area_um2,
            area_um2_after: start.area_um2,
        }
    }
}

struct RepairAntennasCmd;

/// The figures of the design that a round changes.
struct Totals {
    wire_dbu: u64,
    vias: u64,
    cells: u64,
    area_um2: f64,
}

fn totals(d: &Design, libs: &LibSet) -> Totals {
    let s = &d.segs;
    let wire_dbu = (0..s.len())
        .filter(|&r| {
            *s.alive.get(r)
                && *s.kind.get(r) == RouteKind::Regular
                && *s.form.get(r) != SegForm::Virtual
        })
        .map(|r| {
            let (a, b) = (*s.a.get(r), *s.b.get(r));
            u64::from(a.x.abs_diff(b.x)) + u64::from(a.y.abs_diff(b.y))
        })
        .sum();
    let v = &d.vias;
    let vias = (0..v.len())
        .filter(|&r| *v.alive.get(r) && *v.kind.get(r) == RouteKind::Regular)
        .count() as u64;
    let dbu = f64::from(libs.dbu_per_micron());
    let (mut cells, mut area) = (0u64, 0.0f64);
    for r in 0..d.insts.len() {
        if !*d.insts.alive.get(r) {
            continue;
        }
        if let MasterRef::LibCell(c) = *d.insts.master.get(r)
            && c.raw() < libs.cell_count()
        {
            let m = libs.master(c);
            cells += 1;
            area += f64::from(m.size.x) * f64::from(m.size.y) / (dbu * dbu);
        }
    }
    Totals {
        wire_dbu,
        vias,
        cells,
        area_um2: area,
    }
}

/// The antenna violations of the design by library layer (one per gate, layer, oxide model
/// and kind, as `route.antenna_check` counts them).
fn antenna_counts(ctx: &mut Ctx) -> Result<Vec<u64>, Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let job = ctx.env.job.clone();
    let g = antenna::gather(d, libs, &job)?;
    let c = antenna::check(&g, false, &job)?;
    Ok(c.counts.iter().map(|n| n.iter().sum()).collect())
}

fn layers_of(libs: &LibSet, before: &[u64], after: &[u64]) -> Vec<RoundLayer> {
    (0..before.len().max(after.len()))
        .filter_map(|l| {
            let (b, a) = (
                before.get(l).copied().unwrap_or(0),
                after.get(l).copied().unwrap_or(0),
            );
            (b > 0 || a > 0).then(|| RoundLayer {
                layer: layer_name(libs, u16::try_from(l).unwrap_or(u16::MAX)),
                before: b,
                after: a,
            })
        })
        .collect()
}

/// Why a round is taken back, if it is: the stop it ends with and the words for the warning. A
/// round that changed nothing is no cause. Open nets come first, then more rule violations than
/// before, then violations that did not fall.
fn judge(
    changed: bool,
    opens: u64,
    rules_after: u64,
    rules_before: u64,
    violations_after: u64,
    violations_before: u64,
) -> Option<(&'static str, String)> {
    if !changed {
        None
    } else if opens > 0 {
        Some(("rejected", format!("{opens} nets are open")))
    } else if rules_after > rules_before {
        Some((
            "rejected",
            format!("{rules_after} rule violations, {rules_before} before"),
        ))
    } else if violations_after >= violations_before {
        Some((
            "stalled",
            format!("{violations_after} violations after, {violations_before} before"),
        ))
    } else {
        None
    }
}

/// The most runs of `route.eco` in one round.
const ECO_PASSES: u32 = 3;

/// The phases of the three commands, none twice.
fn phases() -> &'static [&'static str] {
    static P: OnceLock<&'static [&'static str]> = OnceLock::new();
    P.get_or_init(|| {
        let mut all: Vec<&'static str> = vec![
            "gather", "check", "build", "repair", "commit", "plan", "model", "place", "legalize",
        ];
        for p in super::detailed::PHASES.iter().chain(eco::OPTIONAL_PHASES) {
            if !all.contains(p) {
                all.push(p);
            }
        }
        Box::leak(all.into_boxed_slice())
    })
}

impl Command<Ctx> for RepairAntennasCmd {
    type Params = RepairAntennasParams;
    type Output = RepairAntennasOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.repair_antennas",
            "Repair the antenna violations of a routed design in rounds of jumpers, diodes and ECO routing",
            CommandKind::Mutation,
            Stability::Experimental,
            &["route.detailed", "route.pin_access", "run.effort"],
            &[],
        )
        .with_plain_strings(&["cell"])
        .with_optional_phases(phases())
        .with_description(
            "Runs the antenna repair until no violation is left. A round is `route.antenna` (jumpers), `route.diodes` for the gates the jumpers leave, and `route.eco` for the nets that got a diode or whose pins moved with a cell; the rerouting can make a new violation, so the next round starts from a new check.\n\n\
            The rounds end at the first of: `clean` (the check finds no violation), `no_fix` (a round has no hop and no diode: the gates left cannot be fixed), `stalled` (a round did not lower the number of violations; it is taken back), `rejected` (a round left more rule violations than there were or left a net open; it is taken back) and `rounds` (`max_rounds` rounds were kept). A round that is taken back is undone completely, so the design at the end has no more rule violations than at the start, no open net that the ECO could not close, and no more antenna violations. `require` is `clean` (violations left are an error, `RTE0076`, the design is the legal one above) or `report`. A design with open nets at the start is left as it is when a round needs the ECO: the ECO leaves them open and the round is taken back. A step that fails for any reason, `require = clean` included, takes back every round and changes nothing.\n\n\
            The output lists for each round the violations by layer before and after, the hops, diodes, cells moved, nets routed again, rule violations, open nets, wire length and vias, and in total the change in wire length, vias, cell instances and cell area. The knobs of `route.detailed` apply to the ECO. The rounds run on the commands' own parallel parts, so the result is the same at any thread count.",
        )
        .with_examples(const { &[Example::script(
            "Repair the antenna violations of a routed DEF in rounds",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def bench/reference/routed-def/routed.def -label place
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.repair_antennas -require report -max_rounds 4 -reach_um 10 -fillers remove -label antenna
",
        )]})
        .with_see_also(&[
            "route.antenna",
            "route.diodes",
            "route.eco",
            "route.antenna_check",
        ])
        .with_diagnostics(&[
            "RTE0074", "RTE0075", "RTE0076", "RTE0077", "RTE0056", "RTE0058", "RTE0059",
            "RTE0055", "RTE0057", "RTE0060", "RTE0061", "RTE0062", "RTE0063", "RTE0064",
            "RTE0065", "RTE0066", "RTE0067", "RTE0068", "RTE0069", "RTE0070", "RTE0071",
            "RTE0072", "RTE0073", "RTE0023", "RTE0041", "RTE0078", "IO0002", "KRN0002", "KRN0003",
        ])
        .with_summary(&[
            "route.repair_antennas.violations_before",
            "route.repair_antennas.violations_after",
            "route.repair_antennas.rounds",
        ])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[Fact::DetailedRouted],
            &[Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairAntennasParams) -> Result<RepairAntennasOut, Diagnostic> {
        // One mark over the whole step: an error anywhere (a cancel, a refusal of a command, a
        // `clean` that is not met) takes back every round, so a failed step changes nothing.
        let outer = ctx.db.mark();
        match rounds(ctx, &p) {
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
}

/// The refusal of a count of rounds or a reach that no round can run with.
fn check_params(p: &RepairAntennasParams) -> Result<(), Diagnostic> {
    if p.max_rounds < 1 || !(p.reach_um.is_finite() && p.reach_um >= 0.0) {
        return Err(Diagnostic::new(
            ANTENNA_ROUNDS_PARAM,
            format!(
                "`max_rounds` is {} and `reach_um` is {}: they must be at least 1 and at least 0",
                p.max_rounds, p.reach_um
            ),
        ));
    }
    Ok(())
}

/// The library set and the figures of the design at the start.
fn start_of(ctx: &mut Ctx) -> Result<(Arc<LibSet>, Totals), Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let Some(libs) = d.libs.clone() else {
        return Err(Diagnostic::new(
            sc_drc::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let wired = (0..d.segs.len())
        .any(|r| *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular);
    if !wired {
        return Err(Diagnostic::new(
            ANTENNA_NO_WIRING,
            "the design has no regular wiring; run `route.detailed` or read a routed DEF",
        ));
    }
    let t = totals(d, &libs);
    Ok((libs, t))
}

/// The ECO runs again on what it left open or violated: the nets it still finds changed are
/// routed from nothing in a new run, at most `ECO_PASSES` times. Gives the rule violations, the
/// open nets and the nets routed again of the last run. `rules` is the count of the rule
/// violations before the change: one definition with the judgement of the round.
fn eco_passes(ctx: &mut Ctx, rules: u64) -> Result<Option<(u64, u64, u64)>, Diagnostic> {
    let mut total = 0;
    let mut last = None;
    for _ in 0..ECO_PASSES {
        let e = RouteEcoCmd.run(
            ctx,
            RouteEcoParams {
                violations_out: None,
                allowed_violations: Some(rules),
            },
        )?;
        total += e.rerouted_nets;
        let again = e.opens > 0 || e.violations > rules;
        last = Some((e.violations, e.opens, total));
        if !again {
            break;
        }
    }
    Ok(last)
}

/// What the commands of one round gave: the jumper repair, the diodes and the ECO figures
/// (rule violations, open nets, nets routed again) when it ran.
type RoundRan = (AntennaRepairOut, DiodesOut, Option<(u64, u64, u64)>);

/// Runs the three commands of a round in order.
fn run_round(ctx: &mut Ctx, p: &RepairAntennasParams, rules: u64) -> Result<RoundRan, Diagnostic> {
    let j = AntennaRepairCmd.run(
        ctx,
        AntennaRepairParams {
            require: RequireParam::Report,
            left_out: None,
        },
    )?;
    let dd = DiodesCmd.run(
        ctx,
        DiodesParams {
            require: RequireParam::Report,
            reach_um: p.reach_um,
            cell: p.cell.clone(),
            fillers: p.fillers,
            left_out: None,
        },
    )?;
    let eco = if dd.diodes > 0 || dd.cells_moved > 0 {
        eco_passes(ctx, rules)?
    } else {
        None
    };
    Ok((j, dd, eco))
}

/// The metrics and the closing note of the rounds.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    reason = "counts and lengths of a message"
)]
fn report(ctx: &mut Ctx, libs: &LibSet, out: &RepairAntennasOut) {
    let ev = &mut ctx.env.events;
    for (n, v) in [
        ("violations_before", out.violations_before),
        ("violations_after", out.violations_after),
        ("rounds", out.rounds_kept),
        ("hops", out.hops),
        ("diodes", out.diodes),
    ] {
        ev.metric(None, &format!("route.repair_antennas.{n}"), v as f64);
    }
    let dbu = f64::from(libs.dbu_per_micron());
    ctx.env.emit(Diagnostic::new(
        ANTENNA_ROUNDS,
        format!(
            "stop `{}` after {} rounds kept of {} run; violations {} before, {} after; {} hops, {} diodes; wire {:+.1} um, vias {:+}, cells {:+}, area {:+.2} um2",
            out.stop,
            out.rounds_kept,
            out.rounds.len(),
            out.violations_before,
            out.violations_after,
            out.hops,
            out.diodes,
            (out.wire_dbu_after as f64 - out.wire_dbu_before as f64) / dbu,
            out.vias_after as i64 - out.vias_before as i64,
            out.cells_after as i64 - out.cells_before as i64,
            out.area_um2_after - out.area_um2_before,
        ),
    ));
}

fn rounds(ctx: &mut Ctx, p: &RepairAntennasParams) -> Result<RepairAntennasOut, Diagnostic> {
    check_params(p)?;
    let (libs, start) = start_of(ctx)?;
    let (mut wire, mut vias) = (start.wire_dbu, start.vias);
    let (mut cells, mut area) = (start.cells, start.area_um2);
    let mut counts = antenna_counts(ctx)?;
    let violations_before: u64 = counts.iter().sum();
    let rules_before = check_design(ctx, Scope::Routed)?.3.len() as u64;
    let mut rules = rules_before;
    let mut out = RepairAntennasOut::at_start(violations_before, rules_before, &start);
    let mut left_over = violations_before;
    for round in 1..=p.max_rounds {
        if left_over == 0 {
            out.stop = String::from("clean");
            break;
        }
        let mark = ctx.db.mark();
        let ran = run_round(ctx, p, rules);
        let (j, dd, eco) = ran?;
        let changed = j.hops > 0 || dd.diodes > 0;
        let (rules_after, opens, rerouted) = match &eco {
            Some((violations, opens, nets)) => (*violations, *opens, *nets),
            None if changed => (check_design(ctx, Scope::Routed)?.3.len() as u64, 0, 0),
            None => (rules, 0, 0),
        };
        let after = antenna_counts(ctx)?;
        let total_after: u64 = after.iter().sum();
        let t = {
            let snap = ctx.db.snapshot();
            totals(&snap.design, &libs)
        };
        let cause = judge(changed, opens, rules_after, rules, total_after, left_over);
        let mut ro = RoundOut {
            name: round.to_string(),
            kept: false,
            violations_before: left_over,
            violations_after: total_after,
            layers: layers_of(&libs, &counts, &after),
            hops: j.hops,
            diodes: dd.diodes,
            cells_moved: dd.cells_moved,
            nets_rerouted: rerouted,
            rule_violations: rules_after,
            opens,
            wire_dbu: t.wire_dbu,
            vias: t.vias,
            gates_left: dd.gates_left.clone(),
        };
        if !changed {
            // Nothing to take back: the round did nothing.
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            ro.violations_after = left_over;
            ro.layers = layers_of(&libs, &counts, &counts);
            ro.wire_dbu = wire;
            ro.vias = vias;
            out.rounds.push(ro);
            out.stop = String::from("no_fix");
            break;
        }
        if let Some((stop, why)) = cause {
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            ctx.env.emit(Diagnostic::new(
                ANTENNA_ROUND_BACK,
                format!("round {round} taken back: {why}"),
            ));
            out.rounds.push(ro);
            stop.clone_into(&mut out.stop);
            break;
        }
        ctx.db.release_mark(mark).map_err(Diagnostic::from)?;
        ro.kept = true;
        out.rounds.push(ro);
        out.rounds_kept += 1;
        out.hops += j.hops;
        out.diodes += dd.diodes;
        counts = after;
        left_over = total_after;
        rules = rules_after;
        wire = t.wire_dbu;
        vias = t.vias;
        cells = t.cells;
        area = t.area_um2;
        out.stop = String::from(if left_over == 0 { "clean" } else { "rounds" });
    }
    out.violations_after = left_over;
    out.rule_violations_after = rules;
    out.wire_dbu_after = wire;
    out.vias_after = vias;
    out.cells_after = cells;
    out.area_um2_after = area;
    report(ctx, &libs, &out);
    if out.violations_after > 0 && p.require == RequireParam::Clean {
        return Err(Diagnostic::new(
            ANTENNA_ROUNDS_REMAIN,
            format!(
                "{} antenna violations remain after the rounds (stop `{}`)",
                out.violations_after, out.stop
            ),
        ));
    }
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::judge;

    #[test]
    fn a_round_that_changed_nothing_is_no_cause() {
        assert_eq!(judge(false, 3, 9, 0, 5, 5), None);
    }

    #[test]
    fn a_net_left_open_is_rejected_before_anything_else() {
        let (stop, why) = judge(true, 2, 9, 0, 9, 5).unwrap();
        assert_eq!((stop, why.as_str()), ("rejected", "2 nets are open"));
    }

    #[test]
    fn more_rule_violations_than_before_are_rejected_and_as_many_are_not() {
        let (stop, why) = judge(true, 0, 3, 2, 1, 5).unwrap();
        assert_eq!(stop, "rejected");
        assert_eq!(why, "3 rule violations, 2 before");
        assert_eq!(judge(true, 0, 2, 2, 1, 5), None);
    }

    #[test]
    fn violations_that_do_not_fall_stall_the_round() {
        let (stop, why) = judge(true, 0, 0, 0, 5, 5).unwrap();
        assert_eq!(stop, "stalled");
        assert_eq!(why, "5 violations after, 5 before");
        assert_eq!(judge(true, 0, 0, 0, 4, 5), None);
    }
}
