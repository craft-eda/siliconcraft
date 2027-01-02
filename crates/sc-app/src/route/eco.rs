//! `route.eco`: the nets of a routed design that changed are routed again, the others keep their
//! wiring shape by shape.

#![allow(
    clippy::many_single_char_names,
    reason = "the design, the library, the grid and the wiring of one pass"
)]

use std::collections::BTreeMap;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::geom::Point;
use craft_core::id::NetId;
use craft_db::{Design, LibSet, RouteKind, SegForm, ViaRef};
use craft_format::IO0002;
use craft_kernel::Ctx;
use sc_drc::{Class, Scope, Store};
use sc_route::RouteDetailedKnobs;
use sc_route::antenna::HeldHops;
use sc_route::codes::REPAIR_STOP;
use sc_route::codes::{ECO_BAD_WIRING, ECO_NO_WIRING, ECO_SUMMARY, NO_GUIDES};
use sc_route::detailed::eco::{Why, route_eco};
use sc_route::detailed::held::{Held, HeldNet};
use sc_route::detailed::repair::RepairStop;
use sc_route::detailed::{DetailedInput, DetailedOptions, RoutedNet, RoutedVia, RoutedWire};
use sc_route::groute::{GROUTE, Groute};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::check::{Masks, RuleCount, check_design, rule_counts, tally, violations_text};
use super::detailed::{
    PHASES, Prepared, Replace, StopOut, commit, effort_of, emit_iteration, last_row_of, prepare,
    stall_note, stall_of, stop_of,
};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(RouteEcoCmd));
}

/// The parameters of `route.eco`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteEcoParams {
    /// A file for every violation after the pass, as `route.check` writes it.
    #[serde(default)]
    pub violations_out: Option<String>,
    /// The rule violations the design had before the change. The repair ends when no changed net
    /// is open and the violations are no more than this; without it the repair runs until none is
    /// left or the last row.
    #[serde(default)]
    pub allowed_violations: Option<u64>,
}

/// The output of `route.eco`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteEcoOut {
    /// The nets with a route.
    pub nets: u64,
    /// The nets found changed with no wiring.
    pub new_nets: u64,
    /// The nets found changed whose pins the wiring does not join.
    pub open_pin_nets: u64,
    /// The nets found changed with wiring that joins none of their pins.
    pub dangling_nets: u64,
    /// The nets with a pin the wiring does not reach whose wiring joins their other pins: the
    /// wiring stays and the pin is joined to it in a window.
    pub new_pin_nets: u64,
    /// The nets of `new_pin_nets` whose window failed and that lost all their wiring.
    pub fell_back_nets: u64,
    /// The nets that are gone and whose wiring was removed.
    pub removed_nets: u64,
    /// The nets whose wiring differs from the wiring before: the changed nets and the nets the
    /// repair ripped up.
    pub rerouted_nets: u64,
    /// The wires and vias written back.
    pub wires: u64,
    /// The vias written back.
    pub vias: u64,
    /// The nets not connected.
    pub opens: u64,
    /// The violations of `sc-drc` over the regular wiring after the pass.
    pub violations: u64,
    /// The nets whose routes hold a loop (`RTE0078`).
    pub loops: u64,
    /// The nets with held metal, which the repair kept and the other nets routed around (zero
    /// for the command alone: only `route.repair_antennas` holds hops).
    pub held_nets: u64,
    /// The held nets whose held metal is not whole at the end or has a hop end with no metal
    /// of the net below it.
    pub held_open: u64,
    /// The held nets with a rule violation on their held metal after the pass.
    pub held_in_violation: u64,
    /// The rule kinds with violations, in code order.
    pub rules: Vec<RuleCount>,
    /// The rule that stopped the repair.
    pub stop: StopOut,
}

pub(super) struct RouteEcoCmd;

/// The phases a run opens only in some cases: those of the repair, and the plan of the ECO.
pub(super) const OPTIONAL_PHASES: &[&str] = &[
    "swap_access",
    "repair_build",
    "check",
    "clips",
    "claim",
    "congest",
    "cut",
    "rip",
    "edit",
    "repair",
    "rebuild",
    "compact",
    "best",
    "eco_plan",
    "eco_reset",
    "loops",
];

/// The wiring rows of one net, by table row.
#[derive(Default)]
struct Wiring {
    segs: Vec<u32>,
    vias: Vec<u32>,
}

/// The regular wiring of the design by net row.
fn wiring_of(d: &Design) -> BTreeMap<u32, Wiring> {
    let mut out: BTreeMap<u32, Wiring> = BTreeMap::new();
    for r in 0..d.segs.len() {
        if *d.segs.alive.get(r) && *d.segs.kind.get(r) == RouteKind::Regular {
            out.entry(d.segs.net.get(r).raw()).or_default().segs.push(r);
        }
    }
    for r in 0..d.vias.len() {
        if *d.vias.alive.get(r) && *d.vias.kind.get(r) == RouteKind::Regular {
            out.entry(d.vias.net.get(r).raw()).or_default().vias.push(r);
        }
    }
    out
}

/// The metal of the wiring rows of net `k` as the router holds it, or the reason the wiring is
/// no metal of the router.
fn metal_of(
    d: &Design,
    libs: &LibSet,
    input: &DetailedInput,
    w: &Wiring,
) -> Result<RoutedNet, String> {
    let mut out = RoutedNet::default();
    for &r in &w.segs {
        if *d.segs.form.get(r) == SegForm::Virtual {
            continue;
        }
        let lib = d.segs.layer.get(r).index();
        let Some(l) = input.layers.iter().position(|x| usize::from(x.lib) == lib) else {
            return Err(format!(
                "a wire on layer {lib}, which is not a routing layer"
            ));
        };
        let layer = &input.layers[l];
        let (a, b) = (*d.segs.a.get(r), *d.segs.b.get(r));
        let half = layer.width / 2;
        let straight = a.x == b.x || a.y == b.y;
        let width_ok = *d.segs.width.get(r) == layer.width;
        let ext_ok = [d.segs.ext_a.get(r), d.segs.ext_b.get(r)]
            .iter()
            .all(|e| e.is_none_or(|e| e == half));
        let id = *d.segs.layer.get(r);
        let wider = libs.wire_width(id, a.y == b.y);
        if straight && !width_ok && *d.segs.width.get(r) == wider {
            return Err(format!(
                "a wire from ({}, {}) to ({}, {}) against the direction of layer `{}`, with the width {wider} that the technology has for such wires; the router makes none there and would take it as {} wide",
                a.x,
                a.y,
                b.x,
                b.y,
                libs.layers()[lib].name,
                layer.width
            ));
        }
        if !straight || !width_ok || !ext_ok {
            return Err(format!(
                "a wire from ({}, {}) to ({}, {}) that is not a straight path of the width of its layer",
                a.x, a.y, b.x, b.y
            ));
        }
        out.wires.push(RoutedWire {
            layer: u8::try_from(l).unwrap_or(u8::MAX),
            a,
            b,
        });
    }
    for &r in &w.vias {
        let name = match *d.vias.via.get(r) {
            ViaRef::Lib(i) => libs.vias().get(i as usize).map(|v| v.name.clone()),
            ViaRef::Design(id) => {
                Some(d.names.get(d.via_defs.name.get(id.raw()).raw()).to_string())
            }
        };
        let at: Point = *d.vias.at.get(r);
        let found = name
            .as_ref()
            .and_then(|n| input.vias.iter().position(|v| &v.name == n));
        match found {
            Some(v) if *d.vias.orient.get(r) == craft_core::geom::Orient::N => {
                out.vias.push(RoutedVia {
                    via: u32::try_from(v).unwrap_or(u32::MAX),
                    at,
                });
            }
            _ => {
                return Err(format!(
                    "a via at ({}, {}) that is none of the vias of the router",
                    at.x, at.y
                ));
            }
        }
    }
    out.wires.sort_unstable();
    out.vias.sort_unstable();
    Ok(out)
}

fn net_name(d: &Design, row: u32) -> String {
    sc_io::def::write::net_name(d, NetId::new(row)).unwrap_or_else(|_| format!("net#{row}"))
}

impl Command<Ctx> for RouteEcoCmd {
    type Params = RouteEcoParams;
    type Output = RouteEcoOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.eco",
            "ECO routing: routes the nets that changed after a detailed route again and keeps the wiring of the others",
            CommandKind::Mutation,
            Stability::Experimental,
            &["route.detailed", "route.pin_access", "run.effort"],
            &[],
        )
        .with_outputs(&["violations_out"])
        .with_phases(PHASES)
        .with_optional_phases(OPTIONAL_PHASES)
        .with_description(
            "Takes a design with the regular wiring of a detailed route, in which nets changed (a pin added or moved, a net added or removed) and gives back a routed design. The changed nets are found from the design: a net with no wiring, a net with a pin that no access via of its wiring reaches or whose pins the wiring does not join, and a net with wiring that joins none of its pins. A net with a pin its wiring does not reach, whose wiring joins its other pins, keeps that wiring, less the wiring that lies on no path between two of its pins (a branch that ends in no pin is cut back to the node where it leaves the wiring that is needed; held antenna hops stay): in rows 0 and 1 the clip of the open pin removes the wiring of the net inside the clip only and joins the open pin, the other pins and the points where the kept wiring leaves the clip, and a net still open after row 1 loses all its wiring like the others (`fell_back_nets`). The wiring of the other changed nets is removed and row 0 of the detailed router routes them in the clips of their guides, with the track assignment of those nets alone; the guide of a net is the `GCell`s of the wiring it keeps, with an L from each new pin, or, for a net that starts again, the tree of its pins in their box. The wiring of the other nets stays as it is, shape by shape, with the points their pins end at. While a changed net is open or a violation is left, rows 1 and 2 remove the wiring of the changed nets again and route them from nothing in the clips of their guides, where the reference makes only the nets without initial routing incremental (it rips them clip by clip and runs these iterations only while markers are left). The rows from 3 on run as in `route.detailed`: the clips that meet a violation, wherever it is, rip up and route their nets again, so wiring that a moved cell now hits is repaired, and a changed net that forces a neighbour out takes the neighbour's route with it. The repair stops when no violation is left and no changed net is open (`clean`), or, with `allowed_violations` (the violations the design had before the change), when no changed net is open and no more violations than that are left (`settled`); with no violation left and a changed net open it stops at the next row by the rule `open`. The wiring of nets that are gone is removed. The pin access is computed for the whole design again; it takes under a second on a design of 10^5 cells because instances with the same signature share one analysis. One pass over the design loads the shapes and checks every tile; the search work is that of the clips that meet a changed net or a violation. The knobs are those of `route.detailed` (`run.effort`, `route.detailed.iterations`). The output is the same at any thread count. A net that stays open is named in `RTE0023`; the changed nets found are the note `RTE0062`. Wiring the router does not make is `RTE0061`; a design without wiring is `RTE0060`. The command provides `detailed_routed`, the fact that every command that edits netlist or placement breaks, so a step that needs wiring that fits the design can require it after the ECO.",
        )
        .with_examples(const { &[Example::script(
            "Detailed routing, then ECO routing of the same design",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_placed_def -def crates/sc-io/testdata/def/sky130_flat.def -label place
route.global -tile_um 6.9 -min_layer met1 -max_layer met5 -label global
route.detailed -label detailed
route.eco -label eco
",
        )]})
        .with_see_also(&["route.detailed", "route.check", "route.global"])
        .with_diagnostics(&[
            "RTE0023", "RTE0041", "RTE0078", "RTE0085", "RTE0060", "RTE0061", "RTE0062", "RTE0086", "RTE0088", "RTE0089", "RTE0012", "RTE0013",
            "RTE0014", "RTE0020", "RTE0021", "RTE0022", "RTE0024", "IO0002", "KRN0002", "KRN0003",
            "DRC0090",
        ])
        .with_summary(&[
            "route.eco.rerouted_nets",
            "route.eco.opens",
            "route.eco.violations",
        ])
        .with_facts(
            &[
                Fact::Library,
                Fact::Netlist,
                Fact::Floorplan,
                Fact::Placed,
            ],
            &[Fact::DetailedRouted],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RouteEcoParams) -> Result<RouteEcoOut, Diagnostic> {
        run_held(ctx, &p, &[]).map(|(out, _, _)| out)
    }
}

/// The metal of the hops `h` as the router reads it, `None` when a layer or a via of it is not in
/// the input.
fn route_of_hops<'a>(
    via_name: &dyn Fn(u32) -> Option<&'a str>,
    input: &DetailedInput,
    h: &HeldHops,
) -> Option<RoutedNet> {
    let mut route = RoutedNet::default();
    for w in &h.wires {
        let l = input
            .layers
            .iter()
            .position(|x| x.lib == w.layer)
            .and_then(|l| u8::try_from(l).ok())?;
        route.wires.push(RoutedWire {
            layer: l,
            a: w.a,
            b: w.b,
        });
    }
    for v in &h.vias {
        let i = via_name(v.lib).and_then(|n| input.vias.iter().position(|x| x.name == n))?;
        route.vias.push(RoutedVia {
            via: u32::try_from(i).unwrap_or(u32::MAX),
            at: v.at,
        });
    }
    Some(route)
}

/// The hops of the nets that released a dead hop, with the metal `released` says they keep (the
/// held metal of the net in the form of the router, by net): the wires and vias of a hop that
/// went are no longer in the list, so the net stays held with its other hops.
fn hops_left<'a>(
    via_name: &dyn Fn(u32) -> Option<&'a str>,
    input: &DetailedInput,
    hops: &[HeldHops],
    released: &[(u32, RoutedNet)],
) -> Vec<HeldHops> {
    let mut out = Vec::new();
    for (net, left) in released {
        let Some(h) = hops.iter().find(|h| h.net == *net) else {
            continue;
        };
        let keep_wire = |w: &sc_route::antenna::NewWire| {
            input
                .layers
                .iter()
                .position(|x| x.lib == w.layer)
                .and_then(|l| u8::try_from(l).ok())
                .is_some_and(|l| {
                    left.wires.contains(&RoutedWire {
                        layer: l,
                        a: w.a,
                        b: w.b,
                    })
                })
        };
        let keep_via = |v: &sc_route::antenna::NewVia| {
            via_name(v.lib)
                .and_then(|n| input.vias.iter().position(|x| x.name == n))
                .is_some_and(|i| {
                    left.vias.contains(&RoutedVia {
                        via: u32::try_from(i).unwrap_or(u32::MAX),
                        at: v.at,
                    })
                })
        };
        out.push(HeldHops {
            net: *net,
            wires: h.wires.iter().filter(|w| keep_wire(w)).copied().collect(),
            vias: h.vias.iter().filter(|v| keep_via(v)).cloned().collect(),
        });
    }
    out
}

/// The metal of `hops` as the router holds it: layers and vias of `input`, and the nets
/// (ascending) whose hops it cannot hold: a net that is not in the input (a net with fewer than
/// two accessible pins is left out of it), or a hop on a layer outside the range of the router or
/// with a via it does not have. Such a net is a failed hold, never an error: hops of earlier
/// rounds are held too and a change after their round (a cell moved, a pin lost) can leave them
/// without a place in the input, and the caller releases them.
fn held_of<'a>(
    via_name: &dyn Fn(u32) -> Option<&'a str>,
    input: &DetailedInput,
    hops: &[HeldHops],
) -> (Held, Vec<u32>) {
    let mut nets: Vec<HeldNet> = Vec::with_capacity(hops.len());
    let mut skipped: Vec<u32> = Vec::new();
    for h in hops {
        if input.net_index(h.net).is_none() {
            skipped.push(h.net);
            continue;
        }
        let Some(mut route) = route_of_hops(via_name, input, h) else {
            skipped.push(h.net);
            continue;
        };
        route.wires.sort_unstable();
        route.vias.sort_unstable();
        nets.push(HeldNet {
            net: h.net,
            route,
            shapes: h.shapes(),
        });
    }
    skipped.sort_unstable();
    skipped.dedup();
    (Held::new(nets), skipped)
}

/// The held metal after a run that released dead hops, and the hops the nets keep that released
/// one: the held set of `input` when none was released.
fn held_after(
    libs: &LibSet,
    input: &DetailedInput,
    hops: &[HeldHops],
    released: &[(u32, RoutedNet)],
) -> (Held, Vec<HeldHops>) {
    let via_name = |i: u32| libs.vias().get(i as usize).map(|x| x.name.as_str());
    let left = hops_left(&via_name, input, hops, released);
    if left.is_empty() {
        return (input.held.clone(), left);
    }
    let mut now: Vec<HeldHops> = hops
        .iter()
        .filter(|h| !left.iter().any(|l| l.net == h.net))
        .cloned()
        .collect();
    now.extend(left.iter().cloned());
    (held_of(&via_name, input, &now).0, left)
}

/// The values of `lists` once each, ascending.
fn sorted_union(lists: &[&[u32]]) -> Vec<u32> {
    let mut out: Vec<u32> = lists.iter().flat_map(|l| l.iter().copied()).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Sets the held metal of `input` to that of `hops` and gives the nets (ascending) it cannot hold.
fn hold(libs: &LibSet, input: &mut DetailedInput, hops: &[HeldHops]) -> Vec<u32> {
    let (held, unheld) = held_of(
        &|i| libs.vias().get(i as usize).map(|x| x.name.as_str()),
        input,
        hops,
    );
    input.held = held;
    unheld
}

/// The held nets (ascending) with a violation that touches their held metal.
fn held_violated(held: &Held, violations: &[sc_drc::Violation]) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    for v in violations {
        for o in v.owners.iter().flatten() {
            let sc_drc::Owner::Net(n) = *o else { continue };
            let Some(h) = held.of(n) else { continue };
            let r = v.rect;
            let meets = h.shapes.iter().any(|&(l, q)| {
                l == v.layer
                    && q.lo.x <= r.hi.x
                    && r.lo.x <= q.hi.x
                    && q.lo.y <= r.hi.y
                    && r.lo.y <= q.hi.y
            });
            if meets {
                out.push(n);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The step of `route.eco` with the hops of the antenna repair held (see
/// `sc_route::detailed::held`), and the held nets (rows, ascending) whose hold failed: the hold
/// is open at the end or the held metal has a rule violation on it, and the held nets (rows,
/// ascending) whose dead hop on a loop was released, as the hops they keep: no run follows.
pub(super) fn run_held(
    ctx: &mut Ctx,
    p: &RouteEcoParams,
    hops: &[HeldHops],
) -> Result<(RouteEcoOut, Vec<u32>, Vec<HeldHops>), Diagnostic> {
    let knobs = RouteDetailedKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let EcoInputs { g, libs, wiring } = eco_inputs(d)?;
    let Prepared {
        mut input,
        missing,
        unaccessed,
        tech,
        shapes,
        ..
    } = prepare(ctx, d, &libs, g, &|s| s.class != Class::Routed)?;
    ctx.env.job.charge(shapes.len() as u64)?;
    let metal = metals_of(d, &libs, &input, &wiring)?;
    let unheld = hold(&libs, &mut input, hops);
    let store = Store::build(tech, shapes, Scope::Routed)?;
    let effort = effort_of(&ctx.env.knobs)?;
    let o = detailed_options(&knobs, effort, &ctx.env.knobs);
    let units = sc_route::RowUnits {
        dbu_per_um: libs.dbu_per_micron(),
        layers: g.grid.layers.iter().map(|l| l.name.clone()).collect(),
    };
    let events = &mut ctx.env.events;
    // The wire of each layer after each row: the figures of the design at the end are those of
    // the state kept (the commit counts only the nets it writes).
    let mut wire_by_row: Vec<Vec<u64>> = Vec::new();
    let r = route_eco(
        &input,
        store,
        &metal,
        p.allowed_violations.unwrap_or(0),
        &sc_route::detailed::RunEnv {
            options: &o,
            job: &ctx.env.job,
            live: &ctx.env.live,
            rows: &units,
        },
        &mut |it| {
            emit_iteration(events, it, &units.layers);
            wire_by_row.push(it.wire_by.to_vec());
        },
    )?;
    let mut end = sc_route::rows::EndGuard::new(&ctx.env.live, r.result.repair.row_end.clone());
    for n in &r.result.notes {
        ctx.env.emit(n.clone());
    }
    let stop = stop_of(&r.result.repair);
    if r.result.repair.stop != RepairStop::Clean {
        for n in stop_notes(effort, &stop, &r.result.repair, &o.stall) {
            ctx.env.emit(n);
        }
    }
    // What was found.
    let gone = gone_nets(&wiring, &input, &unaccessed);
    ctx.env.emit(summary_note(d, &input, &r, &gone));
    let open_count = (r.result.opens.len() + unaccessed.len()) as u64;
    if open_count > 0 || missing.count > 0 {
        ctx.env
            .emit(open_note(d, &input, &r, &unaccessed, open_count, &missing));
    }
    if let Some(n) = super::detailed::loops_note(
        |row| super::detailed::net_row_name(d, row),
        &input,
        &r.result.loops_left,
    ) {
        ctx.env.emit(n);
    }
    let replace = replace_with_masks(ctx, d, &input, &r, &wiring, &gone);
    let done = commit(ctx, &libs, &input, &r.result, Some(&replace))?;
    let (_, _, _, violations) = check_design(ctx, Scope::Routed, Masks::Router)?;
    let rules = report_violations(ctx, &libs, p.violations_out.as_deref(), &violations)?;
    // The hops a released net keeps: the shapes of the hops that went are no violation of a hold.
    let (held_now, left) = held_after(&libs, &input, hops, &r.report.held_released);
    let in_violation = held_violated(&held_now, &violations);
    let failed = sorted_union(&[&r.report.held_open, &in_violation, &unheld]);
    finish_rows(
        &mut end,
        &units,
        &r.result.repair,
        &violations,
        &wire_by_row,
    );
    let out = RouteEcoOut {
        nets: input.nets.len() as u64,
        new_nets: count_of(&r, Why::New),
        open_pin_nets: count_of(&r, Why::OpenPin),
        dangling_nets: count_of(&r, Why::Dangling),
        new_pin_nets: count_of(&r, Why::NewPin),
        fell_back_nets: r.report.fell_back.len() as u64,
        removed_nets: gone.len() as u64,
        rerouted_nets: r.report.rerouted.len() as u64,
        wires: done.wires,
        vias: done.vias,
        opens: open_count,
        violations: violations.len() as u64,
        loops: r.result.loops_left.len() as u64,
        held_nets: input.held.nets().len() as u64,
        held_open: r.report.held_open.len() as u64,
        held_in_violation: in_violation.len() as u64,
        rules,
        stop,
    };
    record_metrics(&mut ctx.env.events, &out, r.report.changed.len() as u64);
    Ok((out, failed, left))
}

/// The metal of every net of `input` from its wiring; the wiring of other nets is read by
/// nobody.
fn metals_of(
    d: &Design,
    libs: &LibSet,
    input: &DetailedInput,
    wiring: &BTreeMap<u32, Wiring>,
) -> Result<Vec<RoutedNet>, Diagnostic> {
    let mut metal: Vec<RoutedNet> = Vec::with_capacity(input.nets.len());
    let mut bad: Vec<(u32, String)> = Vec::new();
    for n in &input.nets {
        match wiring.get(&n.id) {
            Some(w) => match metal_of(d, libs, input, w) {
                Ok(m) => metal.push(m),
                Err(e) => {
                    bad.push((n.id, e));
                    metal.push(RoutedNet::default());
                }
            },
            None => metal.push(RoutedNet::default()),
        }
    }
    if let Some((row, why)) = bad.first() {
        return Err(Diagnostic::new(
            ECO_BAD_WIRING,
            format!(
                "{} nets have wiring the ECO cannot read; first: net {} has {why}",
                bad.len(),
                net_name(d, *row)
            ),
        ));
    }
    Ok(metal)
}

/// The options of the repair from the knobs of `route.detailed` and the effort.
fn detailed_options(
    knobs: &RouteDetailedKnobs,
    effort: sc_route::detailed::Effort,
    values: &craft_api::knob::KnobValues,
) -> DetailedOptions {
    let clamp = |v: i64| u32::try_from(v).unwrap_or(u32::MAX);
    DetailedOptions {
        outside_guide: clamp(knobs.outside_guide),
        wrong_way_factor: clamp(knobs.wrong_way_factor),
        access_points: knobs.access_points,
        access_cost: clamp(knobs.access_cost),
        repair_access: knobs.repair_access,
        iterations: last_row_of(effort, knobs, values),
        stall: stall_of(knobs),
    }
}

/// The nets of the design with wiring that are no longer in the input. A net in the design with
/// pins that have no access is open, not gone: its wiring stays and `RTE0023` names it.
fn gone_nets(
    wiring: &BTreeMap<u32, Wiring>,
    input: &DetailedInput,
    unaccessed: &[u32],
) -> Vec<u32> {
    let in_input: std::collections::BTreeSet<u32> = input.nets.iter().map(|n| n.id).collect();
    wiring
        .keys()
        .copied()
        .filter(|row| !in_input.contains(row) && !unaccessed.contains(row))
        .collect()
}

/// The number of nets found changed for the reason `w`.
fn count_of(r: &sc_route::detailed::eco::EcoResult, w: Why) -> u64 {
    r.report.changed.iter().filter(|c| c.1 == w).count() as u64
}

/// The note of what the ECO found and did.
fn summary_note(
    d: &Design,
    input: &DetailedInput,
    r: &sc_route::detailed::eco::EcoResult,
    gone: &[u32],
) -> Diagnostic {
    let first = |w: Why| {
        r.report
            .changed
            .iter()
            .find(|c| c.1 == w)
            .map_or_else(String::new, |c| {
                format!(" (first {})", net_name(d, input.nets[c.0 as usize].id))
            })
    };
    Diagnostic::new(
        ECO_SUMMARY,
        format!(
            "{} nets without wiring{}, {} nets whose pins the wiring does not join{}, {} nets with wiring that joins no pin{}, {} nets with a pin the wiring does not reach{} ({} of them lost all their wiring), {} nets gone{}; {} nets have other wiring now",
            count_of(r, Why::New),
            first(Why::New),
            count_of(r, Why::OpenPin),
            first(Why::OpenPin),
            count_of(r, Why::Dangling),
            first(Why::Dangling),
            count_of(r, Why::NewPin),
            first(Why::NewPin),
            r.report.fell_back.len(),
            gone.len(),
            gone.first()
                .map_or_else(String::new, |&x| format!(" (first {})", net_name(d, x))),
            r.report.rerouted.len(),
        ),
    )
}

/// The note of the nets that stay open and the pins without access.
fn open_note(
    d: &Design,
    input: &DetailedInput,
    r: &sc_route::detailed::eco::EcoResult,
    unaccessed: &[u32],
    open_count: u64,
    missing: &super::detailed::Missing,
) -> Diagnostic {
    let rows = unaccessed
        .iter()
        .copied()
        .chain(r.result.opens.iter().map(|&k| input.nets[k as usize].id));
    super::detailed::open_nets_note(d, rows, open_count, missing)
}

/// The rows of the wiring that go: those of the nets written again and of the nets gone.
fn replace_of(
    input: &DetailedInput,
    r: &sc_route::detailed::eco::EcoResult,
    wiring: &BTreeMap<u32, Wiring>,
    gone: &[u32],
) -> Replace {
    let mut segs: Vec<u32> = Vec::new();
    let mut vias: Vec<u32> = Vec::new();
    let again = r.report.rerouted.iter().map(|&k| input.nets[k as usize].id);
    for row in again.chain(gone.iter().copied()) {
        if let Some(w) = wiring.get(&row) {
            segs.extend(&w.segs);
            vias.extend(&w.vias);
        }
    }
    Replace {
        nets: r.report.rerouted.clone(),
        segs,
        vias,
    }
}

/// [`replace_of`] with the nets of kept wiring that [`remask`] adds, and their note.
fn replace_with_masks(
    ctx: &mut Ctx,
    d: &Design,
    input: &DetailedInput,
    r: &sc_route::detailed::eco::EcoResult,
    wiring: &BTreeMap<u32, Wiring>,
    gone: &[u32],
) -> Replace {
    let mut replace = replace_of(input, r, wiring, gone);
    let remasked = remask(d, input, wiring, &mut replace);
    if remasked > 0 {
        ctx.env.emit(Diagnostic::new(
            sc_route::codes::ECO_MASKS_GIVEN,
            format!("{remasked} nets with kept wiring got the masks of their lines"),
        ));
    }
    replace
}

/// Adds to `replace` the nets of kept wiring with a wire or via whose mask is not that of its
/// line, on the layers that have masks, so the commit writes them again with their masks.
/// Returns their number. One pass over the wiring.
fn remask(
    d: &Design,
    input: &DetailedInput,
    wiring: &BTreeMap<u32, Wiring>,
    replace: &mut Replace,
) -> u64 {
    if input.masks == sc_route::masks::NO_MASKS {
        return 0;
    }
    let differs =
        |want: craft_core::mask::Mask, has: craft_core::mask::Mask| want.is_some() && want != has;
    let lib_of = |layer: usize| u16::try_from(layer).unwrap_or(u16::MAX);
    let via_name = |r: u32| match *d.vias.via.get(r) {
        ViaRef::Lib(i) => d
            .libs
            .as_ref()
            .and_then(|l| l.vias().get(i as usize))
            .map(|v| v.name.clone()),
        ViaRef::Design(id) => Some(d.names.get(d.via_defs.name.get(id.raw()).raw()).to_string()),
    };
    let mut count = 0;
    let mut nets = replace.nets.clone();
    for (k, n) in input.nets.iter().enumerate() {
        let k = u32::try_from(k).unwrap_or(u32::MAX);
        let (Err(_), Some(w)) = (replace.nets.binary_search(&k), wiring.get(&n.id)) else {
            continue;
        };
        let wire = w.segs.iter().any(|&r| {
            *d.segs.form.get(r) != SegForm::Virtual
                && differs(
                    input.masks.wire(
                        lib_of(d.segs.layer.get(r).index()),
                        *d.segs.a.get(r),
                        *d.segs.b.get(r),
                    ),
                    *d.segs.mask.get(r),
                )
        });
        let via = w.vias.iter().any(|&r| {
            let name = via_name(r);
            input
                .vias
                .iter()
                .find(|v| name.as_ref() == Some(&v.name))
                .is_some_and(|v| {
                    let want = input.masks.via(v.bottom, v.top, *d.vias.at.get(r));
                    let has = *d.vias.mask.get(r);
                    differs(want.top(), has.top()) || differs(want.bottom(), has.bottom())
                })
        });
        if wire || via {
            nets.push(k);
            replace.segs.extend(&w.segs);
            replace.vias.extend(&w.vias);
            count += 1;
        }
    }
    nets.sort_unstable();
    replace.nets = nets;
    count
}

/// The metrics of the step; `changed` is the number of nets found changed.
#[allow(clippy::cast_precision_loss, reason = "counts")]
fn record_metrics(ev: &mut craft_api::event::EventBuf, out: &RouteEcoOut, changed: u64) {
    for (n, v) in [
        ("route.eco.nets", out.nets),
        ("route.eco.changed_nets", changed),
        ("route.eco.removed_nets", out.removed_nets),
        ("route.eco.rerouted_nets", out.rerouted_nets),
        ("route.eco.wires", out.wires),
        ("route.eco.vias", out.vias),
        ("route.eco.opens", out.opens),
        ("route.eco.violations", out.violations),
        ("route.eco.loops", out.loops),
        ("route.eco.held_nets", out.held_nets),
        ("route.eco.held_open", out.held_open),
        ("route.eco.held_in_violation", out.held_in_violation),
    ] {
        ev.metric(None, n, v as f64);
    }
}

/// What an ECO reads of the design: the stored global route, the library set and the wiring.
struct EcoInputs<'a> {
    g: &'a Groute,
    libs: std::sync::Arc<LibSet>,
    wiring: BTreeMap<u32, Wiring>,
}

/// The inputs of an ECO, or the error that says what the design lacks.
fn eco_inputs(d: &Design) -> Result<EcoInputs<'_>, Diagnostic> {
    let Some(g) = d.ext::<Groute>(&GROUTE) else {
        return Err(Diagnostic::new(
            NO_GUIDES,
            "the design has no global route, which holds the grid of the wiring; run `route.global` first",
        ));
    };
    let Some(libs) = d.libs.clone() else {
        return Err(Diagnostic::new(
            NO_GUIDES,
            "the design has no library, so no wiring can be read",
        ));
    };
    let wiring = wiring_of(d);
    if wiring.is_empty() {
        return Err(Diagnostic::new(
            ECO_NO_WIRING,
            "the design has no regular wiring; run `route.detailed` first",
        ));
    }
    Ok(EcoInputs { g, libs, wiring })
}

/// The notes of a repair that stopped before it was clean: the warning of the stall rule when
/// it ended the repair, then the stop.
fn stop_notes(
    effort: sc_route::detailed::Effort,
    stop: &StopOut,
    repair: &sc_route::detailed::repair::RepairReport,
    rule: &sc_route::detailed::stall::StallRule,
) -> Vec<Diagnostic> {
    let stall = stall_note(repair, rule);
    let stopped = Diagnostic::new(
        REPAIR_STOP,
        format!(
            "the repair stopped at iteration {} by the rule `{}` at effort `{}` with {} violations",
            stop.iteration,
            stop.rule,
            effort.name(),
            stop.violations
        ),
    );
    stall.into_iter().chain([stopped]).collect()
}

/// Writes the violations to `path` when a file is asked for, notes their count per rule and
/// gives the counts.
fn report_violations(
    ctx: &mut Ctx,
    libs: &LibSet,
    path: Option<&str>,
    violations: &[sc_drc::Violation],
) -> Result<Vec<RuleCount>, Diagnostic> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    if let Some(path) = path {
        std::fs::write(path, violations_text(d, libs, violations))
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {path}: {e}")))?;
    }
    let rules = rule_counts(libs, &tally(violations)?);
    if !violations.is_empty() {
        let counts: Vec<String> = rules
            .iter()
            .map(|x| format!("{} {}", x.count, x.rule))
            .collect();
        ctx.env.emit(Diagnostic::new(
            sc_drc::codes::REPORT,
            format!(
                "{} rule violations after ECO routing: {}",
                violations.len(),
                counts.join(", ")
            ),
        ));
    }
    Ok(rules)
}

/// Sends the end row of the repair with the figures of the state it kept.
fn finish_rows(
    end: &mut sc_route::rows::EndGuard,
    units: &sc_route::RowUnits,
    repair: &sc_route::detailed::repair::RepairReport,
    violations: &[sc_drc::Violation],
    wire_by_row: &[Vec<u64>],
) {
    let best = repair.best as usize;
    let kept = repair.iterations.get(best).cloned().unwrap_or_default();
    let mut kinds = [0_u64; sc_route::rows::CLASSES];
    for v in violations {
        kinds[sc_route::rows::class_of(v.rule)] += 1;
    }
    end.finish(
        units,
        &sc_route::rows::FinalFigures {
            kinds,
            wire_dbu: kept.wire_dbu,
            vias: kept.vias,
            wire_by_layer: wire_by_row.get(best).cloned().unwrap_or_default(),
        },
    );
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::{held_of, held_violated, hops_left};
    use craft_core::geom::{Point, Rect};
    use sc_drc::{Owner, Rule, Violation};
    use sc_route::antenna::HeldHops;
    use sc_route::antenna::NewWire;
    use sc_route::detailed::RoutedNet;
    use sc_route::detailed::held::{Held, HeldNet};
    use sc_route::detailed::{DetailedInput, DetailedLayer, RoutedWire};

    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    #[test]
    fn a_hop_on_a_net_that_is_not_in_the_input_is_a_failed_hold_and_no_error() {
        // A net with fewer than two accessible pins is left out of the input of the ECO: the
        // hold of a hop of an earlier round on it is released, the step goes on.
        let hop = |net| HeldHops {
            net,
            wires: Vec::new(),
            vias: Vec::new(),
        };
        let (held, unheld) = held_of(
            &|_| None,
            &DetailedInput::default(),
            &[hop(9), hop(4), hop(9)],
        );
        assert!(held.is_empty());
        assert_eq!(unheld, [4, 9]);
    }

    #[test]
    fn the_hops_a_net_keeps_after_a_release_are_the_ones_whose_wires_are_left_and_count_for_violations()
     {
        // Two hops of net 4 on layer 6 (library layer 6 is layer 0 of the input): the one that
        // went has its shape out of the held shapes, the one that is left keeps its shape.
        let input = DetailedInput {
            masks: sc_route::masks::WireMasks::default(),
            layers: vec![DetailedLayer {
                lib: 6,
                horizontal: true,
                width: 100,
                tracks: Vec::new(),
            }],
            nets: vec![sc_route::detailed::DetailedNet {
                id: 4,
                ..sc_route::detailed::DetailedNet::default()
            }],
            ..DetailedInput::default()
        };
        let wire = |x: i32| NewWire {
            layer: 6,
            a: Point { x, y: 0 },
            b: Point { x: x + 500, y: 0 },
            width: 100,
            ext_a: None,
            ext_b: None,
            rect: rect(x, -50, x + 500, 50),
            hop: true,
        };
        let hops = [HeldHops {
            net: 4,
            wires: vec![wire(0), wire(2000)],
            vias: Vec::new(),
        }];
        let left_route = RoutedNet {
            wires: vec![RoutedWire {
                layer: 0,
                a: Point { x: 2000, y: 0 },
                b: Point { x: 2500, y: 0 },
            }],
            vias: Vec::new(),
        };
        let left = hops_left(&|_| None, &input, &hops, &[(4, left_route)]);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].wires, [wire(2000)]);
        let (held, _) = held_of(&|_| None, &input, &left);
        let v = |x0, x1| Violation {
            layer: 6,
            rect: rect(x0, -50, x1, 50),
            rule: Rule::MetalSpacing,
            owners: [Some(Owner::Net(4)), None],
            measure: None,
        };
        // A violation on the shape of the hop that went is no violation of the hold.
        assert_eq!(held_violated(&held, &[v(0, 500)]), Vec::<u32>::new());
        assert_eq!(held_violated(&held, &[v(2000, 2500)]), [4]);
    }

    fn held() -> Held {
        Held::new(vec![
            HeldNet {
                net: 4,
                route: RoutedNet::default(),
                shapes: vec![(6, rect(100, 100, 200, 600))],
            },
            HeldNet {
                net: 9,
                route: RoutedNet::default(),
                shapes: vec![(6, rect(1000, 0, 1100, 50))],
            },
        ])
    }

    fn violation(layer: u16, r: Rect, owners: [Option<Owner>; 2]) -> Violation {
        Violation {
            layer,
            rect: r,
            rule: Rule::MetalSpacing,
            owners,
            measure: None,
        }
    }

    #[test]
    fn a_violation_that_touches_held_metal_of_its_owner_names_the_net() {
        let h = held();
        let v = [
            // The gap between held metal of net 4 and net 7: touches the held shape.
            violation(
                6,
                rect(200, 300, 260, 400),
                [Some(Owner::Net(4)), Some(Owner::Net(7))],
            ),
            // The same place on another layer.
            violation(7, rect(200, 300, 260, 400), [Some(Owner::Net(9)), None]),
            // Net 9 owns it, but it is far from its held shape.
            violation(6, rect(500, 300, 560, 400), [Some(Owner::Net(9)), None]),
            // A net with no held metal.
            violation(6, rect(150, 300, 160, 400), [Some(Owner::Net(7)), None]),
        ];
        assert_eq!(held_violated(&h, &v), [4]);
    }

    #[test]
    fn a_violation_that_overlaps_the_held_shape_of_the_second_owner_names_that_net() {
        let h = held();
        let v = [violation(
            6,
            rect(1050, 0, 1060, 20),
            [Some(Owner::Net(1)), Some(Owner::Net(9))],
        )];
        assert_eq!(held_violated(&h, &v), [9]);
        assert_eq!(held_violated(&Held::default(), &v), Vec::<u32>::new());
    }
}
