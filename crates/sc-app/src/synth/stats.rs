//! The statistics of a netlist that every synthesis step prints: the cells, their area and mix,
//! the pins, ports and nets, the logic depth and the largest fanout.
//!
//! [`netlist_stats`] computes them from the design in the database. The work is one task per
//! module, run in parallel and merged in module order, so the result is the same at any thread
//! count. A task sizes its arrays by the nets and cells of its own module (a dense local index),
//! never by the design. The merge walks the module tree once, a serial part of the size of the
//! module count, to give each module the number of times it is instantiated below the top.
//!
//! Counts take every module instance into account: a module that the design instantiates `n`
//! times counts `n` times, as in the netlist after `design.uniquify`. Ports are those of the top
//! module. The logic depth and the largest fanout are the largest over the modules: a path does
//! not cross a module boundary.

use schemars::JsonSchema;
use serde::Serialize;

use sc_core::id::{LibCellId, ModuleId};
use sc_core::names::NameLookup as _;
use sc_db::library::{Master, MasterClass, PinDirection, PinUse, Repeater, SeqKind};
use sc_db::{Csr, Db, Design, MasterRef, PortDir};

/// The cells of the netlist by what they do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct CellMix {
    /// The cells that compute the complement of their one input (by Liberty function).
    pub inverters: u64,
    /// The cells that copy their one input (by Liberty function).
    pub buffers: u64,
    /// The edge-triggered flops (by Liberty group).
    pub flops: u64,
    /// All other cells: logic gates, latches, clock gates, ties and macros.
    pub other: u64,
}

/// The size and shape of a netlist: everything of [`NetlistStats`] that is not a count of
/// cells.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct NetlistShape {
    /// The signal and clock pins of all instances (all pins of a module instance, the signal
    /// and clock pins of a cell: power and ground pins are left out). A module that is
    /// instantiated `n` times counts `n` times.
    pub instance_pins: u64,
    /// The ports of the top module.
    pub ports: u64,
    /// The nets of all modules. A module that is instantiated `n` times counts `n` times.
    pub nets: u64,
    /// The largest number of library cells on a path between ports and registers inside one
    /// module (the largest over the modules). Paths do not cross a module boundary. A cell on a
    /// combinational loop and the cells it feeds have no depth and are left out; a net with two
    /// combinational drivers counts as driven by the last of them in instance order.
    pub logic_depth: u32,
    /// The most loads on one net (input pins of cells and instances, and output ports), the
    /// largest over the modules.
    pub largest_fanout: u32,
    /// The cells by what they do.
    pub cell_mix: CellMix,
    /// The area of the flops divided by the area of all cells, 0 for a design without area.
    pub flop_area_share: f64,
}

/// The statistics of a netlist, with every module instance counted.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct NetlistStats {
    /// The library cells. A module that is instantiated `n` times counts `n` times.
    pub cells: u64,
    /// The edge-triggered flops, counted the same way.
    pub flops: u64,
    /// The latches, counted the same way.
    pub latches: u64,
    /// The clock gates, counted the same way.
    pub clock_gates: u64,
    /// The area of the library cells, in square microns, counted the same way.
    pub area_um2: f64,
    /// The size and shape of the netlist.
    #[serde(flatten)]
    pub shape: NetlistShape,
}

/// What a library cell is, for the statistics.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Inverter,
    Buffer,
    Flop,
    Latch,
    ClockGate,
    /// A combinational cell that is neither.
    Logic,
    /// A cell with no logic to follow: a macro, a filler, a tap.
    Other,
}

/// One library cell: its kind, area and the role of each pin.
struct Cell {
    kind: Kind,
    area: f64,
    /// Per pin of the master: `(name, role)`.
    pins: Vec<(String, Role)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    In,
    Out,
    None,
}

fn classify(m: &Master) -> Cell {
    let kind = match (&m.seq, m.class) {
        (Some(s), _) => match s.kind {
            SeqKind::Flop => Kind::Flop,
            SeqKind::Latch => Kind::Latch,
            SeqKind::ClockGate => Kind::ClockGate,
        },
        (None, c) if c == MasterClass::Core || is_tie(c) => match m.repeater() {
            Some(r) if r.kind == Repeater::Inverter => Kind::Inverter,
            Some(_) => Kind::Buffer,
            None => Kind::Logic,
        },
        _ => Kind::Other,
    };
    let pins = m
        .pins
        .iter()
        .map(|p| {
            let signal = matches!(p.use_, PinUse::Signal | PinUse::Clock);
            let role = match p.direction {
                PinDirection::Input if signal => Role::In,
                PinDirection::Output if signal => Role::Out,
                _ => Role::None,
            };
            (p.name.clone(), role)
        })
        .collect();
    Cell {
        kind,
        area: m.area_um2.unwrap_or(0.0),
        pins,
    }
}

fn is_tie(c: MasterClass) -> bool {
    matches!(c, MasterClass::CoreTieHigh | MasterClass::CoreTieLow)
}

/// The counts of one module, each module counted once.
#[derive(Default)]
struct ModuleStats {
    cells: u64,
    flops: u64,
    latches: u64,
    clock_gates: u64,
    inverters: u64,
    buffers: u64,
    area: f64,
    flop_area: f64,
    pins: u64,
    nets: u64,
    depth: u32,
    fanout: u32,
    /// The modules this one instantiates and how often, by module row.
    children: Vec<(u32, u64)>,
}

/// The statistics of the netlist in `db`, `None` when no library is loaded.
#[must_use]
pub fn netlist_stats(db: &Db) -> Option<NetlistStats> {
    design_stats(&db.snapshot().design)
}

/// The statistics of the netlist in `d`, see [`netlist_stats`]; `None` without a library.
///
/// The cost is a few milliseconds per step on a design of 17,000 cells, small against the step
/// (edit-sized), so no 1-thread against N-thread measurement was made.
#[must_use]
pub fn design_stats(d: &Design) -> Option<NetlistStats> {
    // Without a library there are no cells to classify: no statistics, not zeros.
    let libs = d.libs.as_deref()?;
    let modules = d.modules.len() as usize;
    let cells: Vec<Cell> = sc_kernel::map_range(libs.cell_count() as usize, |i| {
        classify(libs.master(LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX))))
    });
    let by = Grouped::new(d);
    let per: Vec<ModuleStats> = sc_kernel::map_range(modules, |m| module_stats(d, &cells, &by, m));
    let mult = multiplicities(d, &per);
    let mut out = NetlistStats::default();
    let mut flop_area = 0.0_f64;
    let mut mix = CellMix::default();
    for (m, s) in per.iter().enumerate() {
        let n = mult[m];
        if n == 0 {
            continue;
        }
        out.cells = out.cells.saturating_add(s.cells.saturating_mul(n));
        out.flops = out.flops.saturating_add(s.flops.saturating_mul(n));
        out.latches = out.latches.saturating_add(s.latches.saturating_mul(n));
        out.clock_gates = out
            .clock_gates
            .saturating_add(s.clock_gates.saturating_mul(n));
        mix.inverters = mix.inverters.saturating_add(s.inverters.saturating_mul(n));
        mix.buffers = mix.buffers.saturating_add(s.buffers.saturating_mul(n));
        let sh = &mut out.shape;
        sh.instance_pins = sh.instance_pins.saturating_add(s.pins.saturating_mul(n));
        sh.nets = sh.nets.saturating_add(s.nets.saturating_mul(n));
        sh.logic_depth = sh.logic_depth.max(s.depth);
        sh.largest_fanout = sh.largest_fanout.max(s.fanout);
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        let times = n as f64;
        out.area_um2 += s.area * times;
        flop_area += s.flop_area * times;
    }
    mix.flops = out.flops;
    mix.other = out
        .cells
        .saturating_sub(mix.inverters)
        .saturating_sub(mix.buffers)
        .saturating_sub(mix.flops);
    out.shape.cell_mix = mix;
    out.shape.flop_area_share = if out.area_um2 > 0.0 {
        flop_area / out.area_um2
    } else {
        0.0
    };
    out.shape.ports = d.top.map_or(0, |t| by.ports.row(t.index()).len() as u64);
    Some(out)
}

/// The live instances, nets and ports of each module, in row order, and the direction of each
/// port by name for the pins of module instances.
struct Grouped {
    insts: Csr<u32>,
    nets: Csr<u32>,
    ports: Csr<u32>,
    /// Per module: `(name, bit, direction)` of its live ports, sorted.
    port_dirs: Vec<Vec<(u32, i32, PortDir)>>,
}

impl Grouped {
    fn new(d: &Design) -> Self {
        let modules = d.modules.len() as usize;
        let pairs = |n: u32, f: &(dyn Fn(u32) -> Option<u32> + Sync)| -> Vec<(u32, u32)> {
            sc_kernel::map_range(n as usize, |i| {
                let i = u32::try_from(i).unwrap_or(u32::MAX);
                f(i).map(|m| (m, i))
            })
            .into_iter()
            .flatten()
            .collect()
        };
        let rows = |n: u32, f: &(dyn Fn(u32) -> Option<u32> + Sync)| -> Csr<u32> {
            sc_kernel::csr_from_pairs(modules, &pairs(n, f)).unwrap_or_else(|_| {
                // A module row out of range cannot happen in a design the database holds.
                Csr {
                    offsets: vec![0; modules + 1],
                    items: Vec::new(),
                }
            })
        };
        let in_range = |m: u32| (m < d.modules.len()).then_some(m);
        let insts = rows(d.insts.len(), &|i| {
            d.insts
                .is_alive(sc_core::id::InstId::new(i))
                .then(|| in_range(d.insts.parent.get(i).raw()))
                .flatten()
        });
        let nets = rows(d.nets.len(), &|i| {
            d.nets
                .is_alive(sc_core::id::NetId::new(i))
                .then(|| in_range(d.nets.parent.get(i).raw()))
                .flatten()
        });
        let ports = rows(d.ports.len(), &|i| {
            d.ports
                .is_alive(sc_core::id::PortId::new(i))
                .then(|| in_range(d.ports.module.get(i).raw()))
                .flatten()
        });
        let port_dirs = sc_kernel::map_range(modules, |m| {
            let mut v: Vec<(u32, i32, PortDir)> = ports
                .row(m)
                .iter()
                .map(|&p| {
                    (
                        d.ports.name.get(p).raw(),
                        *d.ports.bit.get(p),
                        *d.ports.dir.get(p),
                    )
                })
                .collect();
            v.sort_by_key(|&(n, b, _)| (n, b));
            v
        });
        Self {
            insts,
            nets,
            ports,
            port_dirs,
        }
    }

    /// The direction of the port of module `m` that a pin named `name` with `bit` connects.
    fn port_dir(&self, m: usize, name: u32, bit: i32) -> Option<PortDir> {
        let v = self.port_dirs.get(m)?;
        let i = v
            .binary_search_by_key(&(name, bit), |&(n, b, _)| (n, b))
            .ok()?;
        v.get(i).map(|&(_, _, dir)| dir)
    }
}

const NONE: u32 = u32::MAX;

/// The counts of module `m`, one task of the parallel part.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the cells of a module in order"
)]
fn module_stats(d: &Design, cells: &[Cell], by: &Grouped, module: usize) -> ModuleStats {
    let mut st = ModuleStats::default();
    if !d
        .modules
        .alive
        .get(u32::try_from(module).unwrap_or(u32::MAX))
    {
        return st;
    }
    let nets = by.nets.row(module);
    st.nets = nets.len() as u64;
    let local = |n: sc_core::id::NetId| nets.binary_search(&n.raw()).ok();
    let mut loads = vec![0_u32; nets.len()];
    // Output ports are loads of their net.
    for &port in by.ports.row(module) {
        let net = *d.ports.net.get(port);
        if matches!(*d.ports.dir.get(port), PortDir::Output | PortDir::Inout)
            && let Some(slot) = nets.binary_search(&net).ok()
        {
            loads[slot] = loads[slot].saturating_add(1);
        }
    }
    // The combinational cells, with the local nets they read and write.
    let mut in_start = vec![0_u32];
    let mut in_nets: Vec<u32> = Vec::new();
    let mut out_start = vec![0_u32];
    let mut out_nets: Vec<u32> = Vec::new();
    let mut children: Vec<(u32, u64)> = Vec::new();
    for &i in by.insts.row(module) {
        let pins = d.pins_of(sc_core::id::InstId::new(i));
        match *d.insts.master.get(i) {
            MasterRef::Module(callee) => {
                children.push((callee.raw(), 1));
                st.pins += pins.len() as u64;
                for pin in pins {
                    let Some(slot) = d.pins.net.get(pin.raw()).and_then(local) else {
                        continue;
                    };
                    let dir = by.port_dir(
                        callee.index(),
                        d.pins.port.get(pin.raw()).raw(),
                        *d.pins.bit.get(pin.raw()),
                    );
                    if matches!(dir, Some(PortDir::Input | PortDir::Inout)) {
                        loads[slot] = loads[slot].saturating_add(1);
                    }
                }
            }
            MasterRef::LibCell(lib_cell) => {
                let Some(cell) = cells.get(lib_cell.index()) else {
                    continue;
                };
                st.cells += 1;
                st.area += cell.area;
                match cell.kind {
                    Kind::Inverter => st.inverters += 1,
                    Kind::Buffer => st.buffers += 1,
                    Kind::Flop => {
                        st.flops += 1;
                        st.flop_area += cell.area;
                    }
                    Kind::Latch => st.latches += 1,
                    Kind::ClockGate => st.clock_gates += 1,
                    Kind::Logic | Kind::Other => {}
                }
                let comb = matches!(cell.kind, Kind::Inverter | Kind::Buffer | Kind::Logic);
                for pin in pins {
                    let name = d.name(*d.pins.port.get(pin.raw()));
                    let role = cell
                        .pins
                        .iter()
                        .find(|(pin_name, _)| pin_name == name)
                        .map_or(Role::None, |&(_, role)| role);
                    if role != Role::None {
                        st.pins += 1;
                    }
                    let Some(slot) = d.pins.net.get(pin.raw()).and_then(local) else {
                        continue;
                    };
                    let net_ix = u32::try_from(slot).unwrap_or(NONE);
                    match role {
                        Role::In => {
                            loads[slot] = loads[slot].saturating_add(1);
                            if comb {
                                in_nets.push(net_ix);
                            }
                        }
                        Role::Out if comb => out_nets.push(net_ix),
                        _ => {}
                    }
                }
                if comb {
                    in_start.push(u32::try_from(in_nets.len()).unwrap_or(NONE));
                    out_start.push(u32::try_from(out_nets.len()).unwrap_or(NONE));
                }
            }
        }
    }
    st.fanout = loads.iter().copied().max().unwrap_or(0);
    st.depth = depth(nets.len(), &in_start, &in_nets, &out_start, &out_nets);
    children.sort_unstable();
    for (child, times) in children {
        match st.children.last_mut() {
            Some((last, count)) if *last == child => *count += times,
            _ => st.children.push((child, times)),
        }
    }
    st
}

/// The most combinational cells on a path inside a module. Cell `c` reads `in_nets` between
/// `in_start[c]` and `in_start[c + 1]` and writes `out_nets` the same way. The inputs of a
/// register and the nets of ports and module instances start a path, so only a net driven by
/// another combinational cell makes a cell deeper. Cells on a loop and the cells they feed have
/// no depth and are left out. A net with two combinational drivers is driven by the last one
/// in instance order: the readers of the net wait for that driver only.
fn depth(
    nets: usize,
    in_start: &[u32],
    in_nets: &[u32],
    out_start: &[u32],
    out_nets: &[u32],
) -> u32 {
    let n = in_start.len() - 1;
    let range = |start: &[u32], c: usize| start[c] as usize..start[c + 1] as usize;
    let mut driver = vec![NONE; nets];
    for c in 0..n {
        for &net in &out_nets[range(out_start, c)] {
            driver[net as usize] = u32::try_from(c).unwrap_or(NONE);
        }
    }
    // The cells that read each net, by counting sort.
    let mut first = vec![0_u32; nets + 1];
    for &net in in_nets {
        first[net as usize + 1] += 1;
    }
    for i in 0..nets {
        first[i + 1] += first[i];
    }
    let mut cursor = first.clone();
    let mut readers = vec![0_u32; in_nets.len()];
    let mut pending = vec![0_u32; n];
    for c in 0..n {
        for &net in &in_nets[range(in_start, c)] {
            readers[cursor[net as usize] as usize] = u32::try_from(c).unwrap_or(NONE);
            cursor[net as usize] += 1;
            if driver[net as usize] != NONE {
                pending[c] += 1;
            }
        }
    }
    let mut depth = vec![0_u32; n];
    let mut queue: Vec<u32> = (0..n)
        .filter(|&c| pending[c] == 0)
        .map(|c| u32::try_from(c).unwrap_or(NONE))
        .collect();
    let mut at = 0;
    let mut deepest = 0;
    while at < queue.len() {
        let c = queue[at] as usize;
        at += 1;
        depth[c] += 1;
        deepest = deepest.max(depth[c]);
        for &net in &out_nets[range(out_start, c)] {
            if driver[net as usize] as usize != c {
                continue;
            }
            for &r in &readers[first[net as usize] as usize..first[net as usize + 1] as usize] {
                let r = r as usize;
                depth[r] = depth[r].max(depth[c]);
                pending[r] -= 1;
                if pending[r] == 0 {
                    queue.push(u32::try_from(r).unwrap_or(NONE));
                }
            }
        }
    }
    deepest
}

/// How often each module is instantiated below the top: 1 for the top, the sum over its
/// instances for the others, 0 for a module the top does not reach. A design without a top
/// counts every module once. The walk is serial over the module tree.
fn multiplicities(d: &Design, per: &[ModuleStats]) -> Vec<u64> {
    let Some(top) = d.top else {
        return per
            .iter()
            .enumerate()
            .map(|(m, _)| u64::from(*d.modules.alive.get(u32::try_from(m).unwrap_or(u32::MAX))))
            .collect();
    };
    let n = per.len();
    let mut mult = vec![0_u64; n];
    let mut parents = vec![0_u32; n];
    // Count the parents of each module that the top reaches.
    let mut seen = vec![false; n];
    let mut stack = vec![top];
    seen[top.index()] = true;
    while let Some(m) = stack.pop() {
        for &(c, _) in &per[m.index()].children {
            let c = c as usize;
            if c >= n {
                continue;
            }
            parents[c] += 1;
            if !seen[c] {
                seen[c] = true;
                stack.push(ModuleId::new(u32::try_from(c).unwrap_or(0)));
            }
        }
    }
    mult[top.index()] = 1;
    let mut ready = vec![top.index()];
    while let Some(m) = ready.pop() {
        let times = mult[m];
        for &(c, k) in &per[m].children {
            let c = c as usize;
            if c >= n {
                continue;
            }
            mult[c] = mult[c].saturating_add(times.saturating_mul(k));
            parents[c] -= 1;
            if parents[c] == 0 {
                ready.push(c);
            }
        }
    }
    mult
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test code")]

    use sc_api::diag::Diagnostic;
    use sc_api::knob::Knobs as _;
    use sc_db::Db;
    use sc_kernel::Ctx;
    use serde_json::json;

    use super::*;
    use crate::{BuildId, Registry};

    fn run(
        reg: &Registry,
        id: &str,
        ctx: &mut Ctx,
        p: serde_json::Value,
    ) -> Result<serde_json::Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// A session with the sky130 library loaded and the Verilog `text` read.
    fn session(dir: &std::path::Path, text: &str) -> (Registry, Ctx) {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap();
        let hd = sc_io::testdata::sky130_hd();
        let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .map(|p| p.display().to_string())
            .collect();
        cells.sort();
        let lib = dir.join("hd.sclib").display().to_string();
        let p = json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": lib,
        });
        let new_ctx = || {
            let mut ctx = Ctx::new(Db::new());
            for d in sc_libbuild::LibFitKnobs::defs() {
                ctx.env.knobs.insert(d.name, d.default);
            }
            ctx
        };
        run(&reg, "lib.build", &mut new_ctx(), p).unwrap();
        let mut ctx = new_ctx();
        run(
            &reg,
            "lib.load",
            &mut ctx,
            json!({"corner": "tt", "sclib": [lib]}),
        )
        .unwrap();
        let v = dir.join("n.v");
        std::fs::write(&v, text).unwrap();
        run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
        (reg, ctx)
    }

    /// Two flops, three inverters and one NAND2. `qo` has three loads: the NAND2, the last
    /// inverter and the output port. The longest path is `a`, inverter, NAND2, inverter, flop.
    const SMALL: &str = "module top (clk, a, qo, y);
  input clk;
  input a;
  output qo;
  output y;
  wire n1, n2, n3, n4;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n1), .B(qo), .Y(n2));
  sky130_fd_sc_hd__inv_1 i2 (.A(n2), .Y(n3));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(n3), .Q(qo));
  sky130_fd_sc_hd__inv_1 i3 (.A(qo), .Y(n4));
  sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(n4), .Q(y));
endmodule
";

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[test]
    fn netlist_stats_of_a_small_netlist() {
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), SMALL);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!((s.cells, s.flops, s.latches, s.clock_gates), (6, 2, 0, 0));
        // 3 inverters and the NAND2 at 3.7536, 2 flops at 20.0192 (the Liberty areas).
        near(s.area_um2, 3.0 * 3.7536 + 3.7536 + 2.0 * 20.0192);
        let sh = &s.shape;
        // Pins: 2 per inverter, 3 for the NAND2, 3 per flop.
        assert_eq!(sh.instance_pins, 15);
        assert_eq!(sh.ports, 4);
        // clk, a, qo, y, n1, n2, n3, n4.
        assert_eq!(sh.nets, 8);
        assert_eq!(sh.logic_depth, 3);
        assert_eq!(sh.largest_fanout, 3);
        assert_eq!(
            sh.cell_mix,
            CellMix {
                inverters: 3,
                buffers: 0,
                flops: 2,
                other: 1
            }
        );
        near(sh.flop_area_share, 2.0 * 20.0192 / s.area_um2);
    }

    /// Two instances of a module.
    const HIER: &str = "module stage (a, y);
  input a;
  output y;
  wire n;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 g1 (.A(n), .Y(y));
endmodule
module top (a, y);
  input a;
  output y;
  wire n0;
  stage s0 (.a(a), .y(n0));
  stage s1 (.a(n0), .y(y));
endmodule
";

    /// A module that the top instantiates twice counts twice; the depth is that of one module.
    #[test]
    fn instances_of_a_module_count_every_time() {
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), HIER);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!((s.cells, s.flops), (4, 0));
        near(s.area_um2, 4.0 * 3.7536);
        let sh = &s.shape;
        // Each `stage`: 4 pins; the top: 2 per module instance.
        assert_eq!(sh.instance_pins, 2 * 4 + 4);
        // The top has a, y, n0; each `stage` a, y, n.
        assert_eq!(sh.nets, 3 + 2 * 3);
        assert_eq!(sh.ports, 2);
        // The path through `s0` and `s1` is not followed: 2 cells in one module.
        assert_eq!(sh.logic_depth, 2);
        // `n0` drives the input of `s1` only.
        assert_eq!(sh.largest_fanout, 1);
        assert_eq!(sh.cell_mix.inverters, 4);
        assert_eq!(sh.cell_mix.other, 0);
    }

    /// The whole result is the same at 1, 2 and 8 threads, on a design of two modules.
    #[test]
    fn stats_do_not_depend_on_the_thread_count() {
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), HIER);
        let snap = ctx.db.snapshot();
        let (stats, area, share) = sc_kernel::determinism_check(|| {
            let s = design_stats(&snap.design).unwrap();
            let (area, share) = (s.area_um2.to_bits(), s.shape.flop_area_share.to_bits());
            (
                NetlistStats {
                    area_um2: 0.0,
                    shape: NetlistShape {
                        flop_area_share: 0.0,
                        ..s.shape.clone()
                    },
                    ..s
                },
                area,
                share,
            )
        });
        assert_eq!(
            stats,
            NetlistStats {
                cells: 4,
                flops: 0,
                latches: 0,
                clock_gates: 0,
                area_um2: 0.0,
                shape: NetlistShape {
                    instance_pins: 12,
                    ports: 2,
                    nets: 9,
                    logic_depth: 2,
                    largest_fanout: 1,
                    cell_mix: CellMix {
                        inverters: 4,
                        buffers: 0,
                        flops: 0,
                        other: 0
                    },
                    flop_area_share: 0.0,
                },
            }
        );
        assert_eq!(area, (4.0_f64 * 3.7536).to_bits());
        assert_eq!(share, 0.0_f64.to_bits());
    }

    /// A loop of two inverters has no depth, nor has the inverter it feeds; the chain of two
    /// inverters beside it has depth 2 and the count ends.
    #[test]
    fn logic_depth_ends_on_a_combinational_loop() {
        let text = "module top (a, y, z);
  input a;
  output y;
  output z;
  wire n1, n2, n3;
  sky130_fd_sc_hd__inv_1 i1 (.A(n2), .Y(n1));
  sky130_fd_sc_hd__inv_1 i2 (.A(n1), .Y(n2));
  sky130_fd_sc_hd__inv_1 i5 (.A(n1), .Y(z));
  sky130_fd_sc_hd__inv_1 i3 (.A(a), .Y(n3));
  sky130_fd_sc_hd__inv_1 i4 (.A(n3), .Y(y));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 5);
        assert_eq!(s.shape.logic_depth, 2);
        // `n1` is read by `i2` and `i5`.
        assert_eq!(s.shape.largest_fanout, 2);
    }

    /// A net with two combinational drivers is driven by the last one in instance order: `k`
    /// waits for `j2` (after `j1`), so the depth is 3, not the 2 of `i1` then `k`.
    #[test]
    fn a_net_with_two_drivers_takes_the_last() {
        let text = "module top (a, b, y);
  input a;
  input b;
  output y;
  wire n, m;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 j1 (.A(b), .Y(m));
  sky130_fd_sc_hd__inv_1 j2 (.A(m), .Y(n));
  sky130_fd_sc_hd__inv_1 k (.A(n), .Y(y));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 4);
        assert_eq!(s.shape.logic_depth, 3);
        assert_eq!(s.shape.nets, 5);
    }

    /// Without a library there are no cells to count: no statistics, not zeros.
    #[test]
    fn no_library_means_no_statistics() {
        assert_eq!(netlist_stats(&Db::new()), None);
        // The output of a step leaves the object out.
        let out = crate::builtin::DesignUniquified {
            copies: 0,
            netlist: netlist_stats(&Db::new()),
        };
        assert_eq!(serde_json::to_value(&out).unwrap(), json!({"copies": 0}));
    }

    /// The output of the commands carries the statistics.
    #[test]
    fn commands_print_the_statistics() {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut ctx) = session(dir.path(), SMALL);
        let out = run(&reg, "design.uniquify", &mut ctx, json!({})).unwrap();
        assert_eq!(out["copies"], 0);
        assert_eq!(out["netlist"]["cells"], 6);
        assert_eq!(out["netlist"]["flops"], 2);
        assert_eq!(out["netlist"]["instance_pins"], 15);
        assert_eq!(out["netlist"]["logic_depth"], 3);
        assert_eq!(out["netlist"]["cell_mix"]["inverters"], 3);
        let v = dir.path().join("o.v");
        let out = run(
            &reg,
            "io.write_verilog",
            &mut ctx,
            json!({"out": v, "hierarchy": "stored"}),
        )
        .unwrap();
        assert_eq!(out["netlist"]["cells"], 6);
        assert_eq!(
            out["netlist"]["netlist_bytes"],
            std::fs::metadata(&v).unwrap().len()
        );
    }
}
