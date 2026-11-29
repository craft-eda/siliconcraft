//! The statistics of a netlist that every synthesis step prints: the cells, their area and mix,
//! the pins, ports and nets, the logic depth and the largest fanout.
//!
//! [`netlist_stats`] computes them from the design in the database. The work is one task per
//! module, run in parallel and merged in module order, so the result is the same at any thread
//! count. A task sizes its arrays by the nets and cells of its own module (a dense local index),
//! never by the design. The merge walks the module tree once, a serial part of the size of the
//! module count, to give each module the number of times it is instantiated below the top.
//! The cells that no output port, module instance or macro reads, directly or through other such
//! cells, are found by a walk back from those readers over the nets of the module. An output
//! port of a module that is instantiated below the top counts as a reader only when some
//! instance of the module reads the net of that port bit through live logic: the modules are
//! walked top-down by hierarchy level, one level in parallel at a time, each with the live nets
//! of the parents above it. The cost is linear in the pins; the lists of the walk are kept per
//! module until its level (8 bytes a pin, small beside the design).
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

/// The cells and the area of one class of cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct ClassTally {
    /// The cells of the class. A module that is instantiated `n` times counts `n` times.
    pub cells: u64,
    /// Their area, in square microns, counted the same way.
    pub area_um2: f64,
}

/// The cells and the area of every class of cell that the statistics tell apart, by the same
/// classification as [`CellMix`]: Liberty function and group, never the name. Every class is
/// always present, with 0 when it has no cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct CellClasses {
    /// The cells that compute the complement of their one input.
    pub inverter: ClassTally,
    /// The cells that copy their one input.
    pub buffer: ClassTally,
    /// The edge-triggered flops.
    pub flop: ClassTally,
    /// The latches.
    pub latch: ClassTally,
    /// The clock gates.
    pub clock_gate: ClassTally,
    /// The combinational cells that are neither an inverter nor a buffer, ties included.
    pub logic: ClassTally,
    /// The cells with no logic to follow: macros, fillers and taps.
    pub other: ClassTally,
}

impl CellClasses {
    fn slot(&mut self, k: Kind) -> &mut ClassTally {
        match k {
            Kind::Inverter => &mut self.inverter,
            Kind::Buffer => &mut self.buffer,
            Kind::Flop => &mut self.flop,
            Kind::Latch => &mut self.latch,
            Kind::ClockGate => &mut self.clock_gate,
            Kind::Logic => &mut self.logic,
            Kind::Other => &mut self.other,
        }
    }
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
    /// The same depth with the inverters and buffers counted as no level: the largest number
    /// of cells that are neither an inverter nor a buffer on a path between ports and registers
    /// inside one module (the largest over the modules). The cells left out are those of
    /// `cell_mix.inverters` and `cell_mix.buffers`.
    pub logic_depth_no_repeaters: u32,
    /// The most loads on one net (input pins of cells and instances, and output ports), the
    /// largest over the modules.
    pub largest_fanout: u32,
    /// The cells by what they do.
    pub cell_mix: CellMix,
    /// The cells and the area of each class of cells.
    pub classes: CellClasses,
    /// The cells that nothing reads: no output port, no input of a module instance and no
    /// macro reads them, directly or through other cells of this kind (a cell whose outputs
    /// are all unread, and so the cells that only feed it). An output port of a module below
    /// the top counts as a reader when a live net of some instance of the module reads it, down
    /// the whole hierarchy. A flop counts like any other cell; a cell with no output pin or with
    /// no logic to follow is kept. A module that is instantiated `n` times counts `n` times, and
    /// a cell is dead only when no instance reads it.
    pub dead_cells: u64,
    /// The area of the cells of `dead_cells`, in square microns.
    pub dead_area_um2: f64,
    /// The area of the flops divided by the area of all cells, 0 for a design without area.
    pub flop_area_share: f64,
    /// The flops in arrays: flops of one module whose names are the same once the indices
    /// (`[3]`, `_3_`) and the `_reg` suffix are taken off, in groups of [`FLOP_ARRAY_MIN`] or
    /// more. A module that is instantiated `n` times counts `n` times.
    pub flop_array_cells: u64,
    /// The area of the flops of `flop_array_cells` divided by the area of all cells, 0 for a
    /// design without area.
    pub flop_array_area_share: f64,
    /// The memories of the census of read trees: groups of flops of one module whose names
    /// end in a row index and a bit index (`mem_reg[3][5]`), at least [`CENSUS_MIN_FLOPS`]
    /// flops. A module that is instantiated `n` times counts `n` times.
    pub array_memories: u64,
    /// The most distinct row groupings of any memory. The grouping of a bit is the set of the
    /// row sets that the first-level cells of its read tree combine (cells that read the flops
    /// of two rows or more of that bit directly). One grouping for every bit is 1.
    pub array_groupings_max: u64,
    /// The fewest row sets that every bit of a memory has in its grouping (the least over the
    /// memories; 0 with no memory). The row pairs the bits share.
    pub array_shared_pairs_min: u64,
    /// The nets with more than [`HIGH_FANOUT`] loads, counted as `largest_fanout` counts loads.
    pub high_fanout_nets: u64,
    /// `high_fanout_nets` over `nets`, 0 for a design without nets.
    pub high_fanout_net_share: f64,
}

/// The least number of flops with one name once the indices are taken off for them to be an
/// array (a memory, a register file, a cache line store).
pub const FLOP_ARRAY_MIN: u64 = 64;

/// A net with more loads than this is a high-fanout net.
pub const HIGH_FANOUT: u32 = 32;

/// The least number of flops of a name group to be a memory of the census of read trees.
pub const CENSUS_MIN_FLOPS: usize = 4;

/// The row and bit index of a flop name: the last two numbers in brackets (`mem_reg[3][5]`)
/// or, without brackets, the last two `_<n>_` groups of a flattened name (`mem_3__5_`).
#[must_use]
pub fn row_bit(name: &str) -> Option<(u32, u32)> {
    let mut nums: Vec<u32> = Vec::new();
    let mut rest = name;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else { break };
        if let Ok(n) = after[..close].parse::<u32>() {
            nums.push(n);
        }
        rest = &after[close + 1..];
    }
    if nums.len() < 2 {
        nums.clear();
        let t = name.trim_end_matches('_');
        for part in t.rsplit('_').filter(|p| !p.is_empty()).take(2) {
            nums.push(part.parse::<u32>().ok()?);
        }
        nums.reverse();
    }
    match nums.as_slice() {
        [.., r, b] => Some((*r, *b)),
        _ => None,
    }
}

/// One memory of the census: the distinct groupings and the row sets every bit shares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryCensus {
    /// The distinct groupings over the bits.
    pub groupings: u64,
    /// The row sets that are in the grouping of every bit.
    pub shared: u64,
}

/// The census of the read trees. `flops` are `(group, row, bit, output net)`; `cells` are the
/// input nets of each combinational cell. A first-level cell reads the output nets of the flops
/// of two rows or more of one bit of one group; the grouping of a bit is the sorted list of
/// those row sets. Memories come in group order.
#[must_use]
pub fn read_tree_census(
    flops: &[(u32, u32, u32, usize)],
    cells: &[&[u32]],
) -> Vec<(u32, MemoryCensus)> {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    let mut by_net: HashMap<usize, (u32, u32, u32)> = HashMap::new();
    let mut bits: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for &(g, r, b, q) in flops {
        by_net.insert(q, (g, r, b));
        bits.entry(g).or_default().insert(b);
    }
    // (group, bit) to the row sets of its first-level cells.
    let mut sets: BTreeMap<(u32, u32), BTreeSet<Vec<u32>>> = BTreeMap::new();
    for ins in cells {
        let mut hit: Vec<(u32, u32, u32)> = ins
            .iter()
            .filter_map(|&n| by_net.get(&(n as usize)).copied())
            .collect();
        hit.sort_unstable();
        hit.dedup();
        let Some(&(g, _, b)) = hit.first() else {
            continue;
        };
        if hit.iter().any(|h| h.0 != g || h.2 != b) {
            continue;
        }
        let rows: Vec<u32> = hit.iter().map(|h| h.1).collect();
        if rows.len() >= 2 {
            sets.entry((g, b)).or_default().insert(rows);
        }
    }
    let mut out = Vec::new();
    for (g, bs) in &bits {
        let per: Vec<BTreeSet<Vec<u32>>> = bs
            .iter()
            .map(|b| sets.get(&(*g, *b)).cloned().unwrap_or_default())
            .collect();
        let distinct: BTreeSet<&BTreeSet<Vec<u32>>> = per.iter().collect();
        let mut shared = per.first().cloned().unwrap_or_default();
        for p in &per {
            shared.retain(|x| p.contains(x));
        }
        out.push((
            *g,
            MemoryCensus {
                groupings: distinct.len() as u64,
                shared: shared.len() as u64,
            },
        ));
    }
    out
}

/// The name of a flop without its indices and its `_reg` suffix: the group an array of flops
/// shares. The bracketed indices (`a[3][4]`), the trailing indices of a flattened name (`a_3_`,
/// `a_3__4_`) and the suffix `_reg` are taken off.
#[must_use]
pub fn array_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut depth = 0_u32;
    for c in name.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    // Trailing `_<digits>_` and `_<digits>` groups, then the suffix, then groups again.
    loop {
        let t = out.trim_end_matches('_');
        let digits = t.trim_end_matches(|c: char| c.is_ascii_digit());
        let before = out.len();
        if digits.len() < t.len() && digits.ends_with('_') {
            out.truncate(digits.len() - 1);
        } else if t.len() < out.len() {
            out.truncate(t.len());
        }
        if let Some(stem) = out.strip_suffix("_reg") {
            out.truncate(stem.len());
        }
        if out.len() == before {
            break;
        }
    }
    out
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
    /// The cells and instances with their nets, for the walk back from the readers.
    all: AllCells,
    /// The nets that are read whatever the parents do: inout ports.
    fixed_root: Vec<bool>,
    /// The output ports as `(name, bit, local net)`.
    out_ports: Vec<(u32, i32, usize)>,
    /// The output pins of instances as `(callee module row, port name, bit, local net)`.
    driven: Vec<(u32, u32, i32, usize)>,
    classes: CellClasses,
    dead: u64,
    dead_area: f64,
    depth_logic: u32,
    cells: u64,
    flops: u64,
    latches: u64,
    clock_gates: u64,
    inverters: u64,
    buffers: u64,
    area: f64,
    flop_area: f64,
    /// The memories of the census of read trees, one per name group.
    census: Vec<MemoryCensus>,
    /// The flops of arrays and their area.
    array_cells: u64,
    array_area: f64,
    /// The nets with more than [`HIGH_FANOUT`] loads.
    high_nets: u64,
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
#[allow(
    clippy::too_many_lines,
    reason = "one merge of the per-module counts into the totals"
)]
pub fn design_stats(d: &Design) -> Option<NetlistStats> {
    // Without a library there are no cells to classify: no statistics, not zeros.
    let libs = d.libs.as_deref()?;
    let modules = d.modules.len() as usize;
    let cells: Vec<Cell> = sc_kernel::map_range(libs.cell_count() as usize, |i| {
        classify(libs.master(LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX))))
    });
    let by = Grouped::new(d);
    let mut per: Vec<ModuleStats> =
        sc_kernel::map_range(modules, |m| module_stats(d, &cells, &by, m));
    let mult = multiplicities(d, &per);
    walk_dead(d, &mult, &mut per);
    let mut out = NetlistStats::default();
    let mut flop_area = 0.0_f64;
    let mut array_area = 0.0_f64;
    let mut census_min: Option<u64> = None;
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
        sh.dead_cells = sh.dead_cells.saturating_add(s.dead.saturating_mul(n));
        sh.logic_depth_no_repeaters = sh.logic_depth_no_repeaters.max(s.depth_logic);
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        {
            sh.dead_area_um2 += s.dead_area * n as f64;
        }
        for (k, t) in [
            (Kind::Inverter, s.classes.inverter),
            (Kind::Buffer, s.classes.buffer),
            (Kind::Flop, s.classes.flop),
            (Kind::Latch, s.classes.latch),
            (Kind::ClockGate, s.classes.clock_gate),
            (Kind::Logic, s.classes.logic),
            (Kind::Other, s.classes.other),
        ] {
            let slot = sh.classes.slot(k);
            slot.cells = slot.cells.saturating_add(t.cells.saturating_mul(n));
            #[allow(clippy::cast_precision_loss, reason = "an instance count")]
            {
                slot.area_um2 += t.area_um2 * n as f64;
            }
        }
        sh.instance_pins = sh.instance_pins.saturating_add(s.pins.saturating_mul(n));
        sh.nets = sh.nets.saturating_add(s.nets.saturating_mul(n));
        sh.logic_depth = sh.logic_depth.max(s.depth);
        sh.largest_fanout = sh.largest_fanout.max(s.fanout);
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        let times = n as f64;
        out.area_um2 += s.area * times;
        flop_area += s.flop_area * times;
        array_area += s.array_area * times;
        for c in &s.census {
            let sh = &mut out.shape;
            sh.array_memories = sh.array_memories.saturating_add(n);
            sh.array_groupings_max = sh.array_groupings_max.max(c.groupings);
            census_min = Some(census_min.map_or(c.shared, |m: u64| m.min(c.shared)));
        }
        out.shape.flop_array_cells = out
            .shape
            .flop_array_cells
            .saturating_add(s.array_cells.saturating_mul(n));
        out.shape.high_fanout_nets = out
            .shape
            .high_fanout_nets
            .saturating_add(s.high_nets.saturating_mul(n));
    }
    out.shape.array_shared_pairs_min = census_min.unwrap_or(0);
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
    out.shape.flop_array_area_share = if out.area_um2 > 0.0 {
        array_area / out.area_um2
    } else {
        0.0
    };
    #[allow(clippy::cast_precision_loss, reason = "counts for a share")]
    {
        out.shape.high_fanout_net_share = if out.shape.nets > 0 {
            out.shape.high_fanout_nets as f64 / out.shape.nets as f64
        } else {
            0.0
        };
    }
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
    // The kind of each combinational cell, in the order of the lists above.
    let mut comb_kinds: Vec<Kind> = Vec::new();
    // Every cell, with the nets it reads and writes, for the walk back from the readers.
    let mut all = AllCells::default();
    // The output ports and the nets that are read whatever the parents do.
    let mut fixed_root = vec![false; nets.len()];
    let mut out_ports: Vec<(u32, i32, usize)> = Vec::new();
    for &port in by.ports.row(module) {
        let Some(slot) = nets.binary_search(d.ports.net.get(port)).ok() else {
            continue;
        };
        match *d.ports.dir.get(port) {
            PortDir::Output => {
                out_ports.push((d.ports.name.get(port).raw(), *d.ports.bit.get(port), slot));
            }
            PortDir::Inout => fixed_root[slot] = true,
            PortDir::Input => {}
        }
    }
    // The pins of instances that drive a net: `(callee, name, bit, local net)`.
    let mut driven: Vec<(u32, u32, i32, usize)> = Vec::new();
    // The group key and the area of each flop, for the arrays.
    let mut flop_names: Vec<(String, f64)> = Vec::new();
    // The flops with a row and bit index, for the census of read trees: key, row, bit, Q net.
    let mut census_flops: Vec<(String, u32, u32, usize)> = Vec::new();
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
                    // Every connected pin that is not an output reads its net, an unknown
                    // direction too: no cell is called dead by a guess.
                    let net_ix = u32::try_from(slot).unwrap_or(NONE);
                    if matches!(dir, Some(PortDir::Output)) {
                        all.outs.push(net_ix);
                        driven.push((
                            callee.raw(),
                            d.pins.port.get(pin.raw()).raw(),
                            *d.pins.bit.get(pin.raw()),
                            slot,
                        ));
                    } else {
                        all.ins.push(net_ix);
                    }
                }
                // An instance of a module with no output port is kept: there is nothing to follow.
                let kept = !by
                    .port_dirs
                    .get(callee.index())
                    .is_some_and(|v| v.iter().any(|&(_, _, dir)| matches!(dir, PortDir::Output)));
                all.close(kept, 0.0, false);
            }
            MasterRef::LibCell(lib_cell) => {
                let Some(cell) = cells.get(lib_cell.index()) else {
                    // A cell the library lacks: its pins read their nets, and it is kept.
                    for pin in pins {
                        if let Some(slot) = d.pins.net.get(pin.raw()).and_then(local) {
                            all.ins.push(u32::try_from(slot).unwrap_or(NONE));
                        }
                    }
                    all.close(true, 0.0, false);
                    continue;
                };
                st.cells += 1;
                st.area += cell.area;
                {
                    let t = st.classes.slot(cell.kind);
                    t.cells += 1;
                    t.area_um2 += cell.area;
                }
                match cell.kind {
                    Kind::Inverter => st.inverters += 1,
                    Kind::Buffer => st.buffers += 1,
                    Kind::Flop => {
                        st.flops += 1;
                        st.flop_area += cell.area;
                        flop_names.push((array_key(d.name(*d.insts.name.get(i))), cell.area));
                    }
                    Kind::Latch => st.latches += 1,
                    Kind::ClockGate => st.clock_gates += 1,
                    Kind::Logic | Kind::Other => {}
                }
                let comb = matches!(cell.kind, Kind::Inverter | Kind::Buffer | Kind::Logic);
                let mut q_slot = None;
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
                            all.ins.push(net_ix);
                            if comb {
                                in_nets.push(net_ix);
                            }
                        }
                        Role::Out => {
                            if cell.kind == Kind::Flop && q_slot.is_none() {
                                q_slot = Some(slot);
                            }
                            all.outs.push(net_ix);
                            if comb {
                                out_nets.push(net_ix);
                            }
                        }
                        // A pin that is not an output reads its net (analog, inout, power).
                        Role::None => all.ins.push(net_ix),
                    }
                }
                if let (Kind::Flop, Some(q)) = (cell.kind, q_slot) {
                    let name = d.name(*d.insts.name.get(i));
                    if let Some((r, b)) = row_bit(name) {
                        census_flops.push((array_key(name), r, b, q));
                    }
                }
                // A cell with no output pin or with no logic to follow is kept.
                let has_out = cell.pins.iter().any(|&(_, role)| role == Role::Out);
                all.close(cell.kind == Kind::Other || !has_out, cell.area, true);
                if comb {
                    in_start.push(u32::try_from(in_nets.len()).unwrap_or(NONE));
                    out_start.push(u32::try_from(out_nets.len()).unwrap_or(NONE));
                    comb_kinds.push(cell.kind);
                }
            }
        }
    }
    st.fanout = loads.iter().copied().max().unwrap_or(0);
    st.high_nets = loads.iter().filter(|&&l| l > HIGH_FANOUT).count() as u64;
    // The groups in key order, so the sum of the areas does not depend on the order of the
    // instances.
    flop_names.sort_by(|a, b| a.0.cmp(&b.0));
    for group in flop_names.chunk_by(|a, b| a.0 == b.0) {
        if group.len() as u64 >= FLOP_ARRAY_MIN {
            st.array_cells += group.len() as u64;
            st.array_area += group.iter().map(|g| g.1).sum::<f64>();
        }
    }
    {
        census_flops.sort();
        let mut groups: Vec<(u32, u32, u32, usize)> = Vec::new();
        let mut kept = 0;
        for grp in census_flops.chunk_by(|a, b| a.0 == b.0) {
            if grp.len() >= CENSUS_MIN_FLOPS {
                let g = u32::try_from(kept).unwrap_or(u32::MAX);
                kept += 1;
                groups.extend(grp.iter().map(|f| (g, f.1, f.2, f.3)));
            }
        }
        let cells: Vec<&[u32]> = in_start
            .windows(2)
            .map(|w| &in_nets[w[0] as usize..w[1] as usize])
            .collect();
        st.census = read_tree_census(&groups, &cells)
            .into_iter()
            .map(|(_, c)| c)
            .collect();
    }
    let weight: Vec<u32> = comb_kinds
        .iter()
        .map(|k| u32::from(*k == Kind::Logic))
        .collect();
    (st.depth, st.depth_logic) = depth(
        nets.len(),
        &in_start,
        &in_nets,
        &out_start,
        &out_nets,
        &weight,
    );
    st.all = all;
    st.fixed_root = fixed_root;
    st.out_ports = out_ports;
    st.driven = driven;
    children.sort_unstable();
    for (child, times) in children {
        match st.children.last_mut() {
            Some((last, count)) if *last == child => *count += times,
            _ => st.children.push((child, times)),
        }
    }
    st
}

/// The cells of a module with the local nets each reads and writes, in instance order, for the
/// walk back from the readers.
struct AllCells {
    ins: Vec<u32>,
    outs: Vec<u32>,
    in_start: Vec<u32>,
    out_start: Vec<u32>,
    /// Per cell: kept whatever reads it (a macro, a filler, a tap, a cell with no output).
    kept: Vec<bool>,
    area: Vec<f64>,
    /// Per cell: a library cell, counted when dead (an instance of a module is not).
    lib: Vec<bool>,
}

impl Default for AllCells {
    fn default() -> Self {
        Self {
            ins: Vec::new(),
            outs: Vec::new(),
            in_start: vec![0],
            out_start: vec![0],
            kept: Vec::new(),
            area: Vec::new(),
            lib: Vec::new(),
        }
    }
}

impl AllCells {
    /// Ends the cell whose nets were just pushed.
    fn close(&mut self, kept: bool, area: f64, lib: bool) {
        self.in_start
            .push(u32::try_from(self.ins.len()).unwrap_or(NONE));
        self.out_start
            .push(u32::try_from(self.outs.len()).unwrap_or(NONE));
        self.kept.push(kept);
        self.area.push(area);
        self.lib.push(lib);
    }

    /// The library cells that nothing reads, their area and the live nets. A net is live when
    /// `net_live` says a reader outside the cells reads it or a live cell or instance reads it;
    /// a cell is live when it drives a live net or is kept. One walk back over the nets, linear
    /// in the pins of the module.
    fn dead(&self, nets: usize, mut net_live: Vec<bool>) -> (u64, f64, Vec<bool>) {
        let n = self.kept.len();
        let range = |start: &[u32], c: usize| start[c] as usize..start[c + 1] as usize;
        // The cells that drive each net, by counting sort.
        let mut first = vec![0_u32; nets + 1];
        for &net in &self.outs {
            first[net as usize + 1] += 1;
        }
        for i in 0..nets {
            first[i + 1] += first[i];
        }
        let mut cursor = first.clone();
        let mut drivers = vec![0_u32; self.outs.len()];
        for c in 0..n {
            for &net in &self.outs[range(&self.out_start, c)] {
                drivers[cursor[net as usize] as usize] = u32::try_from(c).unwrap_or(NONE);
                cursor[net as usize] += 1;
            }
        }
        let mut cell_live = vec![false; n];
        let mut stack: Vec<u32> = (0..nets)
            .filter(|&i| net_live[i])
            .map(|i| u32::try_from(i).unwrap_or(NONE))
            .collect();
        // Makes a cell live and the nets it reads.
        let mark =
            |c: usize, cell_live: &mut [bool], net_live: &mut [bool], stack: &mut Vec<u32>| {
                if cell_live[c] {
                    return;
                }
                cell_live[c] = true;
                for &net in &self.ins[range(&self.in_start, c)] {
                    if !net_live[net as usize] {
                        net_live[net as usize] = true;
                        stack.push(net);
                    }
                }
            };
        for c in 0..n {
            if self.kept[c] {
                mark(c, &mut cell_live, &mut net_live, &mut stack);
            }
        }
        while let Some(net) = stack.pop() {
            let net = net as usize;
            for &c in &drivers[first[net] as usize..first[net + 1] as usize] {
                mark(c as usize, &mut cell_live, &mut net_live, &mut stack);
            }
        }
        let mut dead = 0_u64;
        let mut area = 0.0_f64;
        for (c, &live) in cell_live.iter().enumerate() {
            if !live && self.lib[c] {
                dead += 1;
                area += self.area[c];
            }
        }
        (dead, area, net_live)
    }
}

/// The most combinational cells on a path inside a module, and the most of weight 1 (a cell of
/// weight 0 adds no level). Cell `c` reads `in_nets` between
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
    weight: &[u32],
) -> (u32, u32) {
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
    let mut weighted = vec![0_u32; n];
    let mut queue: Vec<u32> = (0..n)
        .filter(|&c| pending[c] == 0)
        .map(|c| u32::try_from(c).unwrap_or(NONE))
        .collect();
    let mut at = 0;
    let mut deepest = 0;
    let mut deepest_weighted = 0;
    while at < queue.len() {
        let c = queue[at] as usize;
        at += 1;
        depth[c] += 1;
        weighted[c] += weight[c];
        deepest = deepest.max(depth[c]);
        deepest_weighted = deepest_weighted.max(weighted[c]);
        for &net in &out_nets[range(out_start, c)] {
            if driver[net as usize] as usize != c {
                continue;
            }
            for &r in &readers[first[net as usize] as usize..first[net as usize + 1] as usize] {
                let r = r as usize;
                depth[r] = depth[r].max(depth[c]);
                weighted[r] = weighted[r].max(weighted[c]);
                pending[r] -= 1;
                if pending[r] == 0 {
                    queue.push(u32::try_from(r).unwrap_or(NONE));
                }
            }
        }
    }
    (deepest, deepest_weighted)
}

/// The dead cells of every module, exact over the hierarchy: the modules are walked top-down by
/// level (a level is the longest chain of instances from the top), one level in parallel at a
/// time. An output port of a module below the top is a reader when a live net of some parent
/// instance reads it, so the cone of an output that only dead logic reads is dead down the
/// tree. A callee is dead in the union over its instances (a cell is dead only when no
/// instance reads it). The serial part is the merge of the live instance output pins after each
/// level, the instance pins of the design with a live net. A design without a top has every
/// output port read.
fn walk_dead(d: &Design, mult: &[u64], per: &mut [ModuleStats]) {
    let n = per.len();
    let levels: Vec<Vec<usize>> = match d.top {
        None => vec![(0..n).filter(|&m| mult[m] > 0).collect()],
        Some(top) => {
            let mut level = vec![0_usize; n];
            let mut parents = vec![0_u32; n];
            let mut seen = vec![false; n];
            let mut stack = vec![top.index()];
            seen[top.index()] = true;
            while let Some(m) = stack.pop() {
                for &(c, _) in &per[m].children {
                    let c = c as usize;
                    if c >= n {
                        continue;
                    }
                    parents[c] += 1;
                    if !seen[c] {
                        seen[c] = true;
                        stack.push(c);
                    }
                }
            }
            let mut ready = vec![top.index()];
            while let Some(m) = ready.pop() {
                for &(c, _) in &per[m].children {
                    let c = c as usize;
                    if c >= n {
                        continue;
                    }
                    level[c] = level[c].max(level[m] + 1);
                    parents[c] -= 1;
                    if parents[c] == 0 {
                        ready.push(c);
                    }
                }
            }
            let deepest = (0..n)
                .filter(|&m| seen[m])
                .map(|m| level[m])
                .max()
                .unwrap_or(0);
            let mut by_level = vec![Vec::new(); deepest + 1];
            for m in (0..n).filter(|&m| seen[m]) {
                by_level[level[m]].push(m);
            }
            by_level
        }
    };
    let all_read = d.top.is_none();
    // Per module: the output port bits that a live net of a parent reads, as `(name, bit)`.
    let mut read: Vec<Vec<(u32, i32)>> = vec![Vec::new(); n];
    for level in &levels {
        for &m in level {
            read[m].sort_unstable();
            read[m].dedup();
        }
        let done = sc_kernel::map_range(level.len(), |k| {
            let m = level[k];
            let s = &per[m];
            let mut live = s.fixed_root.clone();
            for &(name, bit, slot) in &s.out_ports {
                if all_read
                    || d.top.is_some_and(|t| t.index() == m)
                    || read[m].binary_search(&(name, bit)).is_ok()
                {
                    live[slot] = true;
                }
            }
            let (dead, area, live) = s.all.dead(s.fixed_root.len(), live);
            let reads: Vec<(u32, u32, i32)> = s
                .driven
                .iter()
                .filter(|&&(.., slot)| live[slot])
                .map(|&(c, name, bit, _)| (c, name, bit))
                .collect();
            (dead, area, reads)
        });
        for (&m, (dead, area, reads)) in level.iter().zip(done) {
            per[m].dead = dead;
            per[m].dead_area = area;
            per[m].all = AllCells::default();
            per[m].driven = Vec::new();
            for (c, name, bit) in reads {
                if let Some(v) = read.get_mut(c as usize) {
                    v.push((name, bit));
                }
            }
        }
    }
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

    use std::fmt::Write as _;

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
        let hd = sc_testdata::sky130_hd();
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
        // Without the inverters the same path is the NAND2 alone.
        assert_eq!(sh.logic_depth_no_repeaters, 1);
        assert_eq!(sh.largest_fanout, 3);
        // Every cell is read: the flop `f2` drives the output port `y`.
        assert_eq!(
            (sh.dead_cells, sh.dead_area_um2.to_bits()),
            (0, 0.0_f64.to_bits())
        );
        let c = &sh.classes;
        assert_eq!((c.inverter.cells, c.logic.cells, c.flop.cells), (3, 1, 2));
        assert_eq!(
            (
                c.buffer.cells,
                c.latch.cells,
                c.clock_gate.cells,
                c.other.cells
            ),
            (0, 0, 0, 0)
        );
        near(c.inverter.area_um2, 3.0 * 3.7536);
        near(c.logic.area_um2, 3.7536);
        near(c.flop.area_um2, 2.0 * 20.0192);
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

    #[test]
    fn array_keys_take_off_the_indices_and_the_suffix() {
        for (name, want) in [
            ("mem_reg[3]", "mem"),
            ("ic.data_q_reg[3][17]", "ic.data_q"),
            ("data_q_reg_3_", "data_q"),
            ("data_q_reg_3__17_", "data_q"),
            ("count_q[5]", "count_q"),
            ("plain", "plain"),
            ("a_1", "a"),
            ("bus_reg", "bus"),
        ] {
            assert_eq!(array_key(name), want, "{name}");
        }
    }

    /// 70 flops of one array, 5 of another, and two nets with more than 32 loads.
    #[test]
    fn flop_arrays_and_high_fanout_nets_are_counted() {
        let mut v =
            String::from("module top (clk, d, y);\n  input clk;\n  input d;\n  output y;\n");
        for i in 0..74 {
            let _ = writeln!(v, "  wire q{i};");
        }
        for i in 0..70 {
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__dfxtp_1 \\mem_reg[{i}]  (.CLK(clk), .D(d), .Q(q{i}));"
            );
        }
        for i in 0..4 {
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__dfxtp_1 \\small_reg[{i}]  (.CLK(clk), .D(d), .Q(q{}));",
                70 + i
            );
        }
        v.push_str(
            "  sky130_fd_sc_hd__dfxtp_1 \\small_reg[4]  (.CLK(clk), .D(d), .Q(y));\nendmodule\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), &v);
        let s = netlist_stats(&ctx.db).unwrap();
        let sh = &s.shape;
        assert_eq!(s.flops, 75);
        // Only the group of 70 reaches 64.
        assert_eq!(sh.flop_array_cells, 70);
        near(sh.flop_array_area_share, 70.0 / 75.0);
        // `clk` and `d` have 75 loads; every other net has at most one.
        assert_eq!(sh.high_fanout_nets, 2);
        assert_eq!(sh.nets, 3 + 74);
        near(sh.high_fanout_net_share, 2.0 / 77.0);
        // The same at one and eight threads.
        let one = sc_kernel::run_at(1, || netlist_stats(&ctx.db)).unwrap();
        let eight = sc_kernel::run_at(8, || netlist_stats(&ctx.db)).unwrap();
        assert_eq!(one, eight);
    }

    /// Eight flops as 4 rows by 2 bits and one a22oi-like first level per pair of rows and bit.
    fn memory(pairs: [[(u32, u32); 2]; 2]) -> String {
        let mut v = String::from(
            "module top (clk, d, y0, y1);\n  input clk;\n  input d;\n  output y0;\n  output y1;\n",
        );
        for r in 0..4 {
            for b in 0..2 {
                let _ = writeln!(v, "  wire q{r}_{b};");
                let _ = writeln!(
                    v,
                    "  sky130_fd_sc_hd__dfxtp_1 \\mem_reg[{r}][{b}]  (.CLK(clk), .D(d), .Q(q{r}_{b}));"
                );
            }
        }
        for (b, ps) in pairs.iter().enumerate() {
            for (k, (x, y)) in ps.iter().enumerate() {
                let _ = writeln!(v, "  wire h{b}_{k};");
                let _ = writeln!(
                    v,
                    "  sky130_fd_sc_hd__nand2_1 g{b}_{k} (.A(q{x}_{b}), .B(q{y}_{b}), .Y(h{b}_{k}));"
                );
            }
            let _ = writeln!(
                v,
                "  sky130_fd_sc_hd__nand2_1 t{b} (.A(h{b}_0), .B(h{b}_1), .Y(y{b}));"
            );
        }
        v.push_str("endmodule\n");
        v
    }

    #[test]
    fn the_census_counts_row_groupings_and_shared_pairs() {
        let dir = tempfile::tempdir().unwrap();
        // Bit 0 pairs (0,1) (2,3); bit 1 pairs (0,2) (1,3): two groupings, none shared.
        let (_, ctx) = session(dir.path(), &memory([[(0, 1), (2, 3)], [(0, 2), (1, 3)]]));
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.shape.array_memories, 1);
        assert_eq!(s.shape.array_groupings_max, 2);
        assert_eq!(s.shape.array_shared_pairs_min, 0);
        // The same pairs for both bits: one grouping, both pairs shared.
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), &memory([[(0, 1), (2, 3)], [(0, 1), (2, 3)]]));
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.shape.array_groupings_max, 1);
        assert_eq!(s.shape.array_shared_pairs_min, 2);
    }

    #[test]
    fn row_and_bit_come_from_the_last_two_indices() {
        assert_eq!(row_bit("mem_reg[3][5]"), Some((3, 5)));
        assert_eq!(row_bit("u[2]/mem_reg[3][5]"), Some((3, 5)));
        assert_eq!(row_bit("mem_3__5_"), Some((3, 5)));
        assert_eq!(row_bit("small_reg[4]"), None);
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
                        classes: CellClasses {
                            inverter: ClassTally {
                                area_um2: 0.0,
                                ..s.shape.classes.inverter
                            },
                            ..s.shape.classes
                        },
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
                    logic_depth_no_repeaters: 0,
                    largest_fanout: 1,
                    cell_mix: CellMix {
                        inverters: 4,
                        buffers: 0,
                        flops: 0,
                        other: 0
                    },
                    classes: CellClasses {
                        inverter: ClassTally {
                            cells: 4,
                            area_um2: 0.0
                        },
                        ..CellClasses::default()
                    },
                    dead_cells: 0,
                    dead_area_um2: 0.0,
                    flop_area_share: 0.0,
                    flop_array_cells: 0,
                    flop_array_area_share: 0.0,
                    array_memories: 0,
                    array_groupings_max: 0,
                    array_shared_pairs_min: 0,
                    high_fanout_nets: 0,
                    high_fanout_net_share: 0.0,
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

    /// The path `a`, `i1`, `g0`, `b1`, `g1`, `y` has two inverter or buffer levels and two logic
    /// levels. `i2`, `g2` and `f2` are dead: `f2` drives nothing, `g2` and `i2` only feed it,
    /// while `i1` and the flop `f1` are read through `g1` and `g0`.
    const DEAD: &str = "module top (clk, a, y);
  input clk;
  input a;
  output y;
  wire n0, n1, n2, n3, n4, n5, q;
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(n1));
  sky130_fd_sc_hd__nand2_1 g0 (.A(n1), .B(q), .Y(n0));
  sky130_fd_sc_hd__buf_1 b1 (.A(n0), .X(n2));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n2), .B(n1), .Y(y));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(n1), .Q(q));
  sky130_fd_sc_hd__inv_1 i2 (.A(a), .Y(n3));
  sky130_fd_sc_hd__nand2_1 g2 (.A(n3), .B(n1), .Y(n4));
  sky130_fd_sc_hd__dfxtp_1 f2 (.CLK(clk), .D(n4), .Q(n5));
endmodule
";

    /// Cells that nothing reads are found through the cells that only feed them, and the depth
    /// without inverters and buffers counts the logic cells only.
    #[test]
    fn dead_cells_and_the_depth_without_repeaters() {
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), DEAD);
        let s = netlist_stats(&ctx.db).unwrap();
        let sh = &s.shape;
        assert_eq!(s.cells, 8);
        assert_eq!(sh.dead_cells, 3);
        near(sh.dead_area_um2, 3.7536 + 3.7536 + 20.0192);
        // The longest path: inverter, NAND2, buffer, NAND2.
        assert_eq!(sh.logic_depth, 4);
        assert_eq!(sh.logic_depth_no_repeaters, 2);
        let c = &sh.classes;
        assert_eq!(
            (
                c.inverter.cells,
                c.buffer.cells,
                c.logic.cells,
                c.flop.cells
            ),
            (2, 1, 3, 2)
        );
        near(
            c.inverter.area_um2 + c.buffer.area_um2 + c.logic.area_um2 + c.flop.area_um2,
            s.area_um2,
        );
    }

    /// A module that is instantiated twice counts its dead cells twice, and a cell that a
    /// module instance reads is not dead.
    #[test]
    fn dead_cells_count_every_instance_and_instance_pins_read() {
        let text = "module stage (a, y);
  input a;
  output y;
  wire n, m;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(n));
  sky130_fd_sc_hd__inv_1 g2 (.A(n), .Y(m));
endmodule
module top (a, y, z);
  input a;
  output y;
  output z;
  wire n0, n1, n2;
  sky130_fd_sc_hd__inv_1 t0 (.A(a), .Y(n0));
  stage s0 (.a(n0), .y(y));
  stage s1 (.a(n0), .y(z));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        // `g1` and `g2` are dead in each of the two instances; `t0` is read by the instances.
        assert_eq!(s.cells, 1 + 2 * 3);
        assert_eq!(s.shape.dead_cells, 4);
        near(s.shape.dead_area_um2, 4.0 * 3.7536);
    }

    /// The cell that drives an output port bit that no instance of the module reads is dead, in
    /// each instance; it is not dead when one instance reads the bit.
    #[test]
    fn a_cell_on_an_output_port_that_no_instance_reads_is_dead() {
        let stage = "module stage (a, y, z);
  input a;
  output y;
  output z;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(z));
endmodule
";
        let unread = format!(
            "{stage}module top (a, y);
  input a;
  output y;
  wire n0, u0, u1;
  stage s0 (.a(a), .y(n0), .z(u0));
  stage s1 (.a(n0), .y(y), .z(u1));
endmodule
"
        );
        let read = format!(
            "{stage}module top (a, y, w);
  input a;
  output y;
  output w;
  wire n0, u0;
  stage s0 (.a(a), .y(n0), .z(u0));
  stage s1 (.a(n0), .y(y), .z(w));
endmodule
"
        );
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), &unread);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 4);
        // `g1` of both instances drives `z`, which neither instance reads.
        assert_eq!(s.shape.dead_cells, 2);
        near(s.shape.dead_area_um2, 2.0 * 3.7536);
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), &read);
        let s = netlist_stats(&ctx.db).unwrap();
        // `s1` reads `z` through the top output `w`, so the module keeps `g1`.
        assert_eq!(s.shape.dead_cells, 0);
    }

    /// A parent cell that nothing reads does not keep the child cell that drives it alive: the
    /// NAND `g1` is unread, so the inverter in `child` that only `g1` reads is dead too.
    #[test]
    fn a_dead_reader_in_the_parent_does_not_keep_the_child_cell() {
        let text = "module child (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
endmodule
module top (a, o);
  input a;
  output o;
  wire n, m;
  child c0 (.a(a), .y(n));
  sky130_fd_sc_hd__nand2_1 g1 (.A(n), .B(a), .Y(m));
  sky130_fd_sc_hd__inv_1 g2 (.A(a), .Y(o));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 3);
        assert_eq!(s.shape.dead_cells, 2);
        near(s.shape.dead_area_um2, 2.0 * 3.7536);
    }

    /// Two levels: `top` leaves `B.z` unread, and `B.z` is driven by `A.y` only, so the cone of
    /// `A` is dead although `B` has a reader on the net of the pin of `A`.
    #[test]
    fn the_dead_cone_goes_down_two_levels() {
        let text = "module A (a, y);
  input a;
  output y;
  sky130_fd_sc_hd__inv_1 g0 (.A(a), .Y(y));
endmodule
module B (a, y, z);
  input a;
  output y;
  output z;
  sky130_fd_sc_hd__inv_1 g1 (.A(a), .Y(y));
  A ai (.a(a), .y(z));
endmodule
module top (a, o);
  input a;
  output o;
  wire u;
  B bi (.a(a), .y(o), .z(u));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 2);
        assert_eq!(s.shape.dead_cells, 1);
        near(s.shape.dead_area_um2, 3.7536);
    }

    /// A cell with no output pin is kept (a filler), and a flop that only a loop through itself
    /// reads is dead with its inverter, while a loop that an output port reads is live.
    #[test]
    fn a_kept_cell_and_flop_loops() {
        let text = "module top (clk, a, y, z);
  input clk;
  input a;
  output y;
  output z;
  wire q, d, d2;
  sky130_fd_sc_hd__decap_3 fill ();
  sky130_fd_sc_hd__inv_1 i0 (.A(q), .Y(d));
  sky130_fd_sc_hd__dfxtp_1 f0 (.CLK(clk), .D(d), .Q(q));
  sky130_fd_sc_hd__inv_1 i1 (.A(a), .Y(y));
  sky130_fd_sc_hd__inv_1 i2 (.A(z), .Y(d2));
  sky130_fd_sc_hd__dfxtp_1 f1 (.CLK(clk), .D(d2), .Q(z));
endmodule
";
        let dir = tempfile::tempdir().unwrap();
        let (_, ctx) = session(dir.path(), text);
        let s = netlist_stats(&ctx.db).unwrap();
        assert_eq!(s.cells, 6);
        assert_eq!(s.shape.classes.other.cells, 1);
        // `i0` and `f0` read only each other.
        assert_eq!(s.shape.dead_cells, 2);
        near(s.shape.dead_area_um2, 3.7536 + 20.0192);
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
        assert_eq!(out["netlist"]["logic_depth_no_repeaters"], 1);
        assert_eq!(out["netlist"]["dead_cells"], 0);
        assert_eq!(out["netlist"]["classes"]["flop"]["cells"], 2);
        assert_eq!(out["netlist"]["classes"]["inverter"]["cells"], 3);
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
