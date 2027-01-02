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

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::{BufferCell, StageSink};
use sc_steiner::{Lut, SteinerKnobs};
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Rf, VertexId};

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
    /// The name of the cell of each size, for a message.
    pub names: Vec<String>,
    /// The length in dbu of the wire from the place of a buffer of each size to its input pin
    /// (`BufferCell::in_off`): the edit puts the cell at the place the search chose, so its
    /// input pin is that far from it.
    pub stubs: Vec<i64>,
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
    /// What the stage model reports; `OPT0313` for a fast buffer with no delay for an output
    /// edge.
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
            names: Vec::new(),
            stubs: Vec::new(),
            wire,
        };
        for i in order {
            let (b, buf) = (&cells[i], &bufs[i]);
            let op = buf.timing.out_pin;
            // Every size has a delay for both output edges, or the list is refused here and
            // not at the first net whose search asks for the missing one.
            for edge in sc_timing::types::Rf::ALL {
                size_delay(calc, &buf.name, (b.cell, op), edge, tgt, b.in_cap_ff)?;
            }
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
            out.names.push(buf.name.clone());
            out.stubs
                .push(i64::from(b.in_off.x.abs()) + i64::from(b.in_off.y.abs()));
        }
        Ok((!out.sizes.is_empty()).then_some(out))
    }
}

/// The sizes as the search reads them on a net whose wire has `c` fF per dbu: the capacitance
/// of a size is that of its input pin and of the wire from the place of the buffer to that pin
/// (`stubs`, in dbu, by size). The search puts a buffer at a point of the tree and the edit puts
/// the cell there, so the net in front reaches the pin over that wire. Read without it, a buffer
/// in front of the input pin of a buffer hides the wire to that pin and shows none of its own:
/// the search then takes one more buffer at the same place each time it reads the net, until
/// the slack behind is used up. The order is by that capacitance and then by size; `Size::id`
/// is the index in `sizes`. `stubs` has one entry for each size (`Sizes::new` fills both in one
/// loop).
#[must_use]
pub fn on_net(sizes: &[Size], stubs: &[i64], c: f64) -> Vec<Size> {
    debug_assert_eq!(
        sizes.len(),
        stubs.len(),
        "one wire to the pin for each size"
    );
    let mut out: Vec<Size> = sizes
        .iter()
        .zip(stubs)
        .enumerate()
        .map(|(i, (z, &stub))| {
            #[allow(clippy::cast_precision_loss, reason = "a length in dbu")]
            let stub = stub.max(0) as f64;
            Size {
                id: i,
                cap: z.cap + stub * c.max(0.0),
                ..*z
            }
        })
        .collect();
    out.sort_by(|a, b| a.cap.total_cmp(&b.cap).then(a.id.cmp(&b.id)));
    out
}

/// The delay in ps of the buffer `cell` into its output pin for the output edge `edge` at the
/// load `load` fF, its input at the slews `tgt`.
///
/// # Errors
/// `OPT0313` when the library has no delay of the buffer `name` for that edge: the search would
/// rate every option with that buffer by a delay it does not have.
fn size_delay(
    calc: &StageCalc<'_>,
    name: &str,
    (cell, out_pin): (LibCellId, u16),
    edge: sc_timing::types::Rf,
    tgt: [f64; 2],
    load: f64,
) -> Result<f64, Diagnostic> {
    calc.gate_delay_ps(cell, out_pin, Some(edge), tgt, load)
        .ok_or_else(|| {
            let edge = match edge {
                sc_timing::types::Rf::Rise => "rising",
                sc_timing::types::Rf::Fall => "falling",
            };
            Diagnostic::new(
                crate::codes::BUFFER_MOVE_NO_DELAY,
                format!(
                    "the buffer `{name}` has no delay for a {edge} output edge, so the buffer \
                     move cannot rate a buffer of this cell"
                ),
            )
        })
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

/// The stage of the driver of `s` with its sinks as they are, as the timer has it.
fn real_detail(
    calc: &StageCalc<'_>,
    s: &crate::setup::Stage,
) -> Result<sc_buffer::StageDetail, Diagnostic> {
    let sinks: Vec<StageSink> = s
        .sinks
        .iter()
        .map(|k| StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
            pin: k.pin,
        })
        .collect();
    calc.driver_arc_detail(
        s.cell,
        s.out_pin,
        s.driver,
        s.at,
        &sinks,
        s.in_pin,
        [f64::NAN; 2],
    )
}

/// The least transition limit of the driver pin of a net, with no limit as infinity.
fn driver_slew_limit(nl: &sc_timing::drc::NetLimits) -> f64 {
    nl.driver_transition
        .iter()
        .flatten()
        .map(|l| l.0)
        .fold(f64::INFINITY, f64::min)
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
    let nan = [f64::NAN; 2];
    let real = real_detail(calc, s)?;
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
    // The sizes on this net, each with the wire to its input pin; `Size::id` is the size.
    let at_cell = armed(EngineFault::RebufPinAtCell);
    let on = on_net(
        &sizes.sizes,
        &sizes.stubs,
        if at_cell { 0.0 } else { wire.1 },
    );
    // The first size and edge the library has no delay for (`Sizes::new` asked every size at
    // its own input capacitance, so this is a delay that is missing at another load only).
    // The search takes a number for every option and cannot stop, so the move fails after it
    // and no result is read.
    let no_delay = std::cell::RefCell::new(None);
    let buf_delay = |size: usize, rf: usize, load: f64| -> f64 {
        let k = on[size].id;
        let (cell, edge) = ((sizes.cells[k], sizes.out_pins[k]), Rf::ALL[rf]);
        size_delay(calc, &sizes.names[k], cell, edge, env.tgt, load).unwrap_or_else(|e| {
            no_delay.borrow_mut().get_or_insert(e);
            0.0
        })
    };
    let slew_limit = driver_slew_limit(nl);
    let e = Env {
        sizes: on.clone(),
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
    let best = search.rebuffer(&root);
    if let Some(e) = no_delay.take() {
        return Err(e);
    }
    let Some(best) = best else {
        return Ok(None);
    };
    let mut bufs = Vec::new();
    let mut top = Vec::new();
    best.collect(&mut bufs, &mut top);
    for b in &mut bufs {
        b.size = on[b.size].id;
    }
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
    design: &craft_db::Design,
    net: craft_core::id::NetId,
    sink_pins: &[Option<craft_core::id::PinId>],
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
    design: &craft_db::Design,
    net: craft_core::id::NetId,
    sink_pins: &[Option<craft_core::id::PinId>],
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
    pub driver: craft_core::id::PinId,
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
    design: &craft_db::Design,
    net: craft_core::id::NetId,
    sink_pins: &[Option<craft_core::id::PinId>],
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

    /// The search rates a buffer by its delay for each output edge. A cell with no delay for an
    /// edge is the error `OPT0313` that names the cell and the edge, never a delay of 0, which
    /// would rate the cell as the fastest buffer of the list.
    #[test]
    fn a_buffer_with_no_delay_for_an_edge_is_an_error_and_not_a_delay_of_zero() {
        use sc_timing::delay::{DelayMode, PackedLib};
        use sc_timing::types::Rf;
        let libs = crate::rewrite::fixtures::sky130();
        let (packed, _) = PackedLib::build(libs).unwrap();
        let calc = StageCalc::lumped(&packed, DelayMode::Correlate);
        let tgt = [50.0, 50.0];
        let buf = libs.cell("sky130_fd_sc_hd__buf_1").unwrap();
        let out = calc.buffer_timing(buf).unwrap().out_pin;
        for edge in Rf::ALL {
            let d = size_delay(&calc, "buf_1", (buf, out), edge, tgt, 5.0).unwrap();
            assert!(d.is_finite() && d > 0.0, "{d}");
        }
        // The tie cell has outputs and no arc into them: no delay for either edge.
        let tie = libs.cell("sky130_fd_sc_hd__conb_1").unwrap();
        for (edge, name) in [(Rf::Rise, "rising"), (Rf::Fall, "falling")] {
            let e = size_delay(&calc, "conb_1", (tie, 0), edge, tgt, 5.0).unwrap_err();
            assert_eq!(e.code().as_str(), "OPT0313");
            assert!(
                e.message.contains("`conb_1`") && e.message.contains(name),
                "{}",
                e.message
            );
        }
    }

    /// The sizes on a net are in the order of their capacitance with the wire to the pin, and
    /// each keeps the index it has in the list it came from: a size with the smaller pin and
    /// the longer wire to it comes second on a net whose wire outweighs the pins.
    #[test]
    fn the_sizes_on_a_net_are_ordered_with_the_wire_and_keep_their_index() {
        use super::super::buftree::Asym;
        let size = |id: usize, cap: f64| Size {
            id,
            cap,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            area: 1.0,
            intrinsic: fd(100.0),
            max_cap: 1000.0,
            drive_res: 5.0,
            asym: Asym::default(),
        };
        let base = [size(0, 2.0), size(1, 3.0)];
        let caps = |c: f64| -> Vec<(usize, f64)> {
            on_net(&base, &[4000, 1000], c)
                .iter()
                .map(|z| (z.id, z.cap))
                .collect()
        };
        assert_eq!(caps(0.0), [(0, 2.0), (1, 3.0)]);
        assert_eq!(caps(0.001), [(1, 4.0), (0, 6.0)]);
    }

    /// The buffer moves on one net, one after the other, as the setup search makes them: the
    /// search of the net, the edit (the cell at the place of the buffer, so its input pin is
    /// `off` away and is the new load in the place of what the buffer drives), and the search
    /// again. The number of moves that put a buffer in, at most `rounds`.
    fn moves(stubs: &[i64], off: (i32, i32), rounds: usize) -> usize {
        use super::super::buftree::{Asym, Drv, Item};
        const WIRE: (f64, f64) = (0.000_001, 0.0002);
        let pin = 2.0;
        let base = [Size {
            id: 0,
            cap: pin,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            area: 1.0,
            intrinsic: fd(100.0),
            max_cap: 1000.0,
            drive_res: 5.0,
            asym: Asym::default(),
        }];
        let load = |x: i32, y: i32, cap: f64, slack: f64| LoadIn {
            at: Point { x, y },
            cap,
            fanout: 1.0,
            max_slew: f64::INFINITY,
            slack: Some((slack, 0)),
        };
        // A weak driver, a critical load and a load with 2000 ps of slack next to it.
        let mut loads = vec![load(-2000, 0, 5.0, -700.0), load(3000, 0, 2.0, 2000.0)];
        let bd = |_: usize, _: usize, l: f64| 100.0 + 5.0 * l;
        let dr = |_: usize, cap: f64| Drv {
            delay: 50.0 + 9.0 * cap,
            correction: 150.0 - (50.0 + 9.0 * cap),
            slew: 0.0,
        };
        let mut made = 0;
        for _ in 0..rounds {
            let env = Env {
                sizes: on_net(&base, stubs, WIRE.1),
                wire: WIRE,
                shape: 1.5,
                fanout_limit: f64::INFINITY,
                drvr_slew_limit: f64::INFINITY,
                drvr_res: 9.0,
                rewrite: true,
                buf_delay: &bd,
                drvr: &dr,
            };
            let tree = tree_of(Point { x: 0, y: 0 }, &loads).unwrap();
            let root = from_tree(&tree, &loads, WIRE, 1.5).unwrap();
            let Some(best) = Net::new(&env).rebuffer(&root) else {
                break;
            };
            let (mut bufs, mut top) = (Vec::new(), Vec::new());
            best.collect(&mut bufs, &mut top);
            // The case is the buffer that takes the load with slack alone.
            let Some(b) = bufs.first() else { break };
            assert_eq!((bufs.len(), &b.items[..]), (1, &[Item::Load(1)][..]));
            let behind = loads[1].slack.unwrap().0 - bd(0, 0, loads[1].cap);
            loads[1] = load(b.at.x + off.0, b.at.y + off.1, pin, behind);
            made += 1;
        }
        made
    }

    /// A buffer that takes a load with slack off a weak driver is one move: the next search of
    /// the net finds the input pin of that buffer a short wire from its place and puts no
    /// buffer in front of it, because a buffer there would have the same wire to its own pin.
    /// Read at the place of the cell (no wire to the pin), each search takes one more buffer in
    /// front of the last, until the slack behind is used up.
    #[test]
    fn a_buffer_is_not_put_in_front_of_a_buffer_for_the_wire_to_its_pin() {
        let off = (262, 1170);
        assert_eq!(moves(&[1432], off, 40), 1);
        // The search that reads the input pin at the place of the cell builds the chain.
        assert!(moves(&[0], off, 40) >= 10, "{}", moves(&[0], off, 40));
    }
}
