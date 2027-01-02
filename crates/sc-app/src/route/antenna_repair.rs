//! `route.antenna`: repairs the antenna violations of the routed nets with jumpers, by the
//! engine of `sc_route::antenna`. The wires and vias of a design by net are read here (the
//! engine reads no `Design`).

#![allow(
    clippy::many_single_char_names,
    reason = "the names of a row table (d, g, s, v, w) and of a coordinate"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::geom::{Orient, turn_rect};
use sc_core::id::{LayerId, NetId, SegId};
use sc_db::{Design, LibSet, RouteKind, RouteShape, RouteStatus, Seg, SegForm, Via, ViaRef};
use sc_drc::antenna::{self, AntennaTech, Dropped, Gathered, Nets};
use sc_drc::extract::{ViaShapes, seg_rect_at, via_shapes};
use sc_drc::{Store, Tech};
use sc_format::IO0002;
use sc_kernel::{Csr, Ctx, csr_from_pairs};
use sc_route::antenna::model::{NetBuf, ViaEl, Wire};
use sc_route::antenna::{
    HeldHops, HopVia, LayerGeom, Options, Reason, RepairTech, Source, repair_with,
};
use sc_route::codes::{ANTENNA_LEFT, ANTENNA_NO_WIRING, ANTENNA_REMAINS, ANTENNA_REPAIRED};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::check::{RequireParam, layer_name};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(AntennaRepairCmd));
}

/// The parameters of `route.antenna`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AntennaRepairParams {
    /// Whether a gate that keeps its violation fails the step (`clean`) or is only reported
    /// (`report`). There is no default.
    pub require: RequireParam,
    /// A file for every gate that keeps a violation, one line each: net, layer, oxide model,
    /// gate and the reason, sorted by net name, layer and gate. A viewer server writes no file.
    #[serde(default)]
    pub left_out: Option<String>,
}

/// The violations of one layer before and after the repair.
#[derive(Debug, Serialize, JsonSchema)]
pub struct LayerRepair {
    /// The layer name.
    pub layer: String,
    /// The violations before.
    pub before: u64,
    /// The violations after.
    pub after: u64,
}

/// The output of `route.antenna`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AntennaRepairOut {
    /// The violations before (one per gate, layer, oxide model and kind).
    pub violations_before: u64,
    /// The violations after.
    pub violations_after: u64,
    /// The nets with a violation before.
    pub nets_with_violations: u64,
    /// The nets that got a hop.
    pub nets_repaired: u64,
    /// The hops made.
    pub hops: u64,
    /// The hops made against the wiring of other nets (zero for this command: `route.repair_antennas`
    /// makes them and moves that wiring away).
    pub hops_forced: u64,
    /// The vias added.
    pub vias_added: u64,
    /// The wire moved to the layer above by the hops, in DBU of centre line. The wire of each
    /// net is as long as before: a hop replaces the stretch it spans.
    pub hop_wire_dbu: u64,
    /// The rounds of planning the nets needed.
    pub rounds: u32,
    /// The layers with a violation before or after.
    pub layers: Vec<LayerRepair>,
    /// The gates that keep a violation, by reason.
    pub gates_left: BTreeMap<String, u64>,
}

pub(super) struct AntennaRepairCmd;

/// The wires and vias of the nets with a violation, and the pins through the gathered design.
struct DesignSource<'a> {
    d: &'a Design,
    g: &'a Gathered<'a>,
    segs: Csr<u32>,
    vias: Csr<u32>,
    lib_vias: Vec<ViaShapes>,
    design_vias: Vec<ViaShapes>,
}

impl<'a> DesignSource<'a> {
    fn new(
        d: &'a Design,
        libs: &LibSet,
        g: &'a Gathered<'a>,
        nets: &[u32],
    ) -> Result<Self, Diagnostic> {
        let n = d.nets.len() as usize;
        let mut keep = vec![false; n];
        for &x in nets {
            if let Some(k) = keep.get_mut(x as usize) {
                *k = true;
            }
        }
        let s = &d.segs;
        let seg_pairs: Vec<(u32, u32)> = (0..s.len())
            .filter(|&r| {
                *s.alive.get(r)
                    && *s.kind.get(r) == RouteKind::Regular
                    && *s.form.get(r) != SegForm::Virtual
                    && keep[s.net.get(r).raw() as usize]
            })
            .map(|r| (s.net.get(r).raw(), r))
            .collect();
        let v = &d.vias;
        let via_pairs: Vec<(u32, u32)> = (0..v.len())
            .filter(|&r| {
                *v.alive.get(r)
                    && *v.kind.get(r) == RouteKind::Regular
                    && keep[v.net.get(r).raw() as usize]
            })
            .map(|r| (v.net.get(r).raw(), r))
            .collect();
        let (lib_vias, design_vias) = via_shapes(d, libs);
        Ok(DesignSource {
            d,
            g,
            segs: csr_from_pairs(n, &seg_pairs)?,
            vias: csr_from_pairs(n, &via_pairs)?,
            lib_vias,
            design_vias,
        })
    }
}

impl Source for DesignSource<'_> {
    fn count(&self) -> usize {
        self.segs.rows()
    }

    fn cost(&self, n: usize) -> u32 {
        let k = self.segs.row(n).len() + self.vias.row(n).len();
        if k == 0 {
            0
        } else {
            u32::try_from(k)
                .unwrap_or(u32::MAX)
                .saturating_add(self.g.cost(n).min(1024))
        }
    }

    fn load<'a>(&'a self, n: usize, buf: &mut NetBuf<'a>) {
        let d = self.d;
        let s = &d.segs;
        for &r in self.segs.row(n) {
            let (Some(rect), Ok(layer)) =
                (seg_rect_at(d, r), u16::try_from(s.layer.get(r).index()))
            else {
                continue;
            };
            let width = *s.width.get(r);
            let half = width / 2;
            let ext = (
                s.ext_a.get(r).unwrap_or(half),
                s.ext_b.get(r).unwrap_or(half),
            );
            let movable = *s.form.get(r) == SegForm::Path
                && *s.status.get(r) == RouteStatus::Routed
                && *s.kind.get(r) == RouteKind::Regular;
            buf.wires.push(Wire::of_seg(
                r,
                layer,
                (*s.a.get(r), *s.b.get(r)),
                width,
                ext,
                movable,
                rect,
            ));
        }
        let w = &d.vias;
        for &r in self.vias.row(n) {
            let list = match *w.via.get(r) {
                ViaRef::Lib(i) => self.lib_vias.get(i as usize),
                ViaRef::Design(id) => self.design_vias.get(id.raw() as usize),
            };
            let Some(Some(list)) = list else { continue };
            let (at, o) = (*w.at.get(r), *w.orient.get(r));
            buf.vias.push(ViaEl {
                row: r,
                shapes: list
                    .iter()
                    .filter_map(|&(l, q)| Some((l, turn_rect(q, o, at)?)))
                    .collect(),
            });
        }
        let mut left = Dropped::default();
        let _ = self
            .g
            .load(n, &mut buf.pins, &mut buf.pin_shapes, &mut left);
    }
}

/// The technology of the repair from the library: the next routing layer above each routing
/// layer of the antenna stack, the via between them (the `DEFAULT` one when there are several,
/// else the first), and the widths and directions of the layers.
fn repair_tech<'a>(libs: &LibSet, antenna: &'a AntennaTech, drc: &'a Tech) -> RepairTech<'a> {
    use sc_db::library::{Direction, LayerKind};
    let lib_layers = libs.layers();
    let layers: Vec<Option<LayerGeom>> = lib_layers
        .iter()
        .map(|l| {
            (l.kind == LayerKind::Routing).then_some(LayerGeom {
                horizontal: matches!(l.direction, Some(Direction::Horizontal)),
                width: l.width,
            })
        })
        .collect();
    let mut hops: Vec<Option<HopVia>> = vec![None; lib_layers.len()];
    let routing: Vec<u16> = antenna
        .stack
        .iter()
        .filter(|s| !s.cut)
        .map(|s| s.lib)
        .collect();
    for w in routing.windows(2) {
        let (bottom, top) = (w[0], w[1]);
        let mut best: Option<(bool, usize)> = None;
        for (i, v) in libs.vias().iter().enumerate() {
            if v.bottom.index() != usize::from(bottom)
                || v.top.index() != usize::from(top)
                || v.shapes.is_empty()
            {
                continue;
            }
            if best.is_none_or(|(d, _)| !d && v.default) {
                best = Some((v.default, i));
            }
        }
        if let Some((_, i)) = best {
            let v = &libs.vias()[i];
            hops[usize::from(bottom)] = Some(HopVia {
                lib: u32::try_from(i).unwrap_or(u32::MAX),
                bottom,
                top,
                shapes: v
                    .shapes
                    .iter()
                    .filter_map(|s| Some((u16::try_from(s.layer.index()).ok()?, s.rect)))
                    .collect(),
            });
        }
    }
    RepairTech {
        antenna,
        drc,
        layers,
        hops,
    }
}

impl Command<Ctx> for AntennaRepairCmd {
    type Params = AntennaRepairParams;
    type Output = AntennaRepairOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.antenna",
            "Repair the antenna violations of the routed nets with jumpers",
            CommandKind::Mutation,
            Stability::Experimental,
            &[],
            &[],
        )
        .with_outputs(&["left_out"])
        .with_phases(&["gather", "check", "build", "repair", "commit"])
        .with_description(
            "Removes antenna violations of the routed nets (as `route.antenna_check` finds them) by short hops to the routing layer above, near the gate: a piece of wire on the layer of the violation is replaced by two vias and a wire on the layer above, so the partial net of the gate holds less metal while its layer is etched. No cell moves and no net is rerouted; only nets with a violation change.\n\n\
            For each violating gate, bottom layer first, the position of the hop is the farthest from the gate at which the ratio of the partial net is within its limit (the ratios and limits are those of `route.antenna_check`, including the diffusion of the driver and the cumulative limits), found with the ratio model itself. A hop is made only where it adds no design rule violation (the rules of `route.check`, on the shapes of the whole design), does not put a violation on the layer above and keeps the net connected. The nets are planned in parallel and taken in net order, so the result is the same at any thread count; a hop that would take the space of one taken before waits for a later round.\n\n\
            A gate that no hop fixes keeps its violation and is reported with its reason (`RTE0059`): `no_higher_layer`, `no_via`, `no_wire`, `over_limit`, `hop_violates`, `no_legal_place`, `wrong_way` or `cut_layer`. `require` is `clean` (a gate left is an error, `RTE0055`) or `report`. `left_out` writes the gates left. The step invalidates the parasitics.",
        )
        .with_examples(const { &[Example::script(
            "Repair the antenna violations of a routed DEF",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def bench/reference/routed-def/routed.def -label place
route.antenna -require report -label antenna
",
        )]})
        .with_see_also(&["route.antenna_check", "route.check"])
        .with_diagnostics(&[
            "RTE0058", "RTE0059", "RTE0055", "RTE0056", "RTE0057", "RTE0087", "DRC0102", "DRC0103", "DRC0104",
            "DRC0105", "DRC0210", "DRC0211", "DRC0212", "DRC0213", "DRC0214", "DRC0215",
            "DRC0216", "DRC0217", "IO0002", "KRN0002", "KRN0003",
        ])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[],
            &[Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: AntennaRepairParams) -> Result<AntennaRepairOut, Diagnostic> {
        run_with(ctx, &p, &Options::default()).map(|(out, _)| out)
    }
}

/// The step of `route.antenna` with the choices `opts`, and the hops it made as held metal: the
/// wires, vias and shapes of each net, in net order. `route.repair_antennas` calls it with
/// [`sc_route::antenna::Conflicts::Wiring`] and hands the held hops to the ECO.
pub(super) fn run_with(
    ctx: &mut Ctx,
    p: &AntennaRepairParams,
    opts: &Options<'_>,
) -> Result<(AntennaRepairOut, Vec<HeldHops>), Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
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
    let job = ctx.env.job.clone();
    let g = {
        let _p = ctx.env.live.phase("gather");
        antenna::gather(d, libs, &job)?
    };
    let c = {
        let _p = ctx.env.live.phase("check");
        antenna::check(&g, false, &job)?
    };
    for n in &c.notes {
        ctx.env.emit(n.clone());
    }
    let mut nets: Vec<u32> = c.rows.iter().map(|r| r.net).collect();
    nets.sort_unstable();
    nets.dedup();
    let (at, notes) = AntennaTech::new(libs.layers(), libs.layer_rules(), libs.dbu_per_micron());
    for n in notes {
        ctx.env.emit(n);
    }
    let (mut tech, notes) = Tech::ignoring_masks(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
    );
    for n in notes {
        ctx.env.emit(n);
    }
    if tech.wants_supply_nets() {
        let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
        tech.supply_nets = super::detailed::supply_rows(d, &supplies);
    }
    let rt = repair_tech(libs, &at, &tech);
    let mut store = build_store(ctx, d, libs, &tech, &job)?;
    let src = DesignSource::new(d, libs, &g, &nets)?;
    let outcome = {
        let _p = ctx.env.live.phase("repair");
        repair_with(&src, &rt, &mut store, &nets, &job, opts)?
    };
    drop(store);
    let (out, left_rows) = tally(d, libs, &rt, &c, &nets, &outcome);
    if let Some(path) = &p.left_out {
        write_left(path, libs, &left_rows)?;
    }
    record_metrics(&mut ctx.env.events, &out);
    ctx.env.emit(Diagnostic::new(
            ANTENNA_REPAIRED,
            format!(
                "{} of {} nets with a violation got {} hops ({} vias, {} DBU of wire moved to the layer above); violations {} before, {} after; {} rounds of planning",
                out.nets_repaired,
                out.nets_with_violations,
                out.hops,
                out.vias_added,
                out.hop_wire_dbu,
                out.violations_before,
                out.violations_after,
                out.rounds
            ),
        ));
    if !left_rows.is_empty() {
        let msg = left_message(libs, &out, &left_rows);
        ctx.env.emit(Diagnostic::new(ANTENNA_LEFT, msg.clone()));
        if p.require == RequireParam::Clean {
            return Err(Diagnostic::new(ANTENNA_REMAINS, msg));
        }
    }
    // The commit, after every check that can fail: one transaction, nets in order; none
    // when there is no hop.
    if out.hops > 0 {
        let masked = super::masks::masked_tracks(d, libs)?;
        if !masked.is_empty() {
            ctx.env.emit(Diagnostic::new(
                sc_route::codes::HOP_MASKS_UNJUDGED,
                format!(
                    "the legality check of the {} hops reads no masks; their wires and vias get the masks of their lines",
                    out.hops
                ),
            ));
        }
        commit_hops(
            ctx,
            &outcome,
            &super::masks::of_tracks(&masked, |_| Default::default()),
        )?;
    }
    Ok((out, outcome.held()))
}

/// A gate that keeps its violation: net name, layer, oxide model, gate name and reason.
type LeftRow = (String, u16, u8, String, Reason);

/// The store of every shape of the design, as `route.detailed` builds it.
fn build_store(
    ctx: &mut Ctx,
    d: &Design,
    libs: &LibSet,
    tech: &Tech,
    job: &sc_kernel::Job,
) -> Result<Store, Diagnostic> {
    let _p = ctx.env.live.phase("build");
    let supplies = sc_floorplan::pdn::supply::supply_pins(d)?;
    let supply = |_: u32, pin: &str| {
        supplies
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let (mut shapes, diags) = sc_drc::extract::shapes_of(d, libs, &supply)?;
    for x in diags {
        ctx.env.emit(x);
    }
    // The repair reads no masks.
    sc_drc::shape::clear_masks(&mut shapes);
    job.charge(shapes.len() as u64)?;
    Store::build(tech.clone(), shapes, sc_drc::Scope::Routed)
}

/// The counts and the gates left. The counts are those of the check, with the rows of the nets
/// that were planned replaced by the rows the plans end with.
fn tally(
    d: &Design,
    libs: &LibSet,
    rt: &RepairTech<'_>,
    c: &antenna::Checked,
    nets: &[u32],
    outcome: &sc_route::antenna::Outcome,
) -> (AntennaRepairOut, Vec<LeftRow>) {
    let layer_count = libs.layers().len();
    let mut before = vec![0u64; layer_count];
    let mut after = vec![0u64; layer_count];
    for (l, n) in c.counts.iter().enumerate() {
        before[l] = n.iter().sum();
        after[l] = before[l];
    }
    let mut out = AntennaRepairOut {
        violations_before: before.iter().sum(),
        violations_after: 0,
        nets_with_violations: nets.len() as u64,
        nets_repaired: 0,
        hops: 0,
        hops_forced: 0,
        vias_added: 0,
        hop_wire_dbu: 0,
        rounds: outcome.rounds,
        layers: Vec::new(),
        gates_left: BTreeMap::new(),
    };
    let mut left_rows: Vec<LeftRow> = Vec::new();
    // Every violating row of the check is of a planned net: their rows are replaced by the
    // rows the plans end with.
    for row in &c.rows {
        let n = sc_route::antenna::kinds_of(rt, row).len() as u64;
        after[usize::from(row.layer)] -= n;
    }
    for r in &outcome.nets {
        for row in &r.after {
            let n = sc_route::antenna::kinds_of(rt, row).len() as u64;
            after[usize::from(row.layer)] += n;
        }
        if !r.hops.is_empty() {
            out.nets_repaired += 1;
        }
        out.hops += r.hops.len() as u64;
        out.hops_forced += r.hops.iter().filter(|h| h.forced).count() as u64;
        out.vias_added += r.vias.len() as u64;
        out.hop_wire_dbu += r.hop_length;
        for l in &r.left {
            *out.gates_left
                .entry(l.reason.name().to_owned())
                .or_insert(0) += 1;
            let net = sc_io::def::write::net_name(d, NetId::new(l.net))
                .unwrap_or_else(|_| format!("net#{}", l.net));
            left_rows.push((
                net,
                l.layer,
                l.oxide,
                antenna::gate_name(d, libs, l.inst, l.pin),
                l.reason,
            ));
        }
    }
    out.violations_after = after.iter().sum();
    out.layers = (0..layer_count)
        .filter(|&l| before[l] > 0 || after[l] > 0)
        .map(|l| LayerRepair {
            layer: layer_name(libs, u16::try_from(l).unwrap_or(u16::MAX)),
            before: before[l],
            after: after[l],
        })
        .collect();
    sc_kernel::sort_by(&mut left_rows, |a, b| {
        (&a.0, a.1, a.2, &a.3).cmp(&(&b.0, b.1, b.2, &b.3))
    });
    (out, left_rows)
}

/// Writes the gates left to `path`, one line each.
fn write_left(path: &str, libs: &LibSet, left_rows: &[LeftRow]) -> Result<(), Diagnostic> {
    let mut text = String::from("net\tlayer\toxide\tgate\treason\n");
    for (net, layer, oxide, gate, reason) in left_rows {
        let _ = writeln!(
            text,
            "{net}\t{}\t{oxide}\t{gate}\t{}",
            layer_name(libs, *layer),
            reason.name()
        );
    }
    std::fs::write(path, text)
        .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))
}

/// The metrics of the step.
#[allow(clippy::cast_precision_loss, reason = "counts")]
fn record_metrics(ev: &mut sc_api::event::EventBuf, out: &AntennaRepairOut) {
    ev.metric(
        None,
        "route.antenna.violations_before",
        out.violations_before as f64,
    );
    ev.metric(
        None,
        "route.antenna.violations_after",
        out.violations_after as f64,
    );
    ev.metric(None, "route.antenna.hops", out.hops as f64);
    ev.metric(None, "route.antenna.hops_forced", out.hops_forced as f64);
    ev.metric(None, "route.antenna.vias_added", out.vias_added as f64);
    ev.metric(None, "route.antenna.hop_wire_dbu", out.hop_wire_dbu as f64);
}

/// The message of the gates that keep a violation: the count per reason with the first of each.
fn left_message(libs: &LibSet, out: &AntennaRepairOut, left_rows: &[LeftRow]) -> String {
    let mut text = String::new();
    for reason in Reason::ALL {
        let first = left_rows.iter().find(|r| r.4 == reason);
        if let Some(f) = first {
            let n = out.gates_left.get(reason.name()).copied().unwrap_or(0);
            let _ = write!(
                text,
                "{}{n} {} (first: net {} gate {} on {})",
                if text.is_empty() { "" } else { "; " },
                reason.name(),
                f.0,
                f.3,
                layer_name(libs, f.1)
            );
        }
    }
    format!(
        "{} gates keep an antenna violation: {text}",
        left_rows.len()
    )
}

/// The commit: one transaction, nets in order.
fn commit_hops(
    ctx: &mut Ctx,
    outcome: &sc_route::antenna::Outcome,
    masks: &sc_route::masks::WireMasks,
) -> Result<(), Diagnostic> {
    let _p = ctx.env.live.phase("commit");
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let lib_vias = d.libs.clone();
    let mut t = ctx.db.begin();
    for r in &outcome.nets {
        let net = NetId::new(r.net);
        // A piece of a wire that is split keeps its mask.
        let kept = |layer: u16, a: sc_core::geom::Point, b: sc_core::geom::Point| {
            let within = |p: sc_core::geom::Point, q: sc_core::geom::Point, x: i32, y: i32| {
                p.x.min(q.x) <= x && x <= p.x.max(q.x) && p.y.min(q.y) <= y && y <= p.y.max(q.y)
            };
            r.removed
                .iter()
                .filter(|&&row| d.segs.layer.get(row).index() == usize::from(layer))
                .find(|&&row| {
                    let (p, q) = (*d.segs.a.get(row), *d.segs.b.get(row));
                    within(p, q, a.x, a.y) && within(p, q, b.x, b.y)
                })
                .and_then(|&row| *d.segs.mask.get(row))
        };
        for &row in &r.removed {
            t.delete_seg(SegId::new(row)).map_err(Diagnostic::from)?;
        }
        for w in &r.wires {
            t.add_seg(Seg {
                mask: kept(w.layer, w.a, w.b).or_else(|| masks.wire(w.layer, w.a, w.b)),
                net,
                layer: LayerId::new(u32::from(w.layer)),
                a: w.a,
                b: w.b,
                width: w.width,
                ext_a: w.ext_a,
                ext_b: w.ext_b,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
                form: SegForm::Path,
            })
            .map_err(Diagnostic::from)?;
        }
        for v in &r.vias {
            let mask = lib_vias
                .as_ref()
                .and_then(|l| l.vias().get(v.lib as usize))
                .map_or(sc_core::mask::ViaMask::NONE, |x| {
                    let lib = |l: LayerId| u16::try_from(l.index()).unwrap_or(u16::MAX);
                    masks.via(lib(x.bottom), lib(x.top), v.at)
                });
            t.add_via(Via {
                mask,
                net,
                via: ViaRef::Lib(v.lib),
                at: v.at,
                orient: Orient::N,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .map_err(Diagnostic::from)?;
        }
    }
    let _ = t.commit("route.antenna");
    Ok(())
}
