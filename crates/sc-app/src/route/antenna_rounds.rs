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

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_db::{Design, LibSet, MasterRef, RouteKind, SegForm};
use craft_kernel::Ctx;
use sc_drc::Scope;
use sc_drc::antenna;
use sc_route::codes::{
    ANTENNA_FALLBACK, ANTENNA_HOLD_RELEASED, ANTENNA_NO_WIRING, ANTENNA_ROUND_BACK, ANTENNA_ROUNDS,
    ANTENNA_ROUNDS_PARAM, ANTENNA_ROUNDS_REMAIN, ECO_BAD_WIRING, ECO_NO_WIRING, NO_GUIDES,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::antenna_repair::{AntennaRepairOut, AntennaRepairParams, run_with};
use super::check::{Masks, RequireParam, check_design, layer_name};
use super::diodes::{DiodesCmd, DiodesOut, DiodesParams, FillersParam};
use super::eco::{self, RouteEcoParams, run_held};
use sc_route::antenna::{Conflicts, HeldHops, Options, join_held};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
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
    /// The hops the jumper steps of the round made (a hop that a later pass made again counts
    /// again).
    pub hops: u64,
    /// The hops made against the wiring of other nets and held while the ECO moved that
    /// wiring (counted as `hops`).
    pub hops_forced: u64,
    /// The passes of the round after the first (see `SETTLE_PASSES`).
    pub settle_passes: u64,
    /// The nets whose held hops were released: the ECO could not make them legal.
    pub holds_released: u64,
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
    /// The hops made in the rounds kept (counted as in `RoundOut`).
    pub hops: u64,
    /// The hops made against the wiring of other nets in the rounds kept.
    pub hops_forced: u64,
    /// The passes after the first in the rounds kept.
    pub settle_passes: u64,
    /// The nets whose held hops were released in the rounds kept.
    pub holds_released: u64,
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
    /// The figures of the design at the end.
    fn set_end(&mut self, t: &Totals) {
        self.wire_dbu_after = t.wire_dbu;
        self.vias_after = t.vias;
        self.cells_after = t.cells;
        self.area_um2_after = t.area_um2;
    }

    /// Counts a round that was kept: its hops, the hops against other wiring, the holds
    /// released and the diodes.
    fn add_kept(&mut self, work: &Work, released: u64) {
        self.rounds_kept += 1;
        self.hops += work.hops;
        self.hops_forced += work.hops_forced;
        self.settle_passes += work.settle_passes;
        self.holds_released += released;
        self.diodes += work.diodes;
    }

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
            hops_forced: 0,
            settle_passes: 0,
            holds_released: 0,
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
pub(super) struct Totals {
    pub wire_dbu: u64,
    pub vias: u64,
    pub cells: u64,
    pub area_um2: f64,
}

pub(super) fn totals(d: &Design, libs: &LibSet) -> Totals {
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

/// The most runs of `route.eco` in one round that are no release of a hold.
const ECO_PASSES: u32 = 3;

/// The most runs of `route.eco` in one round that follow a release: the held hops that stay in
/// violation after a run are released and the ECO runs again without them.
const RELEASE_PASSES: u32 = 2;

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
            Where no legal hop is left for a gate, the jumper step of a round makes a hop against the wiring of other nets (never against supply wiring, pins, obstructions or another hop) and the ECO of the round holds the metal of the hop while it moves that wiring away. After an ECO run, a net whose held metal is not whole, has a hop end with no wiring of the net below it, or has a rule violation on it, is released: its hops are no longer held, the ECO runs again, and the net takes no such hop in the rounds after (`RTE0079`), so its gates go to the diodes in a later round. A hop that lies on a loop and that no path between the pins uses is taken out by the ECO as a whole and released the same way, with no further run. The hops of the rounds kept stay held in the ECO of every round after them, so the rerouting of a neighbour does not take them away. A round that ends with violations that did not fall gets up to two more passes (jumpers, diodes, ECO) on the design it left, because the rerouting of a pass can make a violation on a net it moved, and it is judged after them. A round that made such a hop and whose ECO refuses the wiring, or that is stalled or rejected, or that ends with a hold that failed, is taken back and runs again with legal hops only, as do the rounds after it (`RTE0080`); the hops of the rounds kept before stay held. A failed hold of such an earlier hop is released and noted (`RTE0079`) and never takes the round back.\n\n\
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
            "RTE0072", "RTE0073", "RTE0023", "RTE0041", "RTE0078", "RTE0085", "RTE0089", "RTE0079", "RTE0080", "IO0002", "KRN0002", "KRN0003",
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
        repair_antennas_with(ctx, &p, &mut route_eco_step)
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

/// The figures of one run of the ECO that the rounds read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EcoFigures {
    /// The nets routed again.
    pub rerouted: u64,
    /// The nets left open.
    pub opens: u64,
    /// The rule violations after the run.
    pub violations: u64,
    /// The nets (rows, ascending) whose held hops are open or in violation after the run.
    pub failed: Vec<u32>,
    /// The hops the nets keep that released a dead hop on a loop in the run: the hop is gone from
    /// the wiring and from the held set, with no run after it; the other hops of the net stay
    /// held and are judged.
    pub released: Vec<HeldHops>,
}

/// One run of the ECO of a round: the count of rule violations the design may keep and the hops
/// to hold in, the figures out. `route.repair_antennas` runs `route.eco`; the tests of the rounds
/// run scripted ones through [`repair_antennas_with`].
pub type EcoStep<'a> = dyn FnMut(&mut Ctx, u64, &[HeldHops]) -> Result<EcoFigures, Diagnostic> + 'a;

/// The ECO of the command: `route.eco` with the hops held.
pub(super) fn route_eco_step(
    ctx: &mut Ctx,
    allowed: u64,
    hops: &[HeldHops],
) -> Result<EcoFigures, Diagnostic> {
    let (e, failed, released) = run_held(
        ctx,
        &RouteEcoParams {
            violations_out: None,
            allowed_violations: Some(allowed),
        },
        hops,
    )?;
    Ok(EcoFigures {
        rerouted: e.rerouted_nets,
        opens: e.opens,
        violations: e.violations,
        failed,
        released,
    })
}

/// What the ECO of a round gave.
struct EcoRan {
    /// The rule violations, the open nets and the nets routed again, of the last run.
    figures: (u64, u64, u64),
    /// The nets whose hold was released.
    released: Vec<u32>,
    /// True when a hold failed in the last run and no release was left to answer it.
    unresolved: bool,
}

/// The ECO of a round, in runs. The nets it still finds changed are routed from nothing in a
/// new run, at most `ECO_PASSES` runs that answer opens or rule violations. `hops` are held in
/// each run. A run that leaves held metal open or in violation releases the hold of those nets
/// (they leave `hops`) and the next run is without them; at most `RELEASE_PASSES` runs follow a
/// release, so a round with no hold runs the ECO at most `ECO_PASSES` times. A hold that fails
/// when no release is left and is a net of `fresh` (the nets, ascending, that got a hop in this
/// round: the hops of the rounds before are held as well, and a hold of theirs that fails is
/// no cause to take the hops of this round back) is `unresolved`. `rules` is the count of the
/// rule violations before the change: one definition with the judgement of the round.
fn eco_passes(
    ctx: &mut Ctx,
    eco: &mut EcoStep<'_>,
    rules: u64,
    hops: &mut Vec<HeldHops>,
    fresh: &[u32],
) -> Result<EcoRan, Diagnostic> {
    let (mut total, mut plain) = (0, 0);
    // The runs that follow a release, counted apart for the hops of this round and for the hops
    // of the rounds before: a hold of the earlier hops that fails never uses the releases of
    // the new ones.
    let (mut fresh_releases, mut carried_releases) = (0, 0);
    let mut dropped: Vec<u32> = Vec::new();
    loop {
        let e = eco(ctx, rules, hops)?;
        total += e.rerouted;
        let figures = (e.violations, e.opens, total);
        // A dead hop the run took out leaves the held set; it asks for no run. The other hops
        // of its net stay held and are judged with the failed holds below.
        for left in &e.released {
            if let Some(at) = hops.iter().position(|h| h.net == left.net) {
                dropped.push(left.net);
                if left.wires.is_empty() && left.vias.is_empty() {
                    hops.remove(at);
                } else {
                    hops[at] = left.clone();
                }
            }
        }
        let (new, old): (Vec<u32>, Vec<u32>) = e
            .failed
            .iter()
            .copied()
            .filter(|n| hops.iter().any(|h| h.net == *n))
            .partition(|n| fresh.binary_search(n).is_ok());
        // A failed hold of an earlier hop leaves the held set whether or not a run follows.
        hops.retain(|h| old.binary_search(&h.net).is_err());
        dropped.extend(&old);
        let release_new = !new.is_empty() && fresh_releases < RELEASE_PASSES;
        if release_new {
            hops.retain(|h| new.binary_search(&h.net).is_err());
            dropped.extend(&new);
            fresh_releases += 1;
        }
        if !old.is_empty() && carried_releases < RELEASE_PASSES {
            carried_releases += 1;
            continue;
        }
        if release_new {
            continue;
        }
        plain += 1;
        let again = e.opens > 0 || e.violations > rules;
        if !again || plain >= ECO_PASSES {
            dropped.sort_unstable();
            dropped.dedup();
            return Ok(EcoRan {
                figures,
                released: dropped,
                unresolved: !new.is_empty(),
            });
        }
    }
}

/// What the jumper and diode steps of a round did.
#[derive(Clone, Debug, Default)]
struct Work {
    hops: u64,
    hops_forced: u64,
    settle_passes: u64,
    diodes: u64,
    cells_moved: u64,
    gates_left: BTreeMap<String, u64>,
}

impl Work {
    fn of(jumpers: &AntennaRepairOut, diodes: &DiodesOut) -> Work {
        Work {
            hops: jumpers.hops,
            hops_forced: jumpers.hops_forced,
            settle_passes: 0,
            diodes: diodes.diodes,
            cells_moved: diodes.cells_moved,
            gates_left: diodes.gates_left.clone(),
        }
    }

    /// The work of a later pass of the round added: the gates left are those of the last pass.
    fn then(&mut self, later: Work) {
        self.hops += later.hops;
        self.hops_forced += later.hops_forced;
        self.settle_passes += 1 + later.settle_passes;
        self.diodes += later.diodes;
        self.cells_moved += later.cells_moved;
        self.gates_left = later.gates_left;
    }
}

/// What the commands of one round gave and how the round stands.
struct Attempt {
    work: Work,
    eco: Option<EcoRan>,
    /// The hops held at the end of the round, those of the rounds before included: the hops of
    /// the nets whose hold was not released.
    held: Vec<HeldHops>,
    changed: bool,
    rules_after: u64,
    opens: u64,
    rerouted: u64,
    after: Vec<u64>,
    total_after: u64,
    totals: Totals,
    cause: Option<(&'static str, String)>,
}

/// The figures of the design before a round.
struct Before<'a> {
    libs: &'a LibSet,
    rules: u64,
    left_over: u64,
    /// The rounds kept so far.
    kept: u64,
}

/// The most passes that follow the first of a round: a pass that is judged stalled (the
/// violations did not fall) runs again on the design it left, because the ECO of a pass can
/// make a new violation with the rerouting of a neighbour, and the gates of such a net are
/// planned like any other.
const SETTLE_PASSES: u32 = 2;

/// True when the round stands stalled after a pass and may be the better for another: it changed
/// the design, left no net open and no more rule violations than the round started with, and
/// still has violations, and no hold of a hop of this round failed with no release left (the
/// round falls back to legal hops then).
fn settle_wanted(a: &Attempt) -> bool {
    let unresolved = a.eco.as_ref().is_some_and(|e| e.unresolved);
    a.changed
        && !unresolved
        && a.total_after > 0
        && a.cause.as_ref().is_some_and(|c| c.0 == "stalled")
}

impl Attempt {
    /// The record of the round, not kept yet: `before` violations and the `layers` of the change.
    fn round_out(&self, round: u32, before: u64, layers: Vec<RoundLayer>) -> RoundOut {
        let released = self.eco.as_ref().map_or(0, |e| e.released.len());
        RoundOut {
            name: round.to_string(),
            kept: false,
            violations_before: before,
            violations_after: self.total_after,
            layers,
            hops: self.work.hops,
            hops_forced: self.work.hops_forced,
            settle_passes: self.work.settle_passes,
            holds_released: released as u64,
            diodes: self.work.diodes,
            cells_moved: self.work.cells_moved,
            nets_rerouted: self.rerouted,
            rule_violations: self.rules_after,
            opens: self.opens,
            wire_dbu: self.totals.wire_dbu,
            vias: self.totals.vias,
            gates_left: self.work.gates_left.clone(),
        }
    }

    /// The round after a later pass `n` that was run on the design this one left: the work and
    /// the nets routed again add up, the figures at the end are those of `n`, and the round is
    /// judged again against the figures before it.
    fn then(mut self, n: Attempt, before: &Before<'_>) -> Attempt {
        self.work.then(n.work);
        self.eco = match (self.eco, n.eco) {
            (Some(x), Some(y)) => {
                let mut released = x.released;
                released.extend(y.released);
                released.sort_unstable();
                released.dedup();
                Some(EcoRan {
                    figures: (y.figures.0, y.figures.1, x.figures.2 + y.figures.2),
                    released,
                    unresolved: x.unresolved || y.unresolved,
                })
            }
            (x, y) => x.or(y),
        };
        self.held = n.held;
        self.rules_after = n.rules_after;
        self.opens = n.opens;
        self.rerouted += n.rerouted;
        self.after = n.after;
        self.total_after = n.total_after;
        self.totals = n.totals;
        self.cause = judge(
            true,
            self.opens,
            self.rules_after,
            before.rules,
            self.total_after,
            before.left_over,
        );
        self
    }
}

/// The passes of a round: the first, then at most `SETTLE_PASSES` more while the round stands
/// stalled. A later pass that changes nothing, is rejected or does not lower the violations is
/// taken back alone; the round stays as the pass before it left it.
fn attempt(
    ctx: &mut Ctx,
    p: &RepairAntennasParams,
    eco: &mut EcoStep<'_>,
    before: &Before<'_>,
    (conflicts, avoid, carried): (Conflicts, &[u32], &[HeldHops]),
) -> Result<Attempt, Diagnostic> {
    let mut a = pass(ctx, p, eco, before, (conflicts, avoid, carried))?;
    for _ in 0..SETTLE_PASSES {
        if !settle_wanted(&a) {
            break;
        }
        let mut avoid_now: Vec<u32> = avoid.to_vec();
        avoid_now.extend(a.eco.iter().flat_map(|e| e.released.iter().copied()));
        avoid_now.sort_unstable();
        avoid_now.dedup();
        let mark = ctx.db.mark();
        let next = Before {
            libs: before.libs,
            rules: a.rules_after,
            left_over: a.total_after,
            kept: before.kept,
        };
        match pass(ctx, p, eco, &next, (conflicts, &avoid_now, &a.held)) {
            Ok(n) if n.changed && n.cause.is_none() => {
                ctx.db.release_mark(mark).map_err(Diagnostic::from)?;
                a = a.then(n, before);
            }
            Ok(_) => {
                ctx.db.back_to(mark).map_err(Diagnostic::from)?;
                break;
            }
            Err(e) if is_eco_refusal(&e) => {
                ctx.db.back_to(mark).map_err(Diagnostic::from)?;
                break;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(a)
}

/// Runs the three commands of one pass in order and judges it against `before`. The hops that
/// conflict with other wiring (`conflicts`) are held by the ECO together with the hops `carried`
/// from the rounds and passes before; the nets in `avoid` (their hold was released) take no
/// such hop.
fn pass(
    ctx: &mut Ctx,
    p: &RepairAntennasParams,
    eco: &mut EcoStep<'_>,
    before: &Before<'_>,
    (conflicts, avoid, carried): (Conflicts, &[u32], &[HeldHops]),
) -> Result<Attempt, Diagnostic> {
    let (jumpers, fresh) = run_with(
        ctx,
        &AntennaRepairParams {
            require: RequireParam::Report,
            left_out: None,
        },
        &Options {
            conflicts,
            avoid,
            carried,
        },
    )?;
    let fresh_nets: Vec<u32> = fresh.iter().map(|h| h.net).collect();
    let mut hops = join_held(carried, fresh);
    let diodes = DiodesCmd.run(
        ctx,
        DiodesParams {
            require: RequireParam::Report,
            reach_um: p.reach_um,
            cell: p.cell.clone(),
            fillers: p.fillers,
            left_out: None,
        },
    )?;
    let ran = if diodes.diodes > 0 || diodes.cells_moved > 0 || jumpers.hops_forced > 0 {
        Some(eco_passes(ctx, eco, before.rules, &mut hops, &fresh_nets)?)
    } else {
        None
    };
    let changed = jumpers.hops > 0 || diodes.diodes > 0;
    let (rules_after, opens, rerouted) = match &ran {
        Some(r) => r.figures,
        None if changed => (
            check_design(ctx, Scope::Routed, Masks::Router)?.3.len() as u64,
            0,
            0,
        ),
        None => (before.rules, 0, 0),
    };
    let after = antenna_counts(ctx)?;
    let total_after: u64 = after.iter().sum();
    let totals = {
        let snap = ctx.db.snapshot();
        totals(&snap.design, before.libs)
    };
    let cause = judge(
        changed,
        opens,
        rules_after,
        before.rules,
        total_after,
        before.left_over,
    );
    Ok(Attempt {
        work: Work::of(&jumpers, &diodes),
        eco: ran,
        held: hops,
        changed,
        rules_after,
        opens,
        rerouted,
        after,
        total_after,
        totals,
        cause,
    })
}

/// True for the errors of an ECO that cannot start on this wiring: the design has no global
/// route, no regular wiring, or wiring that is no metal of the router.
pub(super) fn is_eco_refusal(e: &Diagnostic) -> bool {
    [ECO_NO_WIRING, ECO_BAD_WIRING, NO_GUIDES]
        .iter()
        .any(|c| e.code().as_str() == c.as_str())
}

/// Why the hops against other wiring of an attempt cannot stay, `None` when they can: the ECO
/// refused the wiring, the round was stalled or rejected, or a hold failed and no release was
/// left. Cancels and every other error stay errors.
fn fallback_reason(a: &Result<Attempt, Diagnostic>) -> Option<String> {
    match a {
        Err(e) if is_eco_refusal(e) => Some(format!(
            "the ECO refused the wiring ({})",
            e.code().as_str()
        )),
        Ok(a) => hop_fallback(
            a.work.hops_forced,
            a.cause.as_ref().map(|c| c.1.as_str()),
            a.eco.as_ref().is_some_and(|e| e.unresolved),
        ),
        Err(_) => None,
    }
}

/// The reason in `fallback_reason` for a round that ran: it made `forced` hops against other
/// wiring and was judged with the cause `cause` (a stalled or rejected round), or a hold failed
/// with no release left (`unresolved`).
fn hop_fallback(forced: u64, cause: Option<&str>, unresolved: bool) -> Option<String> {
    if forced == 0 {
        return None;
    }
    match (cause, unresolved) {
        (Some(why), _) => Some(why.to_owned()),
        (None, true) => Some(String::from("a hold failed with no release left")),
        (None, false) => None,
    }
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
        ("hops_forced", out.hops_forced),
        ("settle_passes", out.settle_passes),
        ("holds_released", out.holds_released),
        ("diodes", out.diodes),
    ] {
        ev.metric(None, &format!("route.repair_antennas.{n}"), v as f64);
    }
    let dbu = f64::from(libs.dbu_per_micron());
    ctx.env.emit(Diagnostic::new(
        ANTENNA_ROUNDS,
        format!(
            "stop `{}` after {} rounds kept of {} run; violations {} before, {} after; {} hops made ({} against other wiring, {} holds released), {} diodes; wire {:+.1} um, vias {:+}, cells {:+}, area {:+.2} um2",
            out.stop,
            out.rounds_kept,
            out.rounds.len(),
            out.violations_before,
            out.violations_after,
            out.hops,
            out.hops_forced,
            out.holds_released,
            out.diodes,
            (out.wire_dbu_after as f64 - out.wire_dbu_before as f64) / dbu,
            out.vias_after as i64 - out.vias_before as i64,
            out.cells_after as i64 - out.cells_before as i64,
            out.area_um2_after - out.area_um2_before,
        ),
    ));
}

/// The note of the nets whose held hops a round released.
fn note_released(ctx: &mut Ctx, round: u32, released: &[u32]) {
    let Some(&first) = released.first() else {
        return;
    };
    let name = {
        let snap = ctx.db.snapshot();
        sc_io::def::write::net_name(&snap.design, craft_core::id::NetId::new(first))
            .unwrap_or_else(|_| format!("net#{first}"))
    };
    ctx.env.emit(Diagnostic::new(
        ANTENNA_HOLD_RELEASED,
        format!(
            "round {round}: the held hops of {} nets were released (first: net {name})",
            released.len()
        ),
    ));
}

/// Runs the rounds with `eco` as the ECO of each round. `route.repair_antennas` passes `route.eco`;
/// the tests of the rounds pass scripted ones, which can refuse, leave nets open, fail a hold or
/// undo the hops of the round, to drive every way a round ends.
///
/// # Errors
/// Those of `route.repair_antennas`.
pub fn repair_antennas_with(
    ctx: &mut Ctx,
    p: &RepairAntennasParams,
    eco: &mut EcoStep<'_>,
) -> Result<RepairAntennasOut, Diagnostic> {
    let outer = ctx.db.mark();
    match rounds(ctx, p, eco) {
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

/// The note of a round that runs again with legal hops only.
fn note_fallback(ctx: &mut Ctx, round: u32, why: &str) {
    ctx.env.emit(Diagnostic::new(
        ANTENNA_FALLBACK,
        format!(
            "round {round} is taken back and runs again with legal hops only, as do the rounds after it: {why}"
        ),
    ));
}

/// The attempt of round `round` against the figures `before`, run again with legal hops only
/// when the hops against other wiring cannot stay (`conflicts` is then `Refuse` for the rounds
/// after). `None` when the ECO refuses the wiring (`is_eco_refusal`) after a round was kept
/// (`before.kept`): the round is taken back and the rounds kept stay, where a refusal in the
/// first round is an error as any other. `hold` is the nets that take no hop against other
/// wiring and the hops of the rounds kept.
fn run_round(
    ctx: &mut Ctx,
    p: &RepairAntennasParams,
    eco: &mut EcoStep<'_>,
    (round, before): (u32, &Before<'_>),
    (conflicts, (avoid, carried)): (&mut Conflicts, (&[u32], &[HeldHops])),
) -> Result<Option<(craft_db::Mark, Attempt)>, Diagnostic> {
    loop {
        let mark = ctx.db.mark();
        let a = attempt(ctx, p, eco, before, (*conflicts, avoid, carried));
        match fallback_reason(&a).filter(|_| *conflicts == Conflicts::Wiring) {
            Some(why) => {
                ctx.db.back_to(mark).map_err(Diagnostic::from)?;
                note_fallback(ctx, round, &why);
                *conflicts = Conflicts::Refuse;
            }
            None => match a {
                Err(e) if before.kept > 0 && is_eco_refusal(&e) => {
                    ctx.db.back_to(mark).map_err(Diagnostic::from)?;
                    ctx.env.emit(Diagnostic::new(
                        ANTENNA_ROUND_BACK,
                        format!(
                            "round {round} taken back: the ECO refused the wiring ({})",
                            e.code().as_str()
                        ),
                    ));
                    return Ok(None);
                }
                a => return Ok(Some((mark, a?))),
            },
        }
    }
}

fn rounds(
    ctx: &mut Ctx,
    p: &RepairAntennasParams,
    eco: &mut EcoStep<'_>,
) -> Result<RepairAntennasOut, Diagnostic> {
    check_params(p)?;
    let (libs, start) = start_of(ctx)?;
    let mut counts = antenna_counts(ctx)?;
    let violations_before: u64 = counts.iter().sum();
    let rules_before = check_design(ctx, Scope::Routed, Masks::Router)?.3.len() as u64;
    let mut rules = rules_before;
    let mut out = RepairAntennasOut::at_start(violations_before, rules_before, &start);
    // The figures of the design after the last round kept.
    let mut kept = start;
    let mut left_over = violations_before;
    // The nets whose held hops were released in a round kept: they take no hop that conflicts
    // with other wiring in the rounds after it, so their gates go to the diodes.
    let mut avoid: Vec<u32> = Vec::new();
    // The hops of the rounds kept, by net: every later ECO holds them.
    let mut carried: Vec<HeldHops> = Vec::new();
    // Hops against other wiring are on until a round that made one cannot stay.
    let mut conflicts = Conflicts::Wiring;
    for round in 1..=p.max_rounds {
        if left_over == 0 {
            out.stop = String::from("clean");
            break;
        }
        let before = Before {
            libs: &libs,
            rules,
            left_over,
            kept: out.rounds_kept,
        };
        let held = (&avoid[..], &carried[..]);
        let Some((mark, a)) = run_round(ctx, p, eco, (round, &before), (&mut conflicts, held))?
        else {
            // The ECO refused the wiring after rounds were kept: they stay, this one is gone.
            out.stop = String::from("rejected");
            break;
        };
        let released: &[u32] = a.eco.as_ref().map_or(&[], |e| &e.released);
        note_released(ctx, round, released);
        let mut ro = a.round_out(round, left_over, layers_of(&libs, &counts, &a.after));
        if !a.changed {
            // Nothing to take back: the round did nothing.
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            ro.violations_after = left_over;
            ro.layers = layers_of(&libs, &counts, &counts);
            ro.wire_dbu = kept.wire_dbu;
            ro.vias = kept.vias;
            out.rounds.push(ro);
            out.stop = String::from("no_fix");
            break;
        }
        if let Some((stop, why)) = &a.cause {
            ctx.db.back_to(mark).map_err(Diagnostic::from)?;
            ctx.env.emit(Diagnostic::new(
                ANTENNA_ROUND_BACK,
                format!("round {round} taken back: {why}"),
            ));
            out.rounds.push(ro);
            (*stop).clone_into(&mut out.stop);
            break;
        }
        ctx.db.release_mark(mark).map_err(Diagnostic::from)?;
        ro.kept = true;
        out.rounds.push(ro);
        out.add_kept(&a.work, released.len() as u64);
        carried = a.held;
        avoid.extend(released);
        avoid.sort_unstable();
        avoid.dedup();
        counts = a.after;
        left_over = a.total_after;
        rules = a.rules_after;
        kept = a.totals;
        out.stop = String::from(if left_over == 0 { "clean" } else { "rounds" });
    }
    out.violations_after = left_over;
    out.rule_violations_after = rules;
    out.set_end(&kept);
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
    use super::{
        Attempt, EcoFigures, EcoRan, HeldHops, Totals, Work, eco_passes, hop_fallback, judge,
        settle_wanted,
    };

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

    /// The runs of `eco_passes` with `figures` as the answer of each run: the nets each run held,
    /// and the result. `fresh` are the nets of this round, the others are held from the rounds
    /// before.
    fn passes(
        nets: &[u32],
        fresh: &[u32],
        mut figures: impl FnMut(usize, &[u32]) -> EcoFigures,
    ) -> (Vec<Vec<u32>>, EcoRan, Vec<u32>) {
        let mut ctx = craft_kernel::Ctx::new(craft_db::Db::new());
        let mut hops: Vec<HeldHops> = nets
            .iter()
            .map(|&net| HeldHops {
                net,
                wires: Vec::new(),
                vias: Vec::new(),
            })
            .collect();
        let mut held: Vec<Vec<u32>> = Vec::new();
        let ran = eco_passes(
            &mut ctx,
            &mut |_, _, h| {
                let now: Vec<u32> = h.iter().map(|x| x.net).collect();
                let f = figures(held.len(), &now);
                held.push(now);
                Ok(f)
            },
            0,
            &mut hops,
            fresh,
        )
        .unwrap();
        (held, ran, hops.iter().map(|h| h.net).collect())
    }

    #[test]
    fn a_round_with_no_hold_runs_the_eco_at_most_three_times_whatever_it_leaves_open() {
        let (held, ran, _) = passes(&[], &[], |_, _| EcoFigures {
            opens: 1,
            ..EcoFigures::default()
        });
        assert_eq!(held.len(), 3);
        assert_eq!(
            (ran.figures.1, ran.unresolved, ran.released),
            (1, false, vec![])
        );
    }

    #[test]
    fn a_release_is_followed_by_a_run_without_the_hold_whatever_the_runs_before_it_were() {
        // Three runs answer an open net, the last of them fails the hold of net 7: the run after
        // it holds nothing, and the count of runs for opens is not used up by the release.
        let (held, ran, left) = passes(&[7], &[7], |k, h| EcoFigures {
            opens: u64::from(k < 3),
            failed: if k == 2 { h.to_vec() } else { Vec::new() },
            ..EcoFigures::default()
        });
        assert_eq!(held, [vec![7], vec![7], vec![7], vec![]]);
        assert_eq!(
            (ran.released, ran.unresolved, left),
            (vec![7], false, vec![])
        );
    }

    #[test]
    fn a_round_runs_the_eco_at_most_five_times_and_a_hold_that_fails_in_the_last_is_unresolved() {
        // Four nets, each failing in the first run that holds it: two releases are allowed.
        let (held, ran, left) = passes(&[1, 2, 3, 4], &[1, 2, 3, 4], |_, h| EcoFigures {
            opens: 1,
            failed: h.first().map(|&n| vec![n]).unwrap_or_default(),
            ..EcoFigures::default()
        });
        assert_eq!(held.len(), 5, "{held:?}");
        assert_eq!(ran.released, [1, 2]);
        assert!(ran.unresolved);
        assert_eq!(left, [3, 4]);
    }

    #[test]
    fn a_hold_of_an_earlier_hop_that_fails_with_the_releases_used_up_is_released_and_noted() {
        // Three earlier hops, one fails in each run: the third fails when two runs followed a
        // release already. It leaves the held set all the same, so it is released and noted, and
        // no hold of a hop of an earlier round is left that failed.
        let (held, ran, left) = passes(&[1, 2, 3], &[], |_, h| EcoFigures {
            failed: h.first().map(|&n| vec![n]).unwrap_or_default(),
            ..EcoFigures::default()
        });
        assert_eq!(held, [vec![1, 2, 3], vec![2, 3], vec![3]], "{held:?}");
        assert_eq!(
            (ran.released, ran.unresolved, left),
            (vec![1, 2, 3], false, vec![])
        );
    }

    #[test]
    fn holds_of_earlier_hops_that_fail_do_not_use_the_releases_of_the_hops_of_the_round() {
        // Two earlier hops fail one after the other and then the hop of this round fails: it is
        // released as it would be with no earlier hop, so it is not unresolved.
        let (held, ran, left) = passes(&[1, 2, 3], &[3], |_, h| EcoFigures {
            failed: h.first().map(|&n| vec![n]).unwrap_or_default(),
            ..EcoFigures::default()
        });
        assert_eq!(
            held,
            [vec![1, 2, 3], vec![2, 3], vec![3], vec![]],
            "{held:?}"
        );
        assert_eq!(
            (ran.released, ran.unresolved, left),
            (vec![1, 2, 3], false, vec![])
        );
    }

    #[test]
    fn a_dead_hop_the_eco_released_leaves_the_held_set_and_asks_for_no_run() {
        // Net 2 had a dead hop on a loop and the run took it out: it is released and noted, the
        // others stay held, and no second run follows.
        let gone = |net| HeldHops {
            net,
            wires: Vec::new(),
            vias: Vec::new(),
        };
        let (held, ran, left) = passes(&[1, 2, 3], &[2], |_, _| EcoFigures {
            released: vec![gone(2)],
            ..EcoFigures::default()
        });
        assert_eq!(held, [vec![1, 2, 3]], "{held:?}");
        assert_eq!(
            (ran.released, ran.unresolved, left),
            (vec![2], false, vec![1, 3])
        );
    }

    #[test]
    fn a_net_that_released_a_dead_hop_keeps_its_other_hops_held_and_judged() {
        // Net 2 released one hop and keeps another, which fails in the same run: the net stays
        // held with the hop it keeps, and the failed hold is released with a run after it.
        let via = |x| sc_route::antenna::NewVia {
            lib: 0,
            at: craft_core::geom::Point { x, y: 0 },
            shapes: Vec::new(),
        };
        let both = HeldHops {
            net: 2,
            wires: Vec::new(),
            vias: vec![via(1), via(2)],
        };
        let kept = HeldHops {
            vias: vec![via(2)],
            ..both.clone()
        };
        let mut ctx = craft_kernel::Ctx::new(craft_db::Db::new());
        let mut hops = vec![both];
        let mut seen: Vec<Vec<HeldHops>> = Vec::new();
        let ran = eco_passes(
            &mut ctx,
            &mut |_, _, h| {
                seen.push(h.to_vec());
                Ok(if seen.len() == 1 {
                    EcoFigures {
                        released: vec![kept.clone()],
                        failed: vec![2],
                        ..EcoFigures::default()
                    }
                } else {
                    EcoFigures::default()
                })
            },
            0,
            &mut hops,
            &[2],
        )
        .unwrap();
        assert_eq!(
            seen.len(),
            2,
            "the failed hold of the kept hop asks for a run"
        );
        // The failed hold of the hop it kept is released in turn: the run after holds nothing.
        assert_eq!(seen[1], Vec::<HeldHops>::new());
        assert_eq!((ran.released, ran.unresolved), (vec![2], false));
        assert_eq!(hops, Vec::<HeldHops>::new());
    }

    #[test]
    fn a_failed_hold_of_an_earlier_hop_is_never_unresolved_and_one_of_this_round_is() {
        // The same failure in the last run: of an earlier hop with nothing fresh, and of a
        // fresh one with the releases used up.
        let fails = |_: usize, h: &[u32]| EcoFigures {
            failed: h.to_vec(),
            opens: 1,
            ..EcoFigures::default()
        };
        let (_, ran, _) = passes(&[1, 2, 3, 4], &[], fails);
        assert!(!ran.unresolved);
        let (_, ran, _) = passes(&[1, 2, 3, 4], &[1, 2, 3, 4], |_, h| EcoFigures {
            failed: h.first().map(|&n| vec![n]).unwrap_or_default(),
            opens: 1,
            ..EcoFigures::default()
        });
        assert!(ran.unresolved);
    }

    /// A round that stands stalled with one violation left after a change.
    fn stalled(unresolved: bool) -> Attempt {
        Attempt {
            work: Work::default(),
            eco: Some(EcoRan {
                figures: (0, 0, 0),
                released: Vec::new(),
                unresolved,
            }),
            held: Vec::new(),
            changed: true,
            rules_after: 0,
            opens: 0,
            rerouted: 0,
            after: vec![1],
            total_after: 1,
            totals: Totals {
                wire_dbu: 0,
                vias: 0,
                cells: 0,
                area_um2: 0.0,
            },
            cause: Some(("stalled", String::from("1 violations after, 1 before"))),
        }
    }

    #[test]
    fn a_stalled_round_gets_another_pass_unless_a_hold_of_its_hops_failed_with_no_release_left() {
        assert!(settle_wanted(&stalled(false)));
        assert!(!settle_wanted(&stalled(true)));
        let mut a = stalled(false);
        a.cause = Some(("rejected", String::from("1 nets are open")));
        assert!(!settle_wanted(&a));
        let mut a = stalled(false);
        a.total_after = 0;
        assert!(!settle_wanted(&a));
    }

    #[test]
    fn hops_against_other_wiring_fall_back_on_a_cause_or_a_hold_that_failed_and_not_otherwise() {
        assert_eq!(hop_fallback(0, Some("stalled"), true), None);
        assert_eq!(hop_fallback(2, None, false), None);
        assert_eq!(
            hop_fallback(2, Some("3 nets are open"), false).as_deref(),
            Some("3 nets are open")
        );
        assert_eq!(
            hop_fallback(1, None, true).as_deref(),
            Some("a hold failed with no release left")
        );
    }
}
