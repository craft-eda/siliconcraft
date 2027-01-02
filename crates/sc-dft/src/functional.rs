//! The scan record in functional mode: the constants of the ports of every module and the
//! resolution of the cells the insertion added.
//!
//! The functional constants of the record (scan enable 0, test mode 0, a held port only when it
//! has a functional value) are propagated through the modules in three-valued logic
//! (`rules/propagate.rs`). [`FunctionalMode::net_consts`] lists the nets of the module input
//! ports that come out constant: the netlist import of `synth.check` reads those ports as
//! constants, so a scan cell sees its scan enable at the inactive value.
//!
//! Every cell in `ScanRecord::inserted` (and the output multiplexer of a shared scan out) is then
//! resolved under the constants: each output must be a constant, or a wire (the function of the
//! cell over its unknown inputs is one of them), or drive only scan in pins of chain cells and
//! scan out ports of the record. Anything else is in [`FunctionalMode::unresolved`]. This is
//! bookkeeping that the caller trusts; the proof of the netlist against the golden side and the
//! external sign-off cover it.
//!
//! A cell that is a wire or an inverter of one input under the constants (the function of the
//! library decides, not the name), such as a buffer that a later step put on a scan link or on
//! the scan enable, is passed: the trace of the test ports and the readers of an inserted cell
//! follow it, and the import reads it as a constant ([`FunctionalMode::const_cells`]). Any
//! other cell on the way stops the trace and gets the diagnostics as before.
//!
//! Scale: the propagation is per module in parallel; the cells are classified in parallel
//! (`try_map_costed`); the readers of an output that needs them are found by two parallel scans
//! of the pin and port tables that keep only the rows on those nets. Memory: the nets of the
//! constants and of the cells that need readers; no array sized by the design beyond the
//! propagation's byte per net.

use craft_api::diag::Diagnostic;
use craft_core::id::{InstId, NetId, PinId, PortId};
use craft_core::names::NameLookup;
use craft_db::library::{Master, MasterClass, PinDirection};
use craft_db::{Design, LibSet, PortDir};

use crate::codes::{NO_LIBRARY, NO_TOP};
use crate::record::{GONE, ScanEnd, ScanRecord};
use crate::rules::TestConstants;
use sc_netlist_logic::model::Model;
use sc_netlist_logic::propagate::propagate;
use sc_netlist_logic::value::{V3, eval};

/// The most unknown inputs of a cell that the wire test enumerates.
const MAX_UNKNOWN: usize = 8;

/// An inserted cell that does not resolve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unresolved {
    /// The cell.
    pub inst: InstId,
    /// `path/name`.
    pub name: String,
    /// Why.
    pub why: String,
    /// The cell is gone or is no library cell in a module the top reaches, so nothing was
    /// resolved; otherwise an output reads as logic.
    pub gone: bool,
    /// The item is a port that only carries test signals and that functional logic reads, not
    /// an inserted cell.
    pub port: bool,
}

/// The record in functional mode.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FunctionalMode {
    /// The nets of module input ports that are constant in functional mode, sorted by net.
    pub net_consts: Vec<(NetId, bool)>,
    /// The ports that only carry test signals, sorted: the module input ports that are
    /// constant in functional mode, and the ports the chain data crosses (the scan in and scan
    /// out ports and the ports the stage `scan` punched through the hierarchy). The golden side
    /// has none of them; the import leaves them out of the netlist side.
    pub test_ports: Vec<PortId>,
    /// The cells that are not inserted and that the import reads as constants: those that are
    /// constant only under the functional constants (a buffer or a gate on the scan enable), and
    /// the wire and inverter cells on the way of the scan data (a buffer on a scan link), whose
    /// outputs read as 0 like the scan data inputs. The instance and the nets of its outputs
    /// with their values, sorted by instance. A link cell that functional logic also reads makes
    /// that logic differ from the golden side, so it fails the proof.
    pub const_cells: Vec<(InstId, Vec<(NetId, bool)>)>,
    /// The inserted cells that do not resolve, in instance order.
    pub unresolved: Vec<Unresolved>,
    /// The inserted cells in the record.
    pub cells: usize,
    /// Cells whose every output is a constant.
    pub constants: usize,
    /// Cells with a wire output (and the other outputs constant).
    pub wires: usize,
    /// Cells that drive only scan in pins and scan out ports.
    pub scan_only: usize,
}

/// What one output of a cell is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Out {
    Const,
    Wire,
    /// Needs the readers of this net.
    Readers(NetId, PinId),
}

/// Resolves the record in functional mode.
///
/// # Errors
/// `DFT0017` for a design without a top module, `DFT0018` for one without a library set, and
/// the kernel errors.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of the resolution in order"
)]
pub fn functional_mode(
    design: &Design,
    libs: &LibSet,
    rec: &ScanRecord,
) -> Result<FunctionalMode, Diagnostic> {
    let Some(top) = design.top else {
        return Err(Diagnostic::new(NO_TOP, "the design has no top module"));
    };
    if design.libs.is_none() {
        return Err(Diagnostic::new(
            NO_LIBRARY,
            "the design holds no library set: run `lib.load` first",
        ));
    }
    let m = Model::new(design, libs, top)?;
    let consts = TestConstants::of_record(rec);
    let vals = propagate(&m, &TestConstants::sorted(&consts.functional))?;
    // Ports that are constant without the test constants (tie-offs of the design) are no test
    // ports: the golden side has them too.
    let free = propagate(&m, &[])?;
    let per_row = craft_kernel::map_range(m.mods.len(), |mi| {
        let md = &m.mods[mi];
        let mut v: Vec<(NetId, bool, PortId)> = Vec::new();
        // The constants of a port come from its first holder only, so a module with several
        // instances gets none (`DB0225` asks for `design.flatten` or the stage `uniquify`).
        if md.instances > 1 {
            return v;
        }
        for &p in &md.ports {
            if *design.ports.dir.get(p.raw()) != PortDir::Input {
                continue;
            }
            let Some(net) = design.ports.net_of(p) else {
                continue;
            };
            if let Some(ix) = md.net_ix(net)
                && let Some(b) = vals.get(mi, ix).known()
                && free.get(mi, ix).known().is_none()
            {
                v.push((net, b, p));
            }
        }
        v
    });
    let flat: Vec<(NetId, bool, PortId)> = per_row.into_iter().flatten().collect();
    let mut net_consts: Vec<(NetId, bool)> = flat.iter().map(|x| (x.0, x.1)).collect();
    net_consts.sort_unstable();
    net_consts.dedup();
    let mut test_ports: Vec<PortId> = flat.iter().map(|x| x.2).collect();
    // The ports the chain data crosses: each scan in net traced back, and each scan out port
    // traced back, through ports and instance pins to the cell that drives them.
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut shared: Vec<PortId> = Vec::new();
    for c in &rec.chains {
        for cell in &c.cells {
            if let Some(s) = pin_start(&m, cell.si) {
                starts.push(s);
            }
        }
        // A dedicated scan port only carries test signals: its net starts a trace. A shared port is
        // a functional port too (the golden side has it) and is never a test port; the trace of
        // the data on a shared scan out starts at the scan data input of its multiplexer.
        for e in [c.scan_in, c.scan_out] {
            match e {
                ScanEnd::Port(p) => {
                    test_ports.push(p);
                    if p.raw() != GONE
                        && p.raw() < design.ports.len()
                        && design.ports.is_alive(p)
                        && let Some(mi) = m.row_of(*design.ports.module.get(p.raw()))
                        && let Some(ix) = design.ports.net_of(p).and_then(|n| m.mods[mi].net_ix(n))
                    {
                        starts.push((mi, ix));
                    }
                }
                ScanEnd::SharedPort { port, mux } => {
                    shared.push(port);
                    if let Some(s) = mux.and_then(|x| mux_data_start(&m, x)) {
                        starts.push(s);
                    }
                }
            }
        }
    }
    let crossed = craft_kernel::map_range(starts.len(), |k| trace_ports(&m, &vals, starts[k]));
    let mut link_cells: Vec<InstId> = Vec::new();
    for (ports, cells) in crossed {
        test_ports.extend(ports);
        link_cells.extend(cells);
    }
    link_cells.sort_unstable();
    link_cells.dedup();
    test_ports.retain(|p| !shared.contains(p));
    test_ports.sort_unstable();
    test_ports.dedup();

    let mut cells: Vec<InstId> = rec.inserted.clone();
    for c in &rec.chains {
        if let ScanEnd::SharedPort { mux: Some(x), .. } = c.scan_out {
            cells.push(x);
        }
    }
    cells.sort_unstable();
    cells.dedup();
    let const_rows = craft_kernel::map_range(m.mods.len(), |mi| {
        let mut v: Vec<(InstId, Vec<(NetId, bool)>)> = Vec::new();
        let md = &m.mods[mi];
        for &inst in &md.insts {
            let Some(master) = m.master(inst) else {
                continue;
            };
            if master.seq.is_some()
                || master.class != MasterClass::Core
                || cells.binary_search(&inst).is_ok()
            {
                continue;
            }
            let pins = m.pin_map(inst, master);
            if link_cells.binary_search(&inst).is_ok() {
                let outs: Vec<(NetId, bool)> = master
                    .pins
                    .iter()
                    .enumerate()
                    .filter(|(_, mp)| mp.direction == PinDirection::Output)
                    .filter_map(|(pix, _)| pins[pix].and_then(|p| m.pin_net(p)))
                    .map(|n| (n, false))
                    .collect();
                v.push((inst, outs));
                continue;
            }
            let mut outs: Vec<(NetId, bool)> = Vec::new();
            let mut all = true;
            for (pix, mp) in master.pins.iter().enumerate() {
                if mp.direction != PinDirection::Output {
                    continue;
                }
                let Some(net) = pins[pix].and_then(|p| m.pin_net(p)) else {
                    continue;
                };
                let known = md.net_ix(net).and_then(|ix| {
                    let b = vals.get(mi, ix).known()?;
                    free.get(mi, ix).known().is_none().then_some(b)
                });
                match known {
                    Some(b) => outs.push((net, b)),
                    None => all = false,
                }
            }
            if all && !outs.is_empty() {
                v.push((inst, outs));
            }
        }
        v
    });
    let mut const_cells: Vec<(InstId, Vec<(NetId, bool)>)> =
        const_rows.into_iter().flatten().collect();
    const_cells.sort_unstable_by_key(|c| c.0);
    let mut out = FunctionalMode {
        net_consts,
        const_cells,
        test_ports: test_ports.clone(),
        cells: cells.len(),
        ..FunctionalMode::default()
    };

    // Stage 1: per cell and output, constant, wire or in need of the readers.
    let stage1 =
        craft_kernel::try_map_costed(&cells, |_| 1, |_, &inst| Ok(classify(&m, &vals, inst)))?;
    let mut need: Vec<(NetId, PinId)> = Vec::new();
    for r in stage1.iter().flatten().flatten() {
        if let Out::Readers(n, p) = r {
            need.push((*n, *p));
        }
    }
    need.sort_unstable();
    need.dedup();

    // Stage 2: the readers of those nets (two parallel scans that keep the rows on them). A wire
    // or an inverter cell on a net passes its readers on: the readers of its output count as
    // readers of the net, and its own pins are no readers.
    let nets: Vec<NetId> = need.iter().map(|x| x.0).collect();
    let mut si_pins: Vec<PinId> = Vec::new();
    let mut out_ports: Vec<PortId> = Vec::new();
    for c in &rec.chains {
        si_pins.extend(c.cells.iter().map(|x| x.si));
        if let ScanEnd::Port(p) = c.scan_out {
            out_ports.push(p);
        }
    }
    si_pins.sort_unstable();
    out_ports.sort_unstable();
    // For each net: a reader that is not allowed, if any.
    let bad_of =
        |bad: &[(NetId, String)], n: NetId| bad.iter().find(|b| b.0 == n).map(|b| b.1.clone());
    let mut drivers: Vec<PinId> = need.iter().map(|x| x.1).collect();
    drivers.sort_unstable();
    let mut bad: Vec<(NetId, String)> = Vec::new();
    let through = through_cells(&m, &vals);
    let mut skip: Vec<PinId> = through.iter().flat_map(|t| [t.in_pin, t.out_pin]).collect();
    skip.sort_unstable();
    skip.dedup();
    if !nets.is_empty() {
        let rn = reach(&through, &nets);
        let pin_rows = craft_kernel::map_range(design.pins.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            let pin = PinId::new(i);
            if !*design.pins.alive.get(i) || !design.insts.is_alive(*design.pins.inst.get(i)) {
                return None;
            }
            let net = (*design.pins.net.get(i))?;
            let seeds = seeds_of(&rn, net);
            if seeds.is_empty() {
                return None;
            }
            // The driver of the net is no reader.
            if drivers.binary_search(&pin).is_ok() || skip.binary_search(&pin).is_ok() {
                return None;
            }
            if si_pins.binary_search(&pin).is_ok() {
                return None;
            }
            let inst = *design.pins.inst.get(i);
            let name = format!(
                "pin `{}` of `{}`",
                design.name(*design.pins.port.get(i)),
                design.inst_name(inst)
            );
            Some(
                seeds
                    .iter()
                    .map(|s| (s.1, name.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        let port_rows = craft_kernel::map_range(design.ports.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            let p = PortId::new(i);
            if !design.ports.is_alive(p) || *design.ports.dir.get(i) == PortDir::Input {
                return None;
            }
            let net = design.ports.net_of(p)?;
            let seeds = seeds_of(&rn, net);
            if seeds.is_empty() || out_ports.binary_search(&p).is_ok() {
                return None;
            }
            let name = format!("port `{}`", design.name(*design.ports.name.get(i)));
            Some(
                seeds
                    .iter()
                    .map(|s| (s.1, name.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        bad = pin_rows
            .into_iter()
            .chain(port_rows)
            .flatten()
            .flatten()
            .collect();
        bad.sort();
    }

    // The test input ports whose value is live in functional mode (scan data): their nets may be
    // read only by scan in pins, inserted cells (resolved below), ports of children that are
    // test ports themselves, and test ports. Anything else reads scan data as logic.
    let const_ports: Vec<PortId> = {
        let mut v: Vec<PortId> = flat.iter().map(|x| x.2).collect();
        v.sort_unstable();
        v
    };
    let mut data_in: Vec<(NetId, PortId)> = test_ports
        .iter()
        .copied()
        .filter(|p| {
            *design.ports.dir.get(p.raw()) == PortDir::Input
                && const_ports.binary_search(p).is_err()
        })
        .filter_map(|p| design.ports.net_of(p).map(|n| (n, p)))
        .collect();
    data_in.sort_unstable();
    if !data_in.is_empty() {
        let dnets: Vec<NetId> = data_in.iter().map(|x| x.0).collect();
        let rd = reach(&through, &dnets);
        let pin_bad = craft_kernel::map_range(design.pins.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            let pin = PinId::new(i);
            let inst = *design.pins.inst.get(i);
            if !*design.pins.alive.get(i) || !design.insts.is_alive(inst) {
                return None;
            }
            let net = (*design.pins.net.get(i))?;
            let seeds = seeds_of(&rd, net);
            if seeds.is_empty() || skip.binary_search(&pin).is_ok() {
                return None;
            }
            if si_pins.binary_search(&pin).is_ok() || cells.binary_search(&inst).is_ok() {
                return None;
            }
            if let Some(c) = m.child_of(inst)
                && let Some(cp) = m.mods[c].port_by_key(m.pin_key(pin))
                && test_ports.binary_search(&cp).is_ok()
            {
                return None;
            }
            let name = format!(
                "pin `{}` of `{}`",
                design.name(*design.pins.port.get(i)),
                design.inst_name(inst)
            );
            Some(
                seeds
                    .iter()
                    .map(|s| (s.1, name.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        let port_bad = craft_kernel::map_range(design.ports.len() as usize, |i| {
            let i = u32::try_from(i).unwrap_or(u32::MAX);
            let p = PortId::new(i);
            if !design.ports.is_alive(p) || *design.ports.dir.get(i) == PortDir::Input {
                return None;
            }
            let net = design.ports.net_of(p)?;
            let seeds = seeds_of(&rd, net);
            if seeds.is_empty() || test_ports.binary_search(&p).is_ok() {
                return None;
            }
            let name = format!("port `{}`", design.name(*design.ports.name.get(i)));
            Some(
                seeds
                    .iter()
                    .map(|s| (s.1, name.clone()))
                    .collect::<Vec<_>>(),
            )
        });
        let mut found: Vec<(NetId, String)> = pin_bad
            .into_iter()
            .chain(port_bad)
            .flatten()
            .flatten()
            .collect();
        found.sort();
        for (net, port) in &data_in {
            if let Some(r) = found.iter().find(|f| f.0 == *net) {
                out.unresolved.push(Unresolved {
                    inst: InstId::new(GONE),
                    name: format!("port `{}`", design.name(*design.ports.name.get(port.raw()))),
                    why: format!(
                        "an input that only carries test signals is read by {}, which is no scan in pin, inserted cell or test port",
                        r.1
                    ),
                    gone: false,
                    port: true,
                });
            }
        }
    }

    for (&inst, outs) in cells.iter().zip(&stage1) {
        let name = display(&m, inst);
        let Some(outs) = outs else {
            out.unresolved.push(Unresolved {
                inst,
                name,
                why: "it is not a library cell in a module that the top reaches".to_owned(),
                gone: true,
                port: false,
            });
            continue;
        };
        let mut why: Option<String> = None;
        let (mut any_wire, mut any_scan) = (false, false);
        for o in outs {
            match *o {
                Out::Const => {}
                Out::Wire => any_wire = true,
                Out::Readers(n, _) => match bad_of(&bad, n) {
                    None => any_scan = true,
                    Some(r) => {
                        why = Some(format!(
                            "an output is not a constant or a wire under the functional constants and is read by {r}, which is no scan in pin or scan out port"
                        ));
                    }
                },
            }
        }
        match why {
            Some(w) => out.unresolved.push(Unresolved {
                inst,
                name,
                why: w,
                gone: false,
                port: false,
            }),
            None if any_scan => out.scan_only += 1,
            None if any_wire => out.wires += 1,
            None => out.constants += 1,
        }
    }
    Ok(out)
}

/// The module row and net index of the net on the scan data input of the multiplexer `inst` in
/// front of a shared scan out.
fn mux_data_start(m: &Model<'_>, inst: InstId) -> Option<(usize, usize)> {
    let master = m.master(inst)?;
    let hi = crate::insert::mux_roles(master).first()?.hi;
    let pins = m.pin_map(inst, master);
    pin_start(m, pins[usize::from(hi)]?)
}

/// The module row and net index of the net on `pin`.
fn pin_start(m: &Model<'_>, pin: PinId) -> Option<(usize, usize)> {
    let d = m.d;
    if pin.raw() == GONE || pin.raw() >= d.pins.len() || !*d.pins.alive.get(pin.raw()) {
        return None;
    }
    let inst = *d.pins.inst.get(pin.raw());
    if !d.insts.is_alive(inst) {
        return None;
    }
    let mi = m.row_of(*d.insts.parent.get(inst.raw()))?;
    let ix = m.mods[mi].net_ix(m.pin_net(pin)?)?;
    Some((mi, ix))
}

/// The ports on the way from the net `(mi, ix)` back to the cell that drives it: an input port
/// of a module leads to the net of its instance pin in the parent, an output pin of an
/// instance to the net of the output port in the module behind it, a wire or an inverter cell
/// to the net of its input.
fn trace_ports(
    m: &Model<'_>,
    vals: &sc_netlist_logic::propagate::Values,
    (mut mi, mut ix): (usize, usize),
) -> (Vec<PortId>, Vec<InstId>) {
    use sc_netlist_logic::model::Drv;
    let mut ports = Vec::new();
    let mut cells = Vec::new();
    // A path crosses each module boundary once and each cell once; the bound only guards a loop.
    let bound = m.mods.iter().map(|x| x.nets.len() + 1).sum::<usize>();
    for _ in 0..=bound {
        match m.mods[mi].driver[ix] {
            // A wire or an inverter under the test constants: the data passes it.
            Drv::Cell { inst, ix: out, .. } => {
                let Some(master) = m.master(inst) else { break };
                let pins = m.pin_map(inst, master);
                let Some((ipin, _)) = wire_of(m, vals, mi, master, &pins, usize::from(out)) else {
                    break;
                };
                let Some(up) = pins[ipin]
                    .and_then(|p| m.pin_net(p))
                    .and_then(|n| m.mods[mi].net_ix(n))
                else {
                    break;
                };
                cells.push(inst);
                ix = up;
            }
            Drv::Port(p) => {
                ports.push(p);
                let Some((pm, inst)) = m.mods[mi].parent else {
                    break;
                };
                let key = (
                    m.d.ports.name.get(p.raw()).raw(),
                    *m.d.ports.bit.get(p.raw()),
                );
                let Some(up) = m
                    .pin_by_key(inst, key)
                    .and_then(|pin| m.pin_net(pin))
                    .and_then(|n| m.mods[pm].net_ix(n))
                else {
                    break;
                };
                (mi, ix) = (pm, up);
            }
            Drv::Child { pin, inst } => {
                let Some(c) = m.child_of(inst) else { break };
                let Some(port) = m.mods[c].port_by_key(m.pin_key(pin)) else {
                    break;
                };
                ports.push(port);
                let Some(down) = m.d.ports.net_of(port).and_then(|n| m.mods[c].net_ix(n)) else {
                    break;
                };
                (mi, ix) = (c, down);
            }
            _ => break,
        }
    }
    (ports, cells)
}

fn display(m: &Model<'_>, inst: InstId) -> String {
    if inst.raw() == GONE || inst.raw() >= m.d.insts.len() {
        return format!("(row {})", inst.raw());
    }
    match m.row_of(*m.d.insts.parent.get(inst.raw())) {
        Some(row) => m.full_name(row, inst),
        None => m.inst_name(inst).to_owned(),
    }
}

/// The outputs of `inst`; `None` when the cell cannot be read at all.
fn classify(
    m: &Model<'_>,
    vals: &sc_netlist_logic::propagate::Values,
    inst: InstId,
) -> Option<Vec<Out>> {
    let d = m.d;
    if inst.raw() == GONE || inst.raw() >= d.insts.len() || !d.insts.is_alive(inst) {
        return None;
    }
    let mi = m.row_of(*d.insts.parent.get(inst.raw()))?;
    let master = m.master(inst)?;
    let md = &m.mods[mi];
    let pins = m.pin_map(inst, master);
    let comb = master.seq.is_none() && master.class == MasterClass::Core;
    let mut res = Vec::new();
    for (pix, mp) in master.pins.iter().enumerate() {
        if mp.direction != PinDirection::Output {
            continue;
        }
        let Some(pin) = pins[pix] else { continue };
        let Some(net) = m.pin_net(pin) else { continue };
        let Some(ix) = md.net_ix(net) else { continue };
        if vals.get(mi, ix).known().is_some() {
            res.push(Out::Const);
            continue;
        }
        let wire =
            comb && wire_of(m, vals, mi, master, &pins, pix).is_some_and(|(_, inverted)| !inverted);
        res.push(if wire {
            Out::Wire
        } else {
            Out::Readers(net, pin)
        });
    }
    Some(res)
}

/// Whether the output pin `pix` of a combinational cell is, under the constants, a wire or an
/// inverter of one of its inputs: the master pin index of that input and whether it inverts.
/// The function of the library decides, never the name of the cell. `None` for a cell that is
/// sequential, three-state or not a core cell, for a function with more than [`MAX_UNKNOWN`]
/// unknown inputs and for an input that has no net.
fn wire_of(
    m: &Model<'_>,
    vals: &sc_netlist_logic::propagate::Values,
    mi: usize,
    master: &Master,
    pins: &[Option<PinId>],
    pix: usize,
) -> Option<(usize, bool)> {
    let mp = &master.pins[pix];
    if master.seq.is_some() || master.class != MasterClass::Core || mp.three_state.is_some() {
        return None;
    }
    let f = mp.function.as_ref()?;
    let md = &m.mods[mi];
    let net_ix = |p: Option<PinId>| p.and_then(|p| m.pin_net(p)).and_then(|n| md.net_ix(n));
    // The pins the function reads that the constants leave unknown.
    let mut unknown: Vec<u16> = Vec::new();
    let mut known: Vec<(u16, V3)> = Vec::new();
    for (k, q) in master.pins.iter().enumerate() {
        if q.direction != PinDirection::Input {
            continue;
        }
        let k16 = u16::try_from(k).unwrap_or(u16::MAX);
        match net_ix(pins[k]).map(|i| vals.get(mi, i)) {
            Some(v) if v != V3::X => known.push((k16, v)),
            _ => unknown.push(k16),
        }
    }
    if unknown.len() > MAX_UNKNOWN {
        return None;
    }
    // The table over the unknown pins; a wire or an inverter when it is one of them.
    let rows = 1usize << unknown.len();
    let table = |row: usize| {
        eval(f, &|p| {
            if let Some(&(_, v)) = known.iter().find(|k| k.0 == p) {
                return v;
            }
            match unknown.iter().position(|&u| u == p) {
                Some(u) => V3::from_bool(row >> u & 1 == 1),
                None => V3::X,
            }
        })
        .known()
    };
    (0..unknown.len()).find_map(|j| {
        let pin = usize::from(unknown[j]);
        net_ix(pins[pin])?;
        [false, true].into_iter().find_map(|inverted| {
            (0..rows)
                .all(|row| table(row) == Some((row >> j & 1 == 1) != inverted))
                .then_some((pin, inverted))
        })
    })
}

/// A cell that is a wire or an inverter of one input under the constants.
struct Through {
    in_net: NetId,
    out_net: NetId,
    in_pin: PinId,
    out_pin: PinId,
}

/// The wire and inverter cells of every module, sorted by input net.
fn through_cells(m: &Model<'_>, vals: &sc_netlist_logic::propagate::Values) -> Vec<Through> {
    let rows = craft_kernel::map_range(m.mods.len(), |mi| {
        let mut v: Vec<Through> = Vec::new();
        for &inst in &m.mods[mi].insts {
            let Some(master) = m.master(inst) else {
                continue;
            };
            if master.seq.is_some() {
                continue;
            }
            let pins = m.pin_map(inst, master);
            for (pix, mp) in master.pins.iter().enumerate() {
                if mp.direction != PinDirection::Output {
                    continue;
                }
                let Some(out_pin) = pins[pix] else { continue };
                let Some(out_net) = m.pin_net(out_pin) else {
                    continue;
                };
                if m.mods[mi]
                    .net_ix(out_net)
                    .is_some_and(|ix| vals.get(mi, ix).known().is_some())
                {
                    continue;
                }
                if let Some((ipin, _)) = wire_of(m, vals, mi, master, &pins, pix)
                    && let Some(in_pin) = pins[ipin]
                    && let Some(in_net) = m.pin_net(in_pin)
                {
                    v.push(Through {
                        in_net,
                        out_net,
                        in_pin,
                        out_pin,
                    });
                }
            }
        }
        v
    });
    let mut all: Vec<Through> = rows.into_iter().flatten().collect();
    all.sort_unstable_by_key(|t| (t.in_net, t.out_net, t.in_pin));
    all
}

/// The nets reached from `seeds` through wire and inverter cells, as `(net, seed)` sorted; each
/// seed reaches itself.
fn reach(through: &[Through], seeds: &[NetId]) -> Vec<(NetId, NetId)> {
    let mut seen: std::collections::BTreeSet<(NetId, NetId)> =
        seeds.iter().map(|&n| (n, n)).collect();
    let mut work: Vec<(NetId, NetId)> = seen.iter().copied().collect();
    while let Some((net, seed)) = work.pop() {
        let at = through.partition_point(|t| t.in_net < net);
        for t in through[at..].iter().take_while(|t| t.in_net == net) {
            if seen.insert((t.out_net, seed)) {
                work.push((t.out_net, seed));
            }
        }
    }
    seen.into_iter().collect()
}

/// The seeds that reach `net`.
fn seeds_of(reach: &[(NetId, NetId)], net: NetId) -> &[(NetId, NetId)] {
    let at = reach.partition_point(|r| r.0 < net);
    let n = reach[at..].iter().take_while(|r| r.0 == net).count();
    &reach[at..at + n]
}
