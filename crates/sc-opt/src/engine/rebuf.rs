//! The buffer move of the legacy sequence (`move/BufferGenerator.cc`, `Rebuffer::rebufferPin`
//! \[@openroad-rsz-setup-code\]): the sizes of the buffer list as the search reads them
//! ([`Sizes`], `Rebuffer::init` and `characterizeBuffers`), the inputs of the search from the timer
//! ([`generate`]) and the edit of its result ([`plan`]). The search is [`super::buftree`].
//!
//! The numbers are the Liberty queries of `sc_timing::StageCalc` and the timer's slacks. The
//! slack of a load is its slack at the driver output pin: the slack the timer has at the load
//! plus the wire delay the timer has to it. The driver is timed through the arc of the path pin at
//! the lumped load of an option, corrected by the delay the timer has at the net now.

#![allow(
    clippy::many_single_char_names,
    clippy::items_after_statements,
    reason = "the names and the nesting of the published source"
)]

use std::rc::Rc;

use sc_api::diag::Diagnostic;
use sc_buffer::{BufferCell, StageSink};
use sc_core::geom::Point;
use sc_core::id::LibCellId;
use sc_steiner::{Lut, SteinerKnobs};
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, VertexId};

use super::buftree::{Asym, Drv, Env, LoadIn, MARGIN_PCT, Net, Size, check_tree, fd, from_tree};
use super::cross::{Across, Left};
use super::elmore::{margined, shape_factor, slew_load_limit};
use super::family::Edit;
use super::moves::{MoveEnv, Target};
use crate::buffers::Buf;
use crate::hooks::{EngineFault, armed};
use crate::plan::{BufferPlan, NetRef, NewBuffer, PinMove};

/// The fanout below which a net is buffered (`kRebufferMaxFanout`).
pub const MAX_FANOUT: usize = 20;

/// The weight of the path length of the tree (`SteinerTreeBuilder::alpha_`).
pub const TREE_ALPHA: f64 = 0.3;

/// The sizes of the search and the wire they were read for.
pub struct Sizes {
    /// The sizes by input capacitance.
    pub sizes: Vec<Size>,
    /// The cell of each size.
    pub cells: Vec<LibCellId>,
    /// The output pin of each size.
    pub out_pins: Vec<u16>,
    /// The wire in kOhm and fF per dbu.
    pub wire: (f64, f64),
}

/// The asymptotics of a buffer on a long wire (`findLongWireAsymptotics`): three rounds of the
/// length at which the delay of the wire equals the intrinsic delay of the buffer.
fn asymptotics(
    calc: &StageCalc<'_>,
    cell: LibCellId,
    out_pin: u16,
    in_cap: f64,
    tgt: [f64; 2],
    wire: (f64, f64),
) -> Asym {
    let (r, c) = wire;
    if r <= 0.0 || c <= 0.0 {
        return Asym::default();
    }
    let delay = |load: f64| {
        let d = |rf| calc.gate_delay_ps(cell, out_pin, Some(rf), tgt, load);
        d(sc_timing::types::Rf::Rise)
            .unwrap_or(0.0)
            .max(d(sc_timing::types::Rf::Fall).unwrap_or(0.0))
    };
    let (mut length, mut buffer_delay) = (0.0_f64, 0.0_f64);
    for _ in 0..3 {
        let load = c * length + in_cap;
        let eps = 0.01;
        buffer_delay = delay(load);
        let slope = (delay(load * (1.0 + eps)) - buffer_delay) / (load * eps) * c;
        let intrinsic = (buffer_delay - slope * length).max(0.0);
        length = (2.0 * intrinsic / (r * c)).sqrt();
    }
    let wire_delay = r * c / 2.0 * length * length;
    let per_dbu = if length > 0.0 {
        (buffer_delay + wire_delay) / length
    } else {
        0.0
    };
    Asym {
        spacing: length,
        delay_per_dbu: per_dbu,
        delay_per_ff: per_dbu / c,
        input_cap: in_cap,
    }
}

impl Sizes {
    /// The sizes of the fast buffers of `cells` (the list of `bufs`) on `calc`; none without a
    /// wire model.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn new(
        calc: &StageCalc<'_>,
        bufs: &[Buf],
        cells: &[BufferCell],
        tgt: [f64; 2],
    ) -> Result<Option<Sizes>, Diagnostic> {
        // The asymptotics are those of a long wire: the last row of the table.
        let Some(wire) = calc.wire_rc_per_dbu_long() else {
            return Ok(None);
        };
        // The drive resistance of the buffer of the lowest drive (the last of the pruned list).
        let lowest = bufs.last().map_or(0.0, |b| {
            calc.drive_resistance_pin(b.cell, b.timing.out_pin, None)
        });
        let fast = sc_buffer::choose::fast_buffers_with(calc, cells, 1.0, lowest)?;
        let mut order: Vec<usize> = fast;
        order.sort_by(|&a, &b| {
            cells[a]
                .in_cap_ff
                .total_cmp(&cells[b].in_cap_ff)
                .then(cells[a].cell.raw().cmp(&cells[b].cell.raw()))
        });
        let mut out = Sizes {
            sizes: Vec::new(),
            cells: Vec::new(),
            out_pins: Vec::new(),
            wire,
        };
        for i in order {
            let (b, buf) = (&cells[i], &bufs[i]);
            let op = buf.timing.out_pin;
            let drive = calc.drive_resistance_pin(b.cell, op, None);
            let max_cap =
                margined(b.out_max_cap, MARGIN_PCT).min(slew_load_limit(calc, b, op, drive));
            out.sizes.push(Size {
                id: out.sizes.len(),
                cap: b.in_cap_ff,
                fanout: b.in_fanout,
                max_slew: b.in_max_trans,
                area: b.area_um2,
                intrinsic: fd(calc.intrinsic_pin_ps(b.cell, op, None)),
                max_cap,
                drive_res: drive,
                asym: asymptotics(calc, b.cell, op, b.in_cap_ff, tgt, wire),
            });
            out.cells.push(b.cell);
            out.out_pins.push(op);
        }
        Ok((!out.sizes.is_empty()).then_some(out))
    }
}

/// The inputs of the search for the stage `t`.
fn loads_of(env: &MoveEnv<'_>, t: &Target<'_>, detail: &sc_buffer::StageDetail) -> Vec<LoadIn> {
    let s = t.stage;
    let tr = &env.rd.tr;
    let lims = &t.extra.nl.sinks;
    s.sinks
        .iter()
        .enumerate()
        .map(|(i, sk)| {
            let v = VertexId(t.extra.sink_vertex[i]);
            let slack = tr.slack(v, El::Late).and_then(|x| {
                let q = |rf: usize| {
                    let w = detail.sink[rf].get(i).map_or(0.0, |w| w.delay_ps);
                    x[rf] + if w.is_finite() { w } else { 0.0 }
                };
                let (a, b) = (q(0), q(1));
                if !a.is_finite() && !b.is_finite() {
                    None
                } else if a <= b {
                    Some((a, 0))
                } else {
                    Some((b, 1))
                }
            });
            let max_slew = if lims.len() == s.sinks.len() {
                lims[i].min_transition().unwrap_or(f64::INFINITY)
            } else {
                f64::INFINITY
            };
            LoadIn {
                at: sk.at,
                cap: sk.cap_ff,
                fanout: sk.fanout,
                max_slew,
                slack,
            }
        })
        .collect()
}

/// The tree of a net: Prim-Dijkstra with the weight [`TREE_ALPHA`], a FLUTE tree of accuracy 3
/// when it fails the check (`SteinerTreeBuilder::makeSteinerTree`).
///
/// # Errors
/// `STN0001` for the FLUTE tables; `TIM0001` for a tree that does not reach every pin
/// ([`whole`]).
pub(super) fn tree_of(driver: Point, loads: &[LoadIn]) -> Result<sc_steiner::Tree, Diagnostic> {
    let lut = Lut::load()?;
    let mut pins: Vec<(Point, u32)> = vec![(driver, 0)];
    for (i, l) in loads.iter().enumerate() {
        pins.push((l.at, u32::try_from(i + 1).unwrap_or(u32::MAX)));
    }
    let pd = SteinerKnobs::new(1, TREE_ALPHA);
    let t = sc_steiner::steiner(&pins, &pd, lut);
    if check_tree(&t) {
        return whole(t, loads.len());
    }
    let mut fl = SteinerKnobs::new(usize::MAX, TREE_ALPHA);
    fl.accuracy = 3;
    whole(sc_steiner::steiner(&pins, &fl, lut), loads.len())
}

/// `t`, the tree of a driver and `loads` loads, when it reaches every pin: a node for each pin
/// and an edge into every node but the driver. The net of the search is made by a walk from
/// the driver ([`from_tree`]) and would leave out a load that no edge reaches, so such a tree
/// is the error `TIM0001` and never a net with fewer loads.
fn whole(t: sc_steiner::Tree, loads: usize) -> Result<sc_steiner::Tree, Diagnostic> {
    if t.nodes.len() > loads && t.edges.len() + 1 == t.nodes.len() {
        return Ok(t);
    }
    Err(Diagnostic::new(
        sc_timing::codes::INVARIANT,
        format!(
            "the Steiner tree of a net of {loads} loads does not reach every pin ({} nodes, {} edges)",
            t.nodes.len(),
            t.edges.len()
        ),
    ))
}

/// The edit of the buffer move at the stage: the buffers of the search over the net of the driver
/// (`BufferCandidate::apply`), none when the net is out of range, the search finds no option or
/// no buffer, or a load is not a pin of the module of the net.
///
/// # Errors
/// What the stage model reports.
pub fn generate(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    sizes: &Sizes,
) -> Result<Option<Edit>, Diagnostic> {
    let s = t.stage;
    if s.sinks.is_empty()
        || s.sinks.len() >= MAX_FANOUT
        || t.extra.sink_pins.iter().any(Option::is_none)
        || t.extra.sink_vertex.len() != s.sinks.len()
    {
        return Ok(None);
    }
    let calc = env.calc;
    let real_sinks: Vec<StageSink> = s
        .sinks
        .iter()
        .map(|k| StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        })
        .collect();
    let nan = [f64::NAN; 2];
    let real = calc.driver_arc_detail(
        s.cell,
        s.out_pin,
        s.driver,
        s.at,
        &real_sinks,
        s.in_pin,
        nan,
    )?;
    let loads = loads_of(env, t, &real);
    let tree = tree_of(s.at, &loads)?;
    // The planning rate of the net as it is: the detour factor of its sinks and the table at
    // its detoured length, the wire the timer judges the net with.
    let sinks = if armed(EngineFault::RebufOneSink) {
        1
    } else {
        loads.len()
    };
    let wire = calc
        .wire_rc_per_dbu_at(tree.length(), sinks)
        .unwrap_or(sizes.wire);
    let Some(root) = from_tree(&tree, &loads, wire, shape_factor(env.libs)) else {
        return Ok(None);
    };
    let nl = &t.extra.nl;
    let drvr = |rf: usize, cap: f64| -> Drv {
        let lumped = [StageSink {
            at: s.at,
            cap_ff: cap,
            pin: None,
        }];
        let d = calc
            .driver_arc_detail(s.cell, s.out_pin, s.driver, s.at, &lumped, s.in_pin, nan)
            .ok();
        let fin = |x: f64| if x.is_finite() { x } else { 0.0 };
        let delay = d.as_ref().map_or(0.0, |d| fin(d.delay_ps[rf]));
        let slew = d.as_ref().map_or(0.0, |d| fin(d.out_slew_ps[rf]));
        Drv {
            delay,
            correction: fin(real.delay_ps[rf]) - delay,
            slew,
        }
    };
    let buf_delay = |size: usize, rf: usize, load: f64| -> f64 {
        calc.gate_delay_ps(
            sizes.cells[size],
            sizes.out_pins[size],
            Some(sc_timing::types::Rf::ALL[rf]),
            env.tgt,
            load,
        )
        .unwrap_or(0.0)
    };
    let slew_limit = nl
        .driver_transition
        .iter()
        .flatten()
        .map(|l| l.0)
        .fold(f64::INFINITY, f64::min);
    let e = Env {
        sizes: sizes.sizes.clone(),
        wire,
        shape: shape_factor(env.libs),
        fanout_limit: nl.fanout.map_or(f64::INFINITY, |l| l.0),
        drvr_slew_limit: margined(slew_limit, MARGIN_PCT),
        drvr_res: calc.drive_resistance_pin(s.cell, s.out_pin, None),
        rewrite: true,
        buf_delay: &buf_delay,
        drvr: &drvr,
    };
    let search = Net::new(&e);
    let Some(best) = search.rebuffer(&root) else {
        return Ok(None);
    };
    let mut bufs = Vec::new();
    let mut top = Vec::new();
    best.collect(&mut bufs, &mut top);
    Ok(insert(env, t, sizes, &bufs))
}

/// The edit of the buffers of the search. A buffer whose loads are in other modules punches the
/// ports it needs: the timer patches a new port as an edit of the flat nets, so a commit and
/// its undo cost no rebuild.
fn insert(
    env: &MoveEnv<'_>,
    t: &Target<'_>,
    sizes: &Sizes,
    bufs: &[super::buftree::BufferOut],
) -> Option<Edit> {
    let across = env.hier.map(|hier| Across {
        hier,
        faults: super::cross::Faults {
            bidir_moves: env.faults.bidir_moves,
            ..super::cross::Faults::default()
        },
        punches: true,
    });
    match plan(
        across.as_ref(),
        env.design,
        t.stage.net,
        &t.extra.sink_pins,
        bufs,
        &sizes.cells,
    ) {
        Ok(p) => Some(Edit::Insert(p)),
        Err(Left::Bidirectional) => {
            env.note_whole(t.stage.net);
            None
        }
        Err(Left::Block(m)) => {
            env.note_block(t.stage.net, super::cross::module_name(env.design, m));
            None
        }
        Err(Left::Punch | Left::Unplanned) => None,
    }
}

/// The plan of the buffers of a result: a new net behind each buffer, the loads it drives moved
/// to it. A load in another module of the flat net is served across the hierarchy (`cross`)
/// when `across` is given.
///
/// # Errors
/// [`Left`] says why there is no plan: nothing to buffer or a load the plan cannot reach, or a
/// plan that needs a new port when `across` allows none.
pub fn plan(
    across: Option<&Across<'_>>,
    design: &sc_db::Design,
    net: sc_core::id::NetId,
    sink_pins: &[Option<sc_core::id::PinId>],
    bufs: &[super::buftree::BufferOut],
    cells: &[LibCellId],
) -> Result<BufferPlan, Left> {
    if bufs.is_empty() {
        return Err(Left::Unplanned);
    }
    // A net with a terminal of no known direction stays whole (`Hier::keeps_whole`, the
    // predicate that the split, the clone and the hold buffer ask as well).
    if let Some(a) = across
        && !a.faults.bidir_moves
        && a.hier.keeps_whole(net)
    {
        return Err(Left::Bidirectional);
    }
    let module = *design.nets.parent.get(net.raw());
    // The loads the buffers drive are pins of the module of the net, else the plan reads the
    // hierarchy.
    let flat = bufs.iter().flat_map(|b| &b.items).all(|it| match *it {
        super::buftree::Item::Load(k) => sink_pins.get(k).copied().flatten().is_some_and(|pin| {
            *design.pins.net.get(pin.raw()) == Some(net)
                && *design
                    .insts
                    .parent
                    .get(design.pins.inst.get(pin.raw()).raw())
                    == module
        }),
        super::buftree::Item::Buffer(_) => true,
    });
    if flat {
        flat_plan(design, net, sink_pins, bufs, cells).ok_or(Left::Unplanned)
    } else {
        super::cross::plan(across.ok_or(Left::Unplanned)?, net, sink_pins, bufs, cells)
    }
}

/// The plan of buffers whose loads are all pins of the module of the net.
fn flat_plan(
    design: &sc_db::Design,
    net: sc_core::id::NetId,
    sink_pins: &[Option<sc_core::id::PinId>],
    bufs: &[super::buftree::BufferOut],
    cells: &[LibCellId],
) -> Option<BufferPlan> {
    use super::buftree::Item;
    let module = *design.nets.parent.get(net.raw());
    let mut parent: Vec<Option<usize>> = vec![None; bufs.len()];
    for (j, b) in bufs.iter().enumerate() {
        for it in &b.items {
            if let Item::Buffer(c) = *it {
                parent[c] = Some(j);
            }
        }
    }
    let mut moves = Vec::new();
    for (j, b) in bufs.iter().enumerate() {
        for it in &b.items {
            if let Item::Load(k) = *it {
                let pin = (*sink_pins.get(k)?)?;
                let inst = *design.pins.inst.get(pin.raw());
                if *design.pins.net.get(pin.raw()) != Some(net)
                    || *design.insts.parent.get(inst.raw()) != module
                {
                    return None;
                }
                moves.push(PinMove {
                    pin,
                    to: NetRef::New(u32::try_from(j).ok()?),
                });
            }
        }
    }
    let buffers = bufs
        .iter()
        .enumerate()
        .map(|(j, b)| NewBuffer {
            module,
            cell: cells[b.size],
            at: b.at,
            input: parent[j].map_or(NetRef::Existing(net), |p| {
                NetRef::New(u32::try_from(p).unwrap_or(0))
            }),
            output: NetRef::New(u32::try_from(j).unwrap_or(0)),
        })
        .collect();
    Some(BufferPlan {
        net: Some(net),
        nets: vec![module; bufs.len()],
        buffers,
        moves,
        punches: Vec::new(),
        port_moves: Vec::new(),
    })
}

/// The one output port on a net among the loads of a plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PortLoad {
    /// Its index among the loads.
    pub sink: usize,
    /// The driver pin of the net.
    pub driver: sc_core::id::PinId,
}

/// The plan of buffers one of which drives the output port `port` of the net. A port keeps its
/// net, so that buffer drives `net`, with the loads it shares with the port left there; the driver
/// pin moves to a new net with the loads no buffer drives and the inputs of the first buffers
/// (`insertBufferBeforeLoads` \[@openroad-insert-buffer\] moves the port to a new net that takes
/// the name of the port: the same netlist). Every load but the port is a pin on `net`, as the
/// caller checked.
///
/// # Errors
/// [`Left::Bidirectional`] for a net that stays whole, [`Left::Unplanned`] when no buffer drives
/// the port or another load has no pin.
pub fn plan_with_port(
    across: &Across<'_>,
    design: &sc_db::Design,
    net: sc_core::id::NetId,
    sink_pins: &[Option<sc_core::id::PinId>],
    bufs: &[super::buftree::BufferOut],
    cells: &[LibCellId],
    port: PortLoad,
) -> Result<BufferPlan, Left> {
    use super::buftree::Item;
    if !across.faults.bidir_moves && across.hier.keeps_whole(net) {
        return Err(Left::Bidirectional);
    }
    let module = *design.nets.parent.get(net.raw());
    let index = |j: usize| u32::try_from(j).map_err(|_| Left::Unplanned);
    // The buffer of each load and of each buffer.
    let mut load_of: Vec<Option<usize>> = vec![None; sink_pins.len()];
    let mut parent: Vec<Option<usize>> = vec![None; bufs.len()];
    for (j, b) in bufs.iter().enumerate() {
        for it in &b.items {
            match *it {
                Item::Load(k) => *load_of.get_mut(k).ok_or(Left::Unplanned)? = Some(j),
                Item::Buffer(c) => parent[c] = Some(j),
            }
        }
    }
    let last = load_of
        .get(port.sink)
        .copied()
        .flatten()
        .ok_or(Left::Unplanned)?;
    // The new net of the buffer in front of the port is free: it takes the driver.
    let behind = |j: Option<usize>| match j {
        None => index(last).map(NetRef::New),
        Some(j) if j == last => Ok(NetRef::Existing(net)),
        Some(j) => index(j).map(NetRef::New),
    };
    let mut moves = vec![PinMove {
        pin: port.driver,
        to: behind(None)?,
    }];
    for (k, pin) in sink_pins.iter().enumerate() {
        if k == port.sink {
            continue;
        }
        let pin = pin.ok_or(Left::Unplanned)?;
        let to = behind(load_of[k])?;
        if to != NetRef::Existing(net) {
            moves.push(PinMove { pin, to });
        }
    }
    let buffers = bufs
        .iter()
        .enumerate()
        .map(|(j, b)| {
            Ok(NewBuffer {
                module,
                cell: cells[b.size],
                at: b.at,
                input: behind(parent[j])?,
                output: behind(Some(j))?,
            })
        })
        .collect::<Result<Vec<_>, Left>>()?;
    Ok(BufferPlan {
        net: Some(net),
        nets: vec![module; bufs.len()],
        buffers,
        moves,
        punches: Vec::new(),
        port_moves: Vec::new(),
    })
}

/// The result tree is kept alive only for the export; this keeps the type in the doc.
#[allow(dead_code, reason = "names the node type")]
type _Root = Rc<super::buftree::Bn>;

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree that leaves a load without an edge, and one with fewer nodes than pins, are the
    /// error `TIM0001`; the tree that reaches every pin is given back.
    #[test]
    fn a_tree_that_does_not_reach_a_load_is_an_error() {
        let at = |x, y| Point { x, y };
        let tree = |nodes: Vec<Point>, edges: Vec<(u32, u32)>| sc_steiner::Tree { nodes, edges };
        let nodes = vec![at(0, 0), at(1000, 0), at(1000, 0)];
        let Err(e) = whole(tree(nodes.clone(), vec![(0, 1)]), 2) else {
            panic!("a tree with an unreached load was accepted")
        };
        assert_eq!(e.code().as_str(), "TIM0001");
        assert_eq!(
            e.message,
            "the Steiner tree of a net of 2 loads does not reach every pin (3 nodes, 1 edges)"
        );
        let Err(e) = whole(tree(vec![at(0, 0), at(1000, 0)], vec![(0, 1)]), 2) else {
            panic!("a tree with fewer nodes than pins was accepted")
        };
        assert_eq!(e.code().as_str(), "TIM0001");
        let t = whole(tree(nodes, vec![(0, 1), (1, 2)]), 2);
        assert_eq!(t.ok().map(|t| t.edges), Some(vec![(0, 1), (1, 2)]));
    }
}
