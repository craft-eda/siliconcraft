//! The trees of `cts.build`: the sinks of each adopted tree, the builds level by level, the
//! edit plans, and the nodes of the clock tree record.
#![allow(
    clippy::many_single_char_names,
    reason = "short names of tree nodes in loops"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_core::geom::Point;
use sc_core::id::{LibCellId, ModuleId, NetId, PinId, PortId};
use sc_ctree::{Adopted, NodeData, Obj, Role, Tree};
use sc_cts::{
    BuildLimits, Built, DelayModel, Evaluation, GreedyDme, LevelCluster, NodeKind, Sink,
    TreeBuilder, TreeInput, evaluate,
};
use sc_db::{Design, MasterRef, Snapshot};
use sc_opt::{BufferPlan, NetRef, NewBuffer, PinMove};
use sc_timing::Timer;

use super::build::Cells;
use super::model::Roots;

/// One tree to build: the index of the adopted tree, its root point, its sinks and their
/// objects and roles.
pub(super) struct Job {
    pub tree: usize,
    pub root: Point,
    pub sinks: Vec<Sink>,
    pub objs: Vec<(Obj, Role)>,
    /// The slew at the root pin in ps per edge where the caller knows it (the clock source);
    /// NaN for the output of a gate, which the build drives through the gate's arc.
    pub root_slew: [f64; 2],
    /// The gate at the root as the model names it ([`Roots`]), as its own cell.
    pub root_drive: Option<u32>,
    /// See [`Made::curves`]; filled by the build.
    pub curves: Vec<Vec<f64>>,
}

/// A built tree with its figures under the model.
#[derive(Clone)]
pub(super) struct Made {
    pub tree: usize,
    pub built: Built,
    pub ev: Evaluation,
    pub sinks: Vec<Sink>,
    pub objs: Vec<(Obj, Role)>,
    /// Per sink, for a gate input: the latency below the input (the gate's arc and the tree
    /// below at the gate's output slew) less its offset, at the input slews of [`SLEWS`];
    /// empty for any other sink.
    pub curves: Vec<Vec<f64>>,
    /// The cell the gate at the root of this tree takes to drive the tree with no root buffer
    /// (see `drive_without_buffer`); `None` when the gate keeps its cell.
    pub gate_cell: Option<LibCellId>,
    /// The buffer the gate at the root drives alone, on the site the build took for it: its
    /// node and its place. The commit puts it there and legalisation keeps it.
    pub site: Option<(usize, super::sites::OnSite)>,
}

/// The input slews in ps at which the latency below a gate input is read: the offset is taken
/// at one of them, the balance across gates reads the slew the input gets.
pub(super) const SLEWS: [f64; 9] = [0.0, 50.0, 100.0, 150.0, 200.0, 300.0, 400.0, 600.0, 800.0];

/// The change of the latency below a gate input of `curve` at input slew `slew` (linear
/// between the points of [`SLEWS`], the end points held beyond them); 0 for any other sink.
pub(super) fn below_change(curve: &[f64], slew: f64) -> f64 {
    if curve.len() != SLEWS.len() || !slew.is_finite() {
        return 0.0;
    }
    if slew <= SLEWS[0] {
        return curve[0];
    }
    for k in 1..SLEWS.len() {
        if slew <= SLEWS[k] {
            let f = (slew - SLEWS[k - 1]) / (SLEWS[k] - SLEWS[k - 1]);
            return curve[k - 1] + f * (curve[k] - curve[k - 1]);
        }
    }
    curve[SLEWS.len() - 1]
}

/// The sinks of each adopted tree, and the depth of each tree below the root trees (a tree is
/// built after the trees below its gates).
pub(super) fn jobs(
    snap: &Snapshot,
    db_id: u64,
    a: &Adopted,
    timer: &Timer,
) -> (Vec<Job>, Vec<usize>) {
    let trees = a.record.trees();
    let placement = sc_db::DesignPlacement::of(db_id, snap);
    let mut out = Vec::with_capacity(trees.len());
    for (i, t) in trees.iter().enumerate() {
        let mut sinks = Vec::new();
        let mut objs = Vec::new();
        for n in 0..t.len() {
            let role = t.role(n);
            if !matches!(role, Role::Sink | Role::Gate) {
                continue;
            }
            let obj = t.obj(n);
            let cap = match obj {
                Obj::Pin(p) => timer
                    .leaf_pin(sc_timing::Scenario(0), p, &placement)
                    .map_or(0.0, |l| l.cap_ff),
                Obj::Port(p) => timer.top_port(p, &placement).map_or(0.0, |(_, l)| l),
                Obj::Point => 0.0,
            };
            // The library pin, whose capacitance per edge and thresholds the timed stage reads.
            let pin = match obj {
                Obj::Pin(p) => {
                    super::build::master_pin(&snap.design, p).and_then(|(_, pin, inst)| {
                        let MasterRef::LibCell(c) =
                            snap.design.insts.master.get(inst.raw()).to_owned()
                        else {
                            return None;
                        };
                        Some((c, u16::try_from(pin).ok()?))
                    })
                }
                _ => None,
            };
            sinks.push(Sink {
                at: t.at(n),
                cap_ff: cap,
                pin,
                offset_ps: 0.0,
                direct: role == Role::Gate,
            });
            objs.push((obj, role));
        }
        out.push(Job {
            tree: i,
            root: t.at(0),
            sinks,
            objs,
            root_slew: [f64::NAN; 2],
            root_drive: None,
            curves: Vec::new(),
        });
    }
    let mut depth = vec![0usize; trees.len()];
    for (i, t) in trees.iter().enumerate() {
        let mut cur = t.meta().parent_gate;
        while let Some(g) = cur {
            depth[i] += 1;
            if depth[i] > trees.len() {
                break;
            }
            cur = a
                .record
                .find(Obj::Pin(PinId::new(g)))
                .and_then(|r| trees.get(r.tree as usize))
                .and_then(|p| p.meta().parent_gate);
        }
    }
    (out, depth)
}

/// The cell of the gate whose output pin is `root`; `None` for a root that is not a pin of a
/// library cell.
pub(super) fn own_cell(d: &Design, root: Obj) -> Option<LibCellId> {
    let Obj::Pin(out) = root else { return None };
    let (_, _, inst) = super::build::master_pin(d, out)?;
    match d.insts.master.get(inst.raw()).to_owned() {
        MasterRef::LibCell(c) => Some(c),
        MasterRef::Module(_) => None,
    }
}

/// The input capacitance in fF of the gate pin `input` when its instance takes cell `cell`
/// (the pin of that name, the larger of its rise and fall values).
fn input_cap(d: &Design, input: PinId, cell: LibCellId) -> Option<f64> {
    let (old, from, _) = super::build::master_pin(d, input)?;
    let m = d.libs.as_deref()?.master(cell);
    let p = m.pins.iter().find(|p| p.name == old.pins[from].name)?;
    Some(
        p.cap_ff
            .max(p.rise_cap_ff.unwrap_or(0.0))
            .max(p.fall_cap_ff.unwrap_or(0.0)),
    )
}

/// `b` without its root buffer: the buffer at the root pin that is the root's only child, its
/// children hung on the root with their wires. `None` when the root has no such buffer.
pub(super) fn without_root_buffer(b: &Built) -> Option<Built> {
    let n = b.nodes.len();
    if n < 3 || !matches!(b.nodes[1].kind, NodeKind::Buffer(_)) || b.nodes[1].parent != 0 {
        return None;
    }
    if b.nodes.iter().skip(2).any(|v| v.parent == 0) {
        return None;
    }
    let mut out = b.clone();
    out.nodes.remove(1);
    for v in out.nodes.iter_mut().skip(1) {
        if v.parent != sc_cts::dme::NONE && v.parent > 0 {
            v.parent -= 1;
        }
    }
    Some(out)
}

/// The gate cell that drives the tree below it with no root buffer: the first of the gate's
/// own cell and the cells that can stand for it (by area), but the strongest, whose stage at
/// the load of the root keeps the share of the slew and capacitance limits, when that gives the
/// sinks below the gate input less latency than the root buffer does. A gate that `set_dont_touch`
/// marks, or that has no stronger cell, keeps its buffer. Returns the tree without the buffer,
/// driven by the gate as that cell (its delay counts in the latencies), and the cell.
#[allow(
    clippy::too_many_arguments,
    reason = "the gate, its tree and the limits"
)]
fn drive_without_buffer(
    marks: &sc_db::dont_touch::DontTouch,
    d: &Design,
    input: PinId,
    root: Obj,
    b: &Built,
    sinks: &[Sink],
    model: &dyn DelayModel,
    roots: &Roots,
    lim: &BuildLimits,
    in_slew: f64,
    now_ps: f64,
) -> Option<(Built, LibCellId)> {
    let Obj::Pin(out) = root else { return None };
    let bare = without_root_buffer(b)?;
    let (_, to, inst) = super::build::master_pin(d, out)?;
    let MasterRef::LibCell(own) = d.insts.master.get(inst.raw()).to_owned() else {
        return None;
    };
    let libs = d.libs.as_deref()?;
    // Only a clock gate: the arc of a plain gate or a kept inverter is read on one edge, and
    // its other edge at the load of the tree would be missed.
    libs.master(own).seq.as_ref()?;
    let out_name = &libs.master(own).pins[to].name;
    let load = sc_cts::node_times(&bare, sinks, model).load[0];
    let mut bare = bare;
    // A gate that `set_dont_touch` marks keeps its cell.
    let others = if marks.inst(inst) {
        Vec::new()
    } else {
        super::gates::larger(libs, own)
    };
    // The strongest cell stays in reserve: the stage is estimated again at the legal places,
    // where the wire differs from the plan, and a gate that breaks the limit there takes a
    // stronger cell (`CTS0022`).
    let all: Vec<LibCellId> = std::iter::once(own).chain(others).collect();
    for &c in all.iter().take(all.len().saturating_sub(1)) {
        let cap_ok = libs
            .master(c)
            .pins
            .iter()
            .find(|p| &p.name == out_name)
            .and_then(|p| p.max_cap_ff)
            .is_none_or(|m| load <= lim.share * m);
        let Some(h) = roots.get(input, c) else {
            continue;
        };
        if !cap_ok {
            continue;
        }
        bare.root_drive = Some(h);
        bare.root_slew_ps = in_slew;
        bare.root_fall_slew_ps = in_slew;
        // The slew of the gate's output passes down the wire: every stage leaf below keeps
        // the share of the limit, and with it the gate's output.
        let below = evaluate(&bare, sinks, model, lim.max_slew_ps);
        if below.worst_slew_ps > lim.share * lim.max_slew_ps {
            continue;
        }
        if below.max_ps < now_ps {
            return Some((bare, c));
        }
    }
    None
}

/// The slew at a gate input of `pin` fF driven by a delay stage of the weakest cell that
/// drives a buffer input within the limits, at the assumed slew at its own input.
fn gate_in_slew(cells: &Cells, lim: &BuildLimits, pin: f64) -> f64 {
    use sc_cts::DelayModel as _;
    let m = &cells.model;
    let Some(last) = m.cells.last() else {
        return cells.char_slew_ps;
    };
    let (dc, _) = sc_cts::model::pick_cell(m, lim, last.in_cap_ff, 0.0);
    m.slew_at(dc, pin, m.assumed_slew())
}

/// Builds every tree: the deepest level first, the trees of a level in parallel. A gate input
/// takes as its offset the latency of the tree below it plus the delay of the gate.
///
/// Memory: the trees of a level are built at once, each with arrays sized by its own sinks, so
/// the peak is the threads times the largest tree, plus the built trees kept for the commit.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the inputs and the levels of one build, in order"
)]
pub(super) fn build_all(
    snap: &Snapshot,
    a: &Adopted,
    mut todo: Vec<Job>,
    depth: &[usize],
    cells: &Cells,
    model: &dyn DelayModel,
    roots: &Roots,
    lim: &BuildLimits,
    marks: &sc_db::dont_touch::DontTouch,
    job: &sc_kernel::Job,
    level_builder: bool,
    live: &Live,
    sites: Option<&dyn sc_cts::tune::Sites>,
) -> Result<Vec<Made>, Diagnostic> {
    let trees = a.record.trees();
    // The tree below each gate input pin.
    let below: BTreeMap<u32, usize> = trees
        .iter()
        .enumerate()
        .filter_map(|(i, t)| t.meta().parent_gate.map(|g| (g, i)))
        .collect();
    let mut made: Vec<Option<Made>> = (0..trees.len()).map(|_| None).collect();
    let deepest = depth.iter().copied().max().unwrap_or(0);
    for level in (0..=deepest).rev() {
        // One phase per level of gates, opened on the thread of the step; the trees of the
        // level are built in parallel inside it.
        let _level = live.phase("level");
        let ids: Vec<usize> = (0..todo.len()).filter(|&i| depth[i] == level).collect();
        // The gate inputs of the trees of this level, each with the built tree below it.
        let inputs: Vec<(usize, usize, usize, PinId)> = ids
            .iter()
            .flat_map(|&i| {
                let made = &made;
                let below = &below;
                todo[i]
                    .objs
                    .iter()
                    .enumerate()
                    .filter_map(move |(k, (obj, role))| match (role, obj) {
                        (Role::Gate, Obj::Pin(p)) => below
                            .get(&p.raw())
                            .filter(|&&c| made[c].is_some())
                            .map(|&c| (i, k, c, *p)),
                        _ => None,
                    })
            })
            .collect();
        // Per gate input, in parallel: the tree below as the gate drives it, the offset and the
        // latency below at the other input slews.
        let read = sc_kernel::try_map(&inputs, |_, &(i, k, c, p)| {
            let Some(m) = made[c].as_ref() else {
                return Err(Diagnostic::new(
                    sc_cts::codes::INTERNAL,
                    "a gate input without its tree",
                ));
            };
            let root = trees[m.tree].root();
            // The level builder drives a gate input from a delay stage of its own, so the
            // gate sees that stage's slew.
            let in_slew = gate_in_slew(cells, lim, todo[i].sinks[k].cap_ff);
            let own = own_cell(&snap.design, root);
            let mut built = m.built.clone();
            built.root_drive = own.and_then(|c| roots.get(p, c));
            built.root_slew_ps = in_slew;
            built.root_fall_slew_ps = in_slew;
            // The buffer the gate drives alone is timed on the free site nearest its point.
            if let Some(s) = sites {
                sc_cts::tune::root_on_site(&mut built, s);
            }
            let now = evaluate(&built, &m.sinks, model, lim.max_slew_ps).max_ps;
            // No root buffer where the gate, or a stronger cell for it, drives the top of the
            // tree within the limits and the sinks get less latency.
            let (built, cell) = match drive_without_buffer(
                marks,
                &snap.design,
                p,
                root,
                &m.built,
                &m.sinks,
                model,
                roots,
                lim,
                in_slew,
                now,
            ) {
                Some((b, cell)) => (b, Some(cell)),
                None => (built, None),
            };
            let pin_cap = cell.and_then(|c| input_cap(&snap.design, p, c));
            let in_slew = pin_cap.map_or(in_slew, |cap| gate_in_slew(cells, lim, cap));
            // The latency below the input (the gate's arc and the tree) at the other input
            // slews, against the offset.
            let mut b = built;
            let mut curve = Vec::with_capacity(SLEWS.len());
            for x in SLEWS {
                b.root_slew_ps = x;
                b.root_fall_slew_ps = x;
                curve.push(evaluate(&b, &m.sinks, model, lim.max_slew_ps).max_ps);
            }
            b.root_slew_ps = in_slew;
            b.root_fall_slew_ps = in_slew;
            let ev = evaluate(&b, &m.sinks, model, lim.max_slew_ps);
            let o = ev.max_ps;
            let curve: Vec<f64> = curve.into_iter().map(|x| x - o).collect();
            Ok((b, ev, cell, pin_cap, o, curve))
        })?;
        for (&(i, k, c, _), (b, ev, cell, pin_cap, o, curve)) in inputs.iter().zip(read) {
            if let Some(m) = made[c].as_mut() {
                m.built = b;
                m.ev = ev;
                m.gate_cell = cell;
            }
            if todo[i].curves.len() != todo[i].sinks.len() {
                todo[i].curves = vec![Vec::new(); todo[i].sinks.len()];
            }
            todo[i].sinks[k].offset_ps = o;
            if let Some(cap) = pin_cap {
                todo[i].sinks[k].cap_ff = cap;
            }
            todo[i].curves[k] = curve;
        }
        let level_jobs: Vec<&Job> = ids.iter().map(|&i| &todo[i]).collect();
        let builder: &dyn TreeBuilder = if level_builder {
            &LevelCluster
        } else {
            &GreedyDme
        };
        let built = sc_kernel::try_map(&level_jobs, |_, j| {
            let mut b = builder.build(
                &TreeInput {
                    root: j.root,
                    sinks: &j.sinks,
                    gate_root: j.root_slew[0].is_nan(),
                },
                &cells.model,
                lim,
                job,
            )?;
            // A gate root is driven by the gate as it is, at the assumed slew, until the tree
            // above sets its input.
            (b.root_slew_ps, b.root_fall_slew_ps) = if j.root_slew[0].is_nan() {
                (cells.model.in_slew_ps, cells.model.in_slew_ps)
            } else {
                (j.root_slew[0], j.root_slew[1])
            };
            b.root_drive = j.root_drive;
            if level_builder {
                sc_cts::tune(
                    &mut b,
                    &j.sinks,
                    &[],
                    model,
                    lim,
                    sc_cts::tune::MODEL_ROUNDS,
                    job,
                )?;
            }
            let ev = evaluate(&b, &j.sinks, model, lim.max_slew_ps);
            Ok((b, ev))
        })?;
        for (&i, (b, ev)) in ids.iter().zip(built) {
            made[i] = Some(Made {
                tree: todo[i].tree,
                built: b,
                ev,
                sinks: std::mem::take(&mut todo[i].sinks),
                objs: std::mem::take(&mut todo[i].objs),
                curves: std::mem::take(&mut todo[i].curves),
                gate_cell: None,
                site: None,
            });
        }
    }
    Ok(made.into_iter().flatten().collect())
}

/// The edit plan of one tree, and the ports that move with the net they move to.
pub(super) fn plan_of(
    m: &Made,
    root_net: NetId,
    top: ModuleId,
    cells: &Cells,
) -> (BufferPlan, Vec<(PortId, NetRef)>) {
    let n = m.built.nodes.len();
    let mut drive: Vec<NetRef> = vec![NetRef::Existing(root_net); n];
    let mut plan = BufferPlan {
        net: Some(root_net),
        ..BufferPlan::default()
    };
    let mut ports = Vec::new();
    for (i, v) in m.built.nodes.iter().enumerate() {
        let up = if i == 0 {
            NetRef::Existing(root_net)
        } else {
            drive[v.parent as usize]
        };
        drive[i] = match v.kind {
            NodeKind::Root => NetRef::Existing(root_net),
            NodeKind::Buffer(c) => {
                let k = u32::try_from(plan.nets.len()).unwrap_or(u32::MAX);
                plan.nets.push(top);
                plan.buffers.push(NewBuffer {
                    module: top,
                    cell: cells.ids[usize::from(c)],
                    at: v.at,
                    input: up,
                    output: NetRef::New(k),
                });
                NetRef::New(k)
            }
            NodeKind::Steiner => up,
            NodeKind::Sink(s) => {
                match m.objs.get(s as usize).map(|o| o.0) {
                    Some(Obj::Pin(pin)) => plan.moves.push(PinMove { pin, to: up }),
                    Some(Obj::Port(port)) => ports.push((port, up)),
                    _ => {}
                }
                up
            }
        };
    }
    (plan, ports)
}

/// The record nodes of a built tree. A Steiner point with one child, or at the point of the
/// node it hangs from, is left out: its children hang from that node and keep the planned wire
/// as a detour. Two Steiner points of one parent at one place become one. `buf` maps each
/// buffer node of the build to its input pin, output net and the place of its input pin.
#[allow(clippy::too_many_lines, reason = "one arm per node kind")]
pub(super) fn record_nodes(
    m: &Made,
    tree: &Tree,
    buf: &BTreeMap<usize, (PinId, NetId, Point)>,
) -> Vec<NodeData> {
    let b = &m.built.nodes;
    let n = b.len();
    let mut kids = vec![0u32; n];
    for v in b.iter().skip(1) {
        kids[v.parent as usize] += 1;
    }
    let root_net = tree.net(0);
    let mut out: Vec<NodeData> = Vec::with_capacity(n);
    // Per built node: the record node it is or hangs from, that node's point, the planned wire
    // from there to the built point, and the net it drives (or its driver's).
    let mut anchor = vec![0u32; n];
    let mut point = vec![Point::default(); n];
    let mut len = vec![0i64; n];
    let mut net: Vec<Option<NetId>> = vec![root_net; n];
    let mut steiner_at: BTreeMap<(u32, Point), u32> = BTreeMap::new();
    let push = |d: NodeData, out: &mut Vec<NodeData>| {
        let id = u32::try_from(out.len()).unwrap_or(u32::MAX);
        out.push(d);
        id
    };
    for (i, v) in b.iter().enumerate() {
        if i == 0 {
            out.push(NodeData {
                role: Role::Root,
                obj: tree.obj(0),
                owned: false,
                net: root_net,
                parent: sc_ctree::record::NONE,
                at: tree.at(0),
                rule: 0,
                detour: 0,
                stage: sc_ctree::Stage::None,
            });
            point[0] = tree.at(0);
            continue;
        }
        let p = v.parent as usize;
        let wire = len[p] + v.wire_dbu;
        let par = anchor[p];
        let pp = point[p];
        let detour = |q: Point| {
            i32::try_from((wire - sc_cts::geom::manhattan(pp, q)).max(0)).unwrap_or(i32::MAX)
        };
        net[i] = net[p];
        match v.kind {
            NodeKind::Root => {}
            NodeKind::Steiner => {
                if kids[i] < 2 || v.at == pp {
                    anchor[i] = par;
                    point[i] = pp;
                    len[i] = wire;
                } else if let Some(&s) = steiner_at.get(&(par, v.at)) {
                    anchor[i] = s;
                    point[i] = v.at;
                } else {
                    let id = push(
                        NodeData {
                            role: Role::Steiner,
                            obj: Obj::Point,
                            owned: false,
                            net: net[p],
                            parent: par,
                            at: v.at,
                            rule: 0,
                            detour: detour(v.at),
                            stage: sc_ctree::Stage::None,
                        },
                        &mut out,
                    );
                    steiner_at.insert((par, v.at), id);
                    anchor[i] = id;
                    point[i] = v.at;
                }
            }
            NodeKind::Buffer(_) => {
                let Some(&(pin, onet, at)) = buf.get(&i) else {
                    continue;
                };
                let id = push(
                    NodeData {
                        role: Role::Buffer,
                        obj: Obj::Pin(pin),
                        owned: true,
                        net: Some(onet),
                        parent: par,
                        at,
                        rule: 0,
                        detour: detour(at),
                        stage: match v.stage {
                            sc_cts::Stage::Cluster => sc_ctree::Stage::Cluster,
                            sc_cts::Stage::Line => sc_ctree::Stage::Line,
                            sc_cts::Stage::Delay => sc_ctree::Stage::Delay,
                            sc_cts::Stage::Tune => sc_ctree::Stage::Tune,
                            sc_cts::Stage::Root => sc_ctree::Stage::Root,
                        },
                    },
                    &mut out,
                );
                anchor[i] = id;
                point[i] = at;
                net[i] = Some(onet);
            }
            NodeKind::Sink(s) => {
                let Some(&(obj, role)) = m.objs.get(s as usize) else {
                    continue;
                };
                let id = push(
                    NodeData {
                        role,
                        obj,
                        owned: false,
                        net: None,
                        parent: par,
                        at: v.at,
                        rule: 0,
                        detour: detour(v.at),
                        stage: sc_ctree::Stage::None,
                    },
                    &mut out,
                );
                anchor[i] = id;
                point[i] = v.at;
            }
        }
    }
    out
}
