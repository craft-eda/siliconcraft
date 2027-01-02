//! The mapped netlist: the cover and the sequential mapping written into the design.
//!
//! [`write()`] makes one design module per Bit IR module (the hierarchy is kept) with the same
//! name, and in it:
//!
//! - the ports, one per bit. A port name with one bit that is bit 0 is a scalar port unless the
//!   RTL declares a range for it (the vector mark of the Bit IR); any other is a vector with a
//!   bus row from its highest to its lowest bit;
//! - a net for every signal: named after the input port, the sequential element, the output
//!   port that reads it or the instance that drives it, else `n<k>` for gate `k`;
//! - one instance per gate of the cover (`g<k>` in cover order), per flop, latch and clock gate,
//!   per fixed cell, per instance of a module and per tri-state port bit;
//! - the constants as the constant nets of the module (the stage `ties` follows).
//!
//! A flop, latch or clock gate instance is the element name with `_reg` put after it with its
//! trailing selectors cut off, then the selectors again (see [`craft_core::reg_name::make`]).
//!
//! Every literal that a pin reads is looked up in the nets the cover makes. A literal with no
//! net is `SYN0501`: it means the demands given to the cover and the pins written differ.
//! Nothing is written for a module before the nets of its sources exist; a failure leaves a
//! half-written transaction that the caller drops.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic};
use craft_bit::{
    BInstId, BModuleId, BitIr, BitPortDir, CellId, CellKind, CutPoint, Lit, NodeId, NodeKind,
    TriId, TriPin,
};
use craft_core::hier_name::HierPath;
use craft_core::id::{DpRegionId, InstId, LibCellId, ModuleId, NetId, PortId, ScopeId};
use craft_db::hierarchy::NewBuffer;
use craft_db::library::{FnVar, Function, Master, PinDirection, PinUse};
use craft_db::{BusKind, HIER, HierRecord, LibSet, MasterRef, PortDir, Txn};

use super::cover::{Cover, Gate};
use super::delay::ModuleTimes;
use super::scan::MuxBind;
use super::scopes::{name_in, scope_paths};
use super::seq::{DemandSink, SeqMap};
use crate::codes::{
    SYN0501, SYN0502, SYN0503, SYN0504, SYN0505, SYN0508, SYN0509, SYN0510, SYN0511, SYN0512,
    SYN0513, SYN0534, SYN0538, SYN0547,
};
use crate::matchlib::{comb_outputs, comb_pins};
use crate::timing::{LitNets, ModuleNets};

/// What [`write()`] made.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetlistStats {
    /// The modules written.
    pub modules: u32,
    /// The combinational cells of the cover, inverters included.
    pub gates: u32,
    /// The flops.
    pub flops: u32,
    /// The latches.
    pub latches: u32,
    /// The clock gates.
    pub clock_gates: u32,
    /// The fixed cells: library cells that the RTL instantiates.
    pub fixed_cells: u32,
    /// The buffers on the hierarchy pins that a constraint names (counted in `fixed_cells`).
    pub pin_cells: u32,
    /// The tri-state cells, one per tri-state port bit.
    pub tri_cells: u32,
    /// The instances of modules.
    pub instances: u32,
    /// The area of every library cell, in square microns.
    pub area_um2: f64,
    /// The area of the flops, latches and clock gates, in square microns.
    pub seq_area_um2: f64,
    /// The flops placed as a twin cell whose second output drives the complement of the
    /// stored value.
    pub flop_complements: u32,
    /// The number of instances of each library cell, by cell name.
    pub by_cell: BTreeMap<String, u32>,
    /// The notes and warnings of the write (`SYN0513`).
    pub notes: Vec<Diagnostic>,
    /// The net of each literal and the gate of each cover root, per module.
    pub lit_nets: LitNets,
    /// The literals of a demanded node that the cover made a constant (the function of the node
    /// is constant, so it has no net), by (Bit IR module, literal), with the value of that
    /// literal.
    pub constants: BTreeMap<(u32, u32), bool>,
}

impl NetlistStats {
    /// The number of library cells written.
    #[must_use]
    pub fn cells(&self) -> u32 {
        self.gates
            + self.flops
            + self.latches
            + self.clock_gates
            + self.fixed_cells
            + self.tri_cells
    }
}

/// The pins of a tri-state cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TriShape {
    pub(super) data: u16,
    pub(super) en: u16,
    pub(super) out: u16,
    /// The pin is driven by the enable itself; else by its complement.
    pub(super) en_high: bool,
}

/// The data, enable and output pins of a cell with a three-state output, or `None`.
pub(super) fn tri_shape(m: &Master) -> Option<TriShape> {
    let (out, pin) = m
        .pins
        .iter()
        .enumerate()
        .find(|(_, p)| p.direction == PinDirection::Output && p.three_state.is_some())?;
    let one = |f: &Function| match f {
        Function::TruthTable { vars, bits } => match vars.as_slice() {
            [FnVar::Pin(p)] => Some((*p, bits & 3)),
            _ => None,
        },
        Function::Aig(_) => None,
    };
    let (data, rows) = one(pin.function.as_ref()?)?;
    let (en, off) = one(pin.three_state.as_ref()?)?;
    // `rows` 2: the output is the pin. `off` 2: high impedance while the pin is 1.
    (rows == 2 && data != en && matches!(off, 1 | 2)).then(|| TriShape {
        data,
        en,
        out: u16::try_from(out).unwrap_or(u16::MAX),
        en_high: off == 1,
    })
}

/// The literals the cover of module `m` must implement: [`SeqMap::demands`], with the enable of
/// a tri-state port bit complemented when its cell is enabled by a low pin.
///
/// # Errors
/// `SYN0502` for a tri-state cell without pins to connect.
pub fn demands(
    ir: &BitIr,
    m: BModuleId,
    seq: &SeqMap,
    libs: &LibSet,
) -> Result<Vec<Lit>, Diagnostic> {
    let mut low: BTreeSet<u32> = BTreeSet::new();
    for t in ir.tris_of(m) {
        let shape = tri_of(ir, m, t, libs)?;
        if !shape.en_high {
            low.insert(t.raw());
        }
    }
    let out = seq.demands_with(ir, m, |p, l| match p {
        CutPoint::Tri {
            tri,
            pin: TriPin::En,
        } if low.contains(&tri.raw()) => l.not(),
        _ => l,
    });
    Ok(out)
}

/// The nodes (raw IDs, ascending) of the role signals of the arithmetic regions of module `m`
/// that are gates: an input, a register output or a cell output is a net whatever the cover does
/// and a constant has none. A role signal needs a net of the netlist in either phase (the writer
/// of the roles takes the net of the literal or of its complement, and the port says which), so
/// these are not [`demands`]: the cover (`CoverInput::role_nodes`) holds one use of a node in the phase
/// that a demand reads, or in the cheaper phase when none does, and builds no cell of the other
/// phase.
#[must_use]
pub fn role_nodes(ir: &BitIr, m: BModuleId) -> Vec<u32> {
    let nodes: BTreeSet<u32> = ir
        .arith_regions_of(m)
        .flat_map(|(_, ports)| ports.iter().map(|&(_, l)| l.node().raw()))
        .filter(|&n| {
            n != 0 && matches!(ir.node_kind(NodeId::new(n)), NodeKind::And | NodeKind::Xor)
        })
        .collect();
    nodes.into_iter().collect()
}

/// The capacitance in fF of the sink of each literal of [`demands`], in the same order: the
/// input pin of a flop, latch or clock gate of `seq`, of a fixed cell or of a tri-state cell
/// at its library capacitance; the output ports and instance inputs of a literal share the
/// load `times` gives it outside the module (`set_load`, the pins behind an instance), else
/// each is `c_ref`, as is any other sink.
#[must_use]
pub fn demand_caps(
    ir: &BitIr,
    m: BModuleId,
    seq: &SeqMap,
    libs: &LibSet,
    times: &ModuleTimes,
    c_ref: f64,
) -> Vec<f64> {
    let cap = |cell: LibCellId, pin: u16| {
        libs.master(cell)
            .pins
            .get(usize::from(pin))
            .map_or(c_ref, |p| p.cap_ff)
    };
    let sinks = seq.demand_sinks(ir, m);
    let outside = |s: &DemandSink| {
        matches!(
            s,
            DemandSink::Point(CutPoint::Port { .. } | CutPoint::Inst { .. })
        )
    };
    // The port and instance sinks of each literal share its outside load.
    let mut shared: BTreeMap<u32, u32> = BTreeMap::new();
    for (s, l) in &sinks {
        if outside(s) {
            *shared.entry(l.raw()).or_insert(0) += 1;
        }
    }
    sinks
        .iter()
        .map(|(s, l)| match s {
            DemandSink::Pin { cell, pin } => cap(*cell, *pin),
            DemandSink::Point(CutPoint::Cell { cell, pin })
                if ir.cell_kind(*cell) == CellKind::Fixed =>
            {
                cap(ir.cell_libcell(*cell), *pin)
            }
            DemandSink::Point(CutPoint::Tri { tri, pin }) => {
                let cell = ir.tri_cell(*tri);
                tri_shape(libs.master(cell)).map_or(c_ref, |t| match pin {
                    TriPin::En => cap(cell, t.en),
                    TriPin::Data => cap(cell, t.data),
                })
            }
            s if outside(s) => times.load(*l).map_or(c_ref, |c| {
                c / f64::from(shared.get(&l.raw()).copied().unwrap_or(1))
            }),
            DemandSink::Point(_) => c_ref,
        })
        .collect()
}

fn tri_of(ir: &BitIr, m: BModuleId, t: TriId, libs: &LibSet) -> Result<TriShape, Diagnostic> {
    let cell = ir.tri_cell(t);
    tri_shape(libs.master(cell)).ok_or_else(|| {
        Diagnostic::new(
            SYN0502,
            format!(
                "module {}: the tri-state cell {} has no buffer output with a three-state condition on one pin",
                ir.module_name(m),
                libs.master(cell).name
            ),
        )
    })
}

/// The input pins of a combinational cell in ascending pin order, the order of `Gate::inputs`,
/// and its output pins in pin order, the order of the output positions of a `Gate`. A cell with
/// one output reads its inputs as the variables of its function; a cell with several outputs has
/// every signal input as an input and every output a truth table over them ([`comb_outputs`]).
pub(super) fn gate_pins(m: &Master) -> Option<(Vec<u16>, Vec<u16>)> {
    let n_out = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count();
    if n_out >= 2 {
        let outs = comb_outputs(m).ok()?;
        let ins: Vec<u16> = (0u16..)
            .zip(&m.pins)
            .filter(|(_, p)| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
            .map(|(i, _)| i)
            .collect();
        if ins.is_empty() {
            return None;
        }
        return Some((ins, outs.iter().map(|o| o.pin).collect()));
    }
    let (out, mut ins) = comb_pins(m)?;
    ins.sort_unstable();
    Some((ins, vec![out]))
}

/// Checks that the outputs of `g` fit the `outs` output pins of its cell: each position is a pin
/// of the cell and the positions ascend. The error says what differs.
pub(super) fn check_outputs(g: &Gate, outs: &[u16], cell: &str) -> Result<(), String> {
    let mut prev: Option<u8> = None;
    for (pos, _) in g.outputs() {
        if usize::from(pos) >= outs.len() {
            return Err(format!(
                "it drives output {pos} of cell {cell}, which has {} output pins",
                outs.len()
            ));
        }
        if prev.is_some_and(|p| p >= pos) {
            return Err(format!(
                "its outputs are not in pin order and distinct (output {pos} of cell {cell} after output {})",
                prev.unwrap_or(0)
            ));
        }
        prev = Some(pos);
    }
    Ok(())
}

/// Writes the netlist of the Bit IR into the transaction.
///
/// `covers` has the cover of every module and `seq` the bindings of every element, both made
/// from the same `ir` (see [`demands`] for the literals the cover must implement). The module
/// that no other module instantiates becomes the top; with several such modules the top stays
/// unset and the write raises `SYN0513`.
///
/// # Errors
/// `SYN0505` when the design has a module already; `SYN0501` for a literal with no driver;
/// `SYN0502` for a tri-state cell without pins; `SYN0503` for a cell that is not fixed;
/// `SYN0504` for a module with no cover; `SYN0508` for an element with no binding; `SYN0509`
/// and `SYN0510` for a gate that does not fit its cell, `SYN0534` for a gate whose outputs do not fit the output pins of its cell; `SYN0511` for a pin the cell or callee
/// lacks; `SYN0512` for a port bit that does not fit a bit index; `SYN0547` for a boundary buffer
/// whose scope its module does not have. The caller drops the
/// transaction on error.
#[allow(
    clippy::too_many_lines,
    reason = "the refusal of wires, the modules and their statistics in one sequence"
)]
pub fn write(
    ir: &BitIr,
    covers: &[(BModuleId, Cover)],
    seq: &SeqMap,
    libs: &LibSet,
    txn: &mut Txn<'_>,
) -> Result<NetlistStats, Diagnostic> {
    let d = txn.design();
    if (0..d.modules.len()).any(|i| *d.modules.alive.get(i)) {
        return Err(Diagnostic::new(
            SYN0505,
            "the design has a module already, so no mapped netlist can be written",
        ));
    }
    let modules = ir.modules();
    let mut ids: BTreeMap<u32, ModuleId> = BTreeMap::new();
    for &m in &modules {
        ids.insert(m.raw(), txn.add_module(ir.module_name(m)));
    }
    let mut stats = NetlistStats::default();
    let mut scope_ids_of: BTreeMap<u32, Vec<ScopeId>> = BTreeMap::new();
    for &m in &modules {
        let Some((_, cover)) = covers.iter().find(|(c, _)| *c == m) else {
            return Err(Diagnostic::new(
                SYN0504,
                format!("module {} has no cover", ir.module_name(m)),
            ));
        };
        let scope_ids = write_scopes(ir, m, ids[&m.raw()], txn)?;
        let mut w = Mw {
            scope_ids: scope_ids.clone(),
            scope_paths: scope_paths(ir, m),
            ir,
            libs,
            seq,
            cover,
            m,
            dm: ids[&m.raw()],
            ids: &ids,
            nets: BTreeMap::new(),
            copy_nets: BTreeMap::new(),
            tri_nets: BTreeMap::new(),
            callees: BTreeMap::new(),
            roots: cover
                .gates
                .iter()
                .flat_map(|g| g.roots().map(Lit::raw))
                .chain(cover.flop_qn.iter().map(|c| c.lit.raw()))
                .collect(),
            nodes: ir.nodes_of(m),
            outs: output_nodes(ir, m),
            names: Names::default(),
            scalar: scalar_ports(ir, m),
            module: ir.module_name(m).to_owned(),
            gate_insts: Vec::with_capacity(cover.gates.len()),
            load_nets: BTreeMap::new(),
            cell_pin_nets: BTreeMap::new(),
            inst_pin_nets: BTreeMap::new(),
        };
        w.run(txn, &mut stats)?;
        scope_ids_of.insert(m.raw(), scope_ids);
        // A wire of the cover carries the net of its driver: the delay map looks up the times
        // of a demanded literal by the literal, whatever implements it.
        // The wires read the table as the gates left it, so their rows are found first and
        // added to the same table after, which then moves on and is not copied.
        let mut carried: Vec<(u32, NetId)> = Vec::new();
        for &(x, y) in &cover.wires {
            if y.node().raw() == 0 {
                let v = y == Lit::TRUE;
                stats.constants.insert((m.raw(), x.raw()), v);
                stats.constants.insert((m.raw(), x.not().raw()), !v);
            }
            if let Some(&n) = w.nets.get(&y.raw()) {
                carried.push((x.raw(), n));
            }
        }
        let mut nets = std::mem::take(&mut w.nets);
        for (x, n) in carried {
            nets.entry(x).or_insert(n);
        }
        // The nets of the copies of a gate follow the net of copy 0 of their literal, in copy
        // order; a wire carries copy 0.
        let mut rows: Vec<(u32, u16, NetId)> = nets.iter().map(|(&l, &n)| (l, 0, n)).collect();
        if !w.copy_nets.is_empty() {
            rows.extend(w.copy_nets.iter().map(|(&(l, c), &n)| (l, c, n)));
            rows.sort_by_key(|r| (r.0, r.1));
        }
        stats.lit_nets.modules.push(ModuleNets {
            bit: m,
            module: w.dm,
            nets: rows
                .into_iter()
                .map(|(l, _, n)| (Lit::from_raw(l), n))
                .collect(),
            gates: {
                let mut rows = std::mem::take(&mut w.gate_insts);
                rows.sort_by_key(|r| (r.0.raw(), r.1));
                rows.into_iter().map(|(l, _, i)| (l, i)).collect()
            },
        });
        stats.modules += 1;
    }
    stats.lit_nets.modules.sort_by_key(|e| e.bit.raw());
    // A body that the inline made from a hierarchy keeps the scopes it came from: the objects
    // are in the scopes written above, and the record is about the scopes of the top module.
    let roots_bit = uninstantiated(ir);
    if let [top_bit] = roots_bit.as_slice()
        && (ir.scope_table(*top_bit).is_some() || ir.pin_cell_count() > 0)
    {
        let rec = txn
            .design()
            .ext::<HierRecord>(&HIER)
            .cloned()
            .unwrap_or_default()
            .with_scopes_only();
        let mut rec = with_boundary_buffers(rec, ir, &scope_ids_of)?;
        if let Some(files) = txn
            .design()
            .ext::<crate::Tops>(&crate::TOPS)
            .and_then(crate::Tops::pin_files)
        {
            rec = rec.with_pin_files(files);
        }
        txn.set_extension(std::sync::Arc::new(rec))?;
    }
    let roots: Vec<ModuleId> = uninstantiated(ir).iter().map(|m| ids[&m.raw()]).collect();
    match roots.as_slice() {
        [top] => txn.set_top(Some(*top))?,
        [] => {}
        many => {
            let names: Vec<String> = many
                .iter()
                .map(|m| txn.name(*txn.design().modules.name.get(m.raw())).to_owned())
                .collect();
            stats.notes.push(Diagnostic::new(
                SYN0513,
                format!(
                    "{} modules are not instantiated ({}), so the netlist has no top",
                    names.len(),
                    names.join(", ")
                ),
            ));
        }
    }
    Ok(stats)
}

/// Writes the scopes of the scope table of module `m` of `ir` into the tree of the netlist module
/// `owner`: one row for each scope but the first, which is the module itself. Returns the row of
/// each scope of the table and the scope of each flat path.
fn write_scopes(
    ir: &BitIr,
    m: BModuleId,
    owner: ModuleId,
    txn: &mut Txn<'_>,
) -> Result<Vec<ScopeId>, Diagnostic> {
    let Some(tree) = ir.scope_table(m) else {
        return Ok(vec![ScopeId::ROOT]);
    };
    let mut ids: Vec<ScopeId> = Vec::with_capacity(tree.rows().len());
    let mut seen: BTreeMap<u32, u32> = BTreeMap::new();
    for (k, row) in tree.rows().iter().enumerate() {
        if k == 0 {
            ids.push(ScopeId::ROOT);
            continue;
        }
        let n = seen.entry(row.parent).or_insert(0);
        let seq = *n;
        *n += 1;
        let id = txn.add_scope(
            ids[row.parent as usize],
            owner,
            &row.name,
            &craft_db::ScopeInfo {
                module: &row.module,
                def: &row.module,
                state: row.state,
                before_cells: 0,
                seq,
            },
        )?;
        ids.push(id);
    }
    Ok(ids)
}

/// `rec` with one row for each boundary buffer of `ir` (the table of the Bit IR, see
/// [`BitIr::pin_cell_of`]): scope, port, bit, direction and the flat name of the cell, which the
/// timer reads to give the pin `scope/port[bit]` as the output pin of the buffer. A scalar port
/// has no bit (the flag of the table). The scope is a row of the tree of the module of the cell
/// (`scopes` by module), and the name of the cell is its name in that module: the flatten of
/// `design.flatten` gives a content that stands at several places a row at each of them.
///
/// # Errors
/// `SYN0547` for a buffer whose scope is no scope of the tree of its module.
fn with_boundary_buffers(
    rec: HierRecord,
    ir: &BitIr,
    scopes: &BTreeMap<u32, Vec<ScopeId>>,
) -> Result<HierRecord, Diagnostic> {
    let mut rows: Vec<NewBuffer<'_>> = Vec::new();
    for (m, name, p) in ir.pin_cells() {
        let cell = ir.str(name);
        let Some(scope) = scopes.get(&m.raw()).and_then(|v| v.get(p.scope as usize)) else {
            return Err(Diagnostic::new(
                SYN0547,
                format!(
                    "the boundary buffer {cell} of module {} names the scope {}, which the scope tree of the module does not have",
                    ir.module_name(m),
                    p.scope
                ),
            ));
        };
        rows.push(NewBuffer {
            scope: scope.raw(),
            port: ir.pin_cell_port(p),
            bit: (!p.scalar).then(|| i32::try_from(p.bit).ok()).flatten(),
            output: p.output,
            cell,
        });
    }
    if rows.is_empty() {
        return Ok(rec);
    }
    Ok(rec.with_buffers(&rows))
}

/// The modules of `ir` that no module instantiates, in module order. The netlist top is the
/// one of them when there is exactly one ([`write()`]).
#[must_use]
pub fn uninstantiated(ir: &BitIr) -> Vec<BModuleId> {
    let modules = ir.modules();
    let called: BTreeSet<u32> = modules
        .iter()
        .flat_map(|&m| ir.insts_of(m))
        .map(|i| ir.inst_callee(i).raw())
        .collect();
    modules
        .into_iter()
        .filter(|m| !called.contains(&m.raw()))
        .collect()
}

/// The names of ports that are scalar: one bit, it is bit 0 and the RTL declares no range for
/// it. The netlist writes these as scalar ports and every other port as a vector with a bit
/// per port bit, so a one-bit port with a range (`logic [0:0] q`) stays `q[0]`.
#[must_use]
pub fn scalar_ports(ir: &BitIr, m: BModuleId) -> BTreeSet<String> {
    let mut seen: BTreeMap<String, (u32, u32, bool)> = BTreeMap::new();
    for p in ir.ports_of(m).into_iter().chain(ir.inouts_of(m)) {
        let info = ir.port_info(p);
        let e = seen
            .entry(ir.str(info.name).to_owned())
            .or_insert((0, info.bit, false));
        e.0 += 1;
        e.1 = e.1.max(info.bit);
        e.2 |= info.vector;
    }
    seen.into_iter()
        .filter(|(_, (n, hi, vector))| *n == 1 && *hi == 0 && !*vector)
        .map(|(name, _)| name)
        .collect()
}

/// The names taken in one module. Verilog has one scope for ports, nets and instances, and a
/// vector port shares one name over its bits, so every name is compared by its base name.
#[derive(Default)]
struct Names {
    used: BTreeSet<String>,
}

impl Names {
    /// Takes a name as it is: a port, or an instance that the RTL named.
    fn reserve(&mut self, name: &str) {
        self.used.insert(name.to_owned());
    }

    /// A name that nothing in the module has: `_` is added until it is free.
    fn free(&mut self, name: &str) -> String {
        let mut n = name.to_owned();
        while !self.used.insert(n.clone()) {
            n.push('_');
        }
        n
    }

    /// A sequential instance name (`<base>_reg<selectors>`) that nothing in the module has:
    /// `_` is added after `_reg` and before trailing selectors until it is free.
    fn free_seq(&mut self, name: &str) -> String {
        let mut n = name.to_owned();
        while !self.used.insert(n.clone()) {
            n = craft_core::reg_name::clash(&n);
        }
        n
    }
}

/// How [`Mw::add_cell`] picks the instance name of a library cell.
#[derive(Clone, Copy)]
enum CellName {
    /// Already reserved in `Names` (RTL fixed cells).
    Reserved,
    /// Append `_` at the end until free (gates, scan multiplexers, tri-state cells).
    Free,
    /// Insert `_` after `_reg` before trailing selectors until free (flops, latches, clock gates).
    Seq,
}

/// The writer of one module.
struct Mw<'a> {
    /// The instance path of each scope of the module (the scope tree of the inline), empty when
    /// the module has none: a gate is named by the path of the scope it comes from.
    scope_paths: Vec<HierPath>,
    /// The row of the scope table of each scope of the module, by the number the Bit IR gives it
    /// (the origin of its nodes), [`ScopeId::ROOT`] for scope 0.
    scope_ids: Vec<ScopeId>,
    ir: &'a BitIr,
    libs: &'a LibSet,
    seq: &'a SeqMap,
    cover: &'a Cover,
    m: BModuleId,
    dm: ModuleId,
    ids: &'a BTreeMap<u32, ModuleId>,
    /// The net of each signal, by the raw literal; of a root with copies of its gate, the net
    /// of copy 0.
    nets: BTreeMap<u32, NetId>,
    /// The nets of the copies of a gate above copy 0, by the raw literal of the root and the
    /// copy.
    copy_nets: BTreeMap<(u32, u16), NetId>,
    /// The net of each tri-state port bit, by the row.
    tri_nets: BTreeMap<u32, NetId>,
    /// The ports of each module that is instantiated here: inputs, then outputs.
    callees: BTreeMap<u32, Callee>,
    /// The raw literals that are roots of gates, and the complements of flops that the second
    /// output of a twin cell drives.
    roots: BTreeSet<u32>,
    /// The live nodes of the module.
    nodes: Vec<craft_bit::NodeId>,
    /// The output nodes of the cells and instances: `(is_cell, row)` to `(k, literal)`.
    outs: BTreeMap<(bool, u32), Vec<(u32, Lit)>>,
    names: Names,
    scalar: BTreeSet<String>,
    module: String,
    /// The gate of each cover root and its copy, one row per root (a cell with several outputs
    /// has a row for each), sorted ascending by literal and copy before it is stored.
    gate_insts: Vec<(Lit, u16, InstId)>,
    /// The input of a fixed cell that is a load of a wire, `(cell, input)`, with the net of the
    /// wire.
    load_nets: BTreeMap<(u32, u32), NetId>,
    /// The `inout` pins of the fixed cells on wires: the cell, then the master pin and the net.
    cell_pin_nets: BTreeMap<u32, Vec<(u16, NetId)>>,
    /// The `inout` pins of the instances on wires: the instance, then the `inout` port bit of
    /// the callee and the net.
    inst_pin_nets: BTreeMap<u32, Vec<(craft_bit::BPortId, NetId)>>,
}

/// Puts the bits of each vector from its highest to its lowest bit, the vectors in the order of
/// their first bit: the order of the port rows of a module (`Mw::ports`).
fn msb_first(bits: &mut [(String, Option<i32>, usize)]) {
    let mut first: BTreeMap<String, usize> = BTreeMap::new();
    for (k, (name, _, _)) in bits.iter().enumerate() {
        first.entry(name.clone()).or_insert(k);
    }
    bits.sort_by_key(|(name, bit, _)| (first[name], std::cmp::Reverse(*bit)));
}

/// The port bits of a callee as the instance pins name them, each with its place among the input
/// or output bits of the callee in the Bit IR (`k`). The bits of a vector go from its highest to
/// its lowest bit, the order of the port rows of the callee, which is what the pins of an
/// instance must follow (the Verilog writer reads a run of pins of one port as the bits of a
/// concatenation, most significant first).
struct Callee {
    ins: Vec<(String, Option<i32>, usize)>,
    outs: Vec<(String, Option<i32>, usize)>,
    /// The `inout` port bits of the callee: the name, the bit as the pins name it and the port
    /// bit, in the order of its port rows (a vector from its highest to its lowest bit).
    inouts: Vec<(String, Option<i32>, craft_bit::BPortId)>,
}

/// A port bit as the design stores it.
struct PortRow {
    /// The port bit of the Bit IR.
    bport: u32,
    name: String,
    bit: Option<i32>,
    dir: BitPortDir,
    driver: u32,
    port: PortId,
}

impl Mw<'_> {
    fn err(&self, code: Code, what: &str) -> Diagnostic {
        Diagnostic::new(code, format!("module {}: {what}", self.module))
    }

    fn bit_in(
        &self,
        scalar: &BTreeSet<String>,
        name: &str,
        bit: u32,
    ) -> Result<Option<i32>, Diagnostic> {
        if scalar.contains(name) {
            return Ok(None);
        }
        i32::try_from(bit).map(Some).map_err(|_| {
            self.err(
                SYN0512,
                &format!("port bit {name}[{bit}] does not fit a bit index"),
            )
        })
    }

    fn run(&mut self, txn: &mut Txn<'_>, stats: &mut NetlistStats) -> Result<(), Diagnostic> {
        self.load_callees()?;
        let rows = self.ports(txn)?;
        self.reserve_names();
        self.port_nets(txn, &rows)?;
        self.wire_nets(txn, &rows)?;
        self.output_nets(txn, &rows)?;
        self.source_nets(txn)?;
        self.check_copies()?;
        self.gate_nets(txn)?;
        self.module_insts(txn, stats)?;
        self.fixed_cells(txn, stats)?;
        self.seq_cells(txn, stats)?;
        self.gates(txn, stats)?;
        self.tri_cells(txn, &rows, stats)?;
        for r in rows.iter().filter(|r| r.dir == BitPortDir::Out) {
            let drv = self.cover.driver(Lit::from_raw(r.driver));
            let what = format!("output port {}", port_text(&r.name, r.bit));
            let net = self.net(txn, drv, &what)?;
            txn.connect_port(r.port, Some(net))?;
        }
        Ok(())
    }

    /// The ports of the modules that this module instantiates.
    fn load_callees(&mut self) -> Result<(), Diagnostic> {
        for i in self.ir.insts_of(self.m) {
            let callee = self.ir.inst_callee(i);
            if self.callees.contains_key(&callee.raw()) {
                continue;
            }
            let scalar = scalar_ports(self.ir, callee);
            let mut c = Callee {
                ins: Vec::new(),
                outs: Vec::new(),
                inouts: Vec::new(),
            };
            for p in self.ir.ports_of(callee) {
                let info = self.ir.port_info(p);
                let name = self.ir.str(info.name).to_owned();
                let bit = self.bit_in(&scalar, &name, info.bit)?;
                match info.dir {
                    BitPortDir::In => c.ins.push((name, bit, c.ins.len())),
                    BitPortDir::Out => c.outs.push((name, bit, c.outs.len())),
                    BitPortDir::TriOut | BitPortDir::Inout => {}
                }
            }
            for p in self.ir.inouts_of(callee) {
                let info = self.ir.port_info(p);
                let name = self.ir.str(info.name).to_owned();
                let bit = self.bit_in(&scalar, &name, info.bit)?;
                c.inouts.push((name, bit, p));
            }
            msb_first(&mut c.ins);
            msb_first(&mut c.outs);
            // The same order for the bits of an `inout` port: highest first.
            let mut first: BTreeMap<String, usize> = BTreeMap::new();
            for (k, (name, _, _)) in c.inouts.iter().enumerate() {
                first.entry(name.clone()).or_insert(k);
            }
            c.inouts
                .sort_by_key(|(name, bit, _)| (first[name], std::cmp::Reverse(*bit)));
            self.callees.insert(callee.raw(), c);
        }
        Ok(())
    }

    /// The ports of the module and the bus rows of the vectors.
    fn ports(&mut self, txn: &mut Txn<'_>) -> Result<Vec<PortRow>, Diagnostic> {
        let mut rows = Vec::new();
        let mut spans: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        // The bits of a vector go from its highest to its lowest bit, as its bus row says; the
        // vectors keep the order of their first bit.
        let mut order: BTreeMap<u32, usize> = BTreeMap::new();
        let mut infos: Vec<_> = self
            .ir
            .ports_of(self.m)
            .into_iter()
            .chain(self.ir.inouts_of(self.m))
            .enumerate()
            .map(|(k, p)| {
                let info = self.ir.port_info(p);
                let first = *order.entry(info.name.raw()).or_insert(k);
                (first, p.raw(), info)
            })
            .collect();
        infos.sort_by_key(|(first, _, info)| (*first, std::cmp::Reverse(info.bit)));
        for (_, bport, info) in infos {
            let name = self.ir.str(info.name).to_owned();
            let bit = self.bit_in(&self.scalar, &name, info.bit)?;
            let dir = match info.dir {
                BitPortDir::In => PortDir::Input,
                BitPortDir::Out | BitPortDir::TriOut => PortDir::Output,
                BitPortDir::Inout => PortDir::Inout,
            };
            let port = txn.add_port(self.dm, &name, bit, dir)?;
            self.names.reserve(&name);
            if bit.is_some() {
                let e = spans.entry(name.clone()).or_insert((info.bit, info.bit));
                e.0 = e.0.min(info.bit);
                e.1 = e.1.max(info.bit);
            }
            rows.push(PortRow {
                bport,
                name,
                bit,
                dir: info.dir,
                driver: info.driver,
                port,
            });
        }
        for (name, (lo, hi)) in spans {
            // Both fit: `bit_in` checked every bit.
            let msb = i32::try_from(hi).unwrap_or(i32::MAX);
            let lsb = i32::try_from(lo).unwrap_or(i32::MAX);
            txn.add_bus(self.dm, &name, msb, lsb, BusKind::Port)?;
        }
        Ok(rows)
    }

    /// Takes the instance names of the RTL before any name is made up.
    fn reserve_names(&mut self) {
        let ir = self.ir;
        for i in ir.insts_of(self.m) {
            self.names.reserve(ir.str(ir.inst_name(i)));
        }
        for c in ir.cells_of(self.m) {
            if ir.cell_kind(c) == CellKind::Fixed {
                self.names.reserve(ir.str(ir.cell_name(c)));
            }
        }
    }

    /// The scope an object lies in and its local name, from the scope number of its origin in
    /// the Bit IR and the flat name the writer made for it (the path of that scope, then the
    /// local name, possibly with a suffix that made it unique). A name that does not start with
    /// the path of its origin scope is a local name of the module level.
    fn place_at<'n>(&self, origin: u32, name: &'n str) -> (ScopeId, &'n str) {
        let k = origin as usize;
        if let (Some(&id), Some(path)) = (self.scope_ids.get(k), self.scope_paths.get(k))
            && !id.is_root()
            && let Some(local) = craft_core::hier_name::local_in(path.as_flat(), name)
        {
            return (id, local);
        }
        (ScopeId::ROOT, name)
    }

    /// A net for a signal that no port names, under a free name.
    fn make_net(&mut self, txn: &mut Txn<'_>, name: &str) -> Result<NetId, Diagnostic> {
        self.make_net_at(txn, 0, name)
    }

    /// [`Mw::make_net`] for a signal whose name has the path of the scope number `origin`.
    fn make_net_at(
        &mut self,
        txn: &mut Txn<'_>,
        origin: u32,
        name: &str,
    ) -> Result<NetId, Diagnostic> {
        let unique = self.names.free(name);
        let (scope, local) = self.place_at(origin, &unique);
        Ok(txn.add_net_bit(scope, local, None, self.dm)?)
    }

    /// The net of a port bit, named after the port (the name is reserved already).
    fn make_port_net(
        &mut self,
        txn: &mut Txn<'_>,
        name: &str,
        bit: Option<i32>,
    ) -> Result<NetId, Diagnostic> {
        // A port is at the level of its module, whatever its text looks like.
        Ok(txn.add_net_bit(ScopeId::ROOT, name, bit, self.dm)?)
    }

    /// The nets of the input ports and of the tri-state ports.
    fn port_nets(&mut self, txn: &mut Txn<'_>, rows: &[PortRow]) -> Result<(), Diagnostic> {
        for r in rows.iter().filter(|r| r.dir == BitPortDir::In) {
            let net = self.make_port_net(txn, &r.name, r.bit)?;
            self.nets.insert(r.driver, net);
            txn.connect_port(r.port, Some(net))?;
        }
        for r in rows.iter().filter(|r| r.dir == BitPortDir::TriOut) {
            let net = self.make_port_net(txn, &r.name, r.bit)?;
            self.tri_nets.insert(r.driver, net);
            txn.connect_port(r.port, Some(net))?;
        }
        Ok(())
    }

    /// The nets of the wires, one for each wire in creation order. A wire named like one of its
    /// `inout` ports takes the net of that port, which is named after it; any other wire gets a
    /// net under its own name (made free), and its ports join it. The members bind later: the
    /// output that drives it takes the net as its own, the loads and the `inout` pins read it
    /// when their cells and instances are written.
    fn wire_nets(&mut self, txn: &mut Txn<'_>, rows: &[PortRow]) -> Result<(), Diagnostic> {
        use craft_bit::WireMember;
        let ir = self.ir;
        // One index of the port rows by port, so a member costs a lookup.
        let by_port: BTreeMap<u32, &PortRow> = rows.iter().map(|r| (r.bport, r)).collect();
        for w in ir.wires_of(self.m) {
            let port_rows: Vec<&PortRow> = w
                .members
                .iter()
                .filter_map(|mem| match mem {
                    WireMember::Port(p) => by_port.get(&p.raw()).copied(),
                    _ => None,
                })
                .collect();
            let named = port_rows
                .iter()
                .find(|r| port_text(&r.name, r.bit) == w.name);
            let net = if let Some(r) = named {
                self.make_port_net(txn, &r.name, r.bit)?
            } else {
                let origin = w.members.iter().find_map(|mem| match *mem {
                    WireMember::CellPin { cell, .. } | WireMember::Load { cell, .. } => {
                        Some(ir.cell_origin(cell))
                    }
                    WireMember::InstPin { inst, .. } => Some(ir.inst_origin(inst)),
                    WireMember::Drive(n) => Some(ir.node_origin(n)),
                    WireMember::Port(_) => None,
                });
                self.make_net_at(txn, origin.unwrap_or(0), w.name)?
            };
            for r in &port_rows {
                txn.connect_port(r.port, Some(net))?;
            }
            for mem in &w.members {
                match *mem {
                    WireMember::Port(_) => {}
                    WireMember::CellPin { cell, pin } => self
                        .cell_pin_nets
                        .entry(cell.raw())
                        .or_default()
                        .push((pin, net)),
                    WireMember::Load { cell, input } => {
                        self.load_nets.insert((cell.raw(), input), net);
                    }
                    WireMember::InstPin { inst, port } => self
                        .inst_pin_nets
                        .entry(inst.raw())
                        .or_default()
                        .push((port, net)),
                    WireMember::Drive(node) => {
                        self.nets.insert(Lit::new(node, false).raw(), net);
                    }
                }
            }
        }
        Ok(())
    }

    /// The name of the net of a source node (a flop, latch, clock gate, cell output or instance
    /// output), or `None` for a node that is not a source.
    /// The scope number of the origin of the source node `n`: that of its element, cell or
    /// instance (0 for a node of no scope).
    fn source_origin(&self, n: craft_bit::NodeId) -> u32 {
        let ir = self.ir;
        match ir.node_kind(n) {
            NodeKind::CellOut => ir.cell_origin(CellId::new(ir.fanins(n).map(Lit::raw)[0])),
            NodeKind::InstOut => ir.inst_origin(BInstId::new(ir.fanins(n).map(Lit::raw)[0])),
            _ => ir.node_origin(n),
        }
    }

    fn source_name(&self, n: craft_bit::NodeId) -> Result<Option<String>, Diagnostic> {
        let ir = self.ir;
        let name = match ir.node_kind(n) {
            NodeKind::Dff | NodeKind::Latch | NodeKind::ClockGate => {
                let Some(seq) = ir.seq_of(n) else {
                    return Ok(None);
                };
                ir.str(ir.seq_name(seq)).to_owned()
            }
            NodeKind::CellOut => {
                let [cell, k] = ir.fanins(n).map(Lit::raw);
                let cell = CellId::new(cell);
                self.check_fixed(cell)?;
                let (_, outs) = ir.cell_master_pins(cell);
                let master = self.libs.master(ir.cell_libcell(cell));
                let pin = outs
                    .get(k as usize)
                    .and_then(|&p| master.pins.get(usize::from(p)))
                    .ok_or_else(|| self.err(SYN0511, &format!("cell output {k} has no pin")))?;
                format!("{}_{}", ir.str(ir.cell_name(cell)), pin.name)
            }
            NodeKind::InstOut => {
                let [inst, k] = ir.fanins(n).map(Lit::raw);
                let inst = BInstId::new(inst);
                let (port, bit) = self.callees[&ir.inst_callee(inst).raw()]
                    .outs
                    .iter()
                    .find(|(_, _, j)| *j == k as usize)
                    .map(|(name, bit, _)| (name.clone(), *bit))
                    .ok_or_else(|| {
                        self.err(SYN0511, &format!("instance output {k} has no port"))
                    })?;
                let base = format!("{}_{}", ir.str(ir.inst_name(inst)), port);
                bit.map_or(base.clone(), |b| format!("{base}_{b}"))
            }
            _ => return Ok(None),
        };
        Ok(Some(name))
    }

    /// The nets of the sources that no output port names.
    fn source_nets(&mut self, txn: &mut Txn<'_>) -> Result<(), Diagnostic> {
        for n in self.nodes.clone() {
            let lit = Lit::new(n, false);
            if self.nets.contains_key(&lit.raw()) {
                continue;
            }
            if let Some(name) = self.source_name(n)? {
                let net = self.make_net_at(txn, self.source_origin(n), &name)?;
                self.nets.insert(lit.raw(), net);
            }
        }
        Ok(())
    }

    fn check_fixed(&self, cell: CellId) -> Result<(), Diagnostic> {
        match self.ir.cell_kind(cell) {
            CellKind::Fixed => Ok(()),
            k => Err(Diagnostic::new(
                SYN0503,
                format!("module {}: a {k:?} cell has no pin names", self.module),
            )),
        }
    }

    /// The nets of the signals that an output port reads, named after the port: the first port
    /// that reads a signal names it, the others join it by `assign`.
    fn output_nets(&mut self, txn: &mut Txn<'_>, rows: &[PortRow]) -> Result<(), Diagnostic> {
        for r in rows.iter().filter(|r| r.dir == BitPortDir::Out) {
            let drv = self.cover.driver(Lit::from_raw(r.driver));
            if self.nets.contains_key(&drv.raw()) {
                continue;
            }
            let is_signal = self.roots.contains(&drv.raw())
                || (!drv.is_compl() && self.source_name(drv.node())?.is_some());
            if !is_signal {
                continue;
            }
            let net = self.make_port_net(txn, &r.name, r.bit)?;
            self.nets.insert(drv.raw(), net);
        }
        Ok(())
    }

    /// The copies of each root are 0, 1, 2 and so on, none twice, and `input_copies` is empty or
    /// has one entry for each input. The root of a source (the true phase of an input, a
    /// register output) has copy 0 in the source itself, so its gates are copy 1, 2 and so on:
    /// a buffer tree on a source.
    fn check_copies(&self) -> Result<(), Diagnostic> {
        let mut by_root: BTreeMap<u32, Vec<u16>> = BTreeMap::new();
        for (k, g) in self.cover.gates.iter().enumerate() {
            if !g.input_copies.is_empty() && g.input_copies.len() != g.inputs.len() {
                return Err(self.err(
                    SYN0538,
                    &format!(
                        "gate {k} has {} inputs and {} input copies",
                        g.inputs.len(),
                        g.input_copies.len()
                    ),
                ));
            }
            // A root listed twice by one gate is `SYN0534`, not a second copy.
            let own: BTreeSet<u32> = g.roots().map(Lit::raw).collect();
            for root in own {
                by_root.entry(root).or_default().push(g.copy);
            }
        }
        for (root, mut copies) in by_root {
            copies.sort_unstable();
            let lit = Lit::from_raw(root);
            let source = !lit.is_compl()
                && !matches!(self.ir.node_kind(lit.node()), NodeKind::And | NodeKind::Xor);
            let first = usize::from(source);
            if let Some(i) = copies
                .iter()
                .enumerate()
                .position(|(i, &c)| usize::from(c) != i + first)
            {
                let why = if source {
                    format!(
                        "the gates of the source literal {root} are copies {copies:?}: copy 0 is the source itself, so its gates start at copy 1 and none is there twice"
                    )
                } else {
                    format!(
                        "the copies of literal {root} are {copies:?}: copy {} is missing or copy {} is there twice",
                        i, copies[i]
                    )
                };
                return Err(self.err(SYN0538, &why));
            }
        }
        Ok(())
    }

    fn gate_nets(&mut self, txn: &mut Txn<'_>) -> Result<(), Diagnostic> {
        let cover = self.cover;
        // The complement of a flop that its twin cell drives: a net with no gate.
        for (k, c) in cover.flop_qn.iter().enumerate() {
            if !self.nets.contains_key(&c.lit.raw()) {
                let net = self.make_net(txn, &format!("qn{k}"))?;
                self.nets.insert(c.lit.raw(), net);
            }
        }
        for (k, g) in cover.gates.iter().enumerate() {
            let master = self.libs.master(g.cell);
            let outs = gate_pins(master).map(|p| p.1).unwrap_or_default();
            for (j, (pos, root)) in g.outputs().enumerate() {
                let taken = if g.copy == 0 {
                    self.nets.contains_key(&root.raw())
                } else {
                    self.copy_nets.contains_key(&(root.raw(), g.copy))
                };
                if taken {
                    continue;
                }
                // `n<k>` for the first connected output, `n<k>_<pin>` for the others.
                let name = if j == 0 {
                    format!("n{k}")
                } else {
                    let pin = outs
                        .get(usize::from(pos))
                        .and_then(|&p| master.pins.get(usize::from(p)))
                        .map_or_else(|| pos.to_string(), |p| p.name.clone());
                    format!("n{k}_{pin}")
                };
                let net = self.make_net(txn, &name)?;
                if g.copy == 0 {
                    self.nets.insert(root.raw(), net);
                } else {
                    self.copy_nets.insert((root.raw(), g.copy), net);
                }
            }
        }
        Ok(())
    }

    /// The net of copy `copy` of the gate that drives `lit`: as [`Mw::net`] for copy 0.
    fn net_copy(
        &self,
        txn: &mut Txn<'_>,
        lit: Lit,
        copy: u16,
        what: &str,
    ) -> Result<NetId, Diagnostic> {
        if copy == 0 {
            return self.net(txn, lit, what);
        }
        self.copy_nets
            .get(&(lit.raw(), copy))
            .copied()
            .ok_or_else(|| {
                Diagnostic::new(
                    SYN0501,
                    format!(
                        "module {}: {what} reads copy {copy} of literal {} (node {}{}), which nothing in the cover drives",
                        self.module,
                        lit.raw(),
                        lit.node().raw(),
                        if lit.is_compl() { ", complemented" } else { "" }
                    ),
                )
            })
    }

    /// The net that carries `lit`: a constant net, or the net of its signal.
    fn net(&self, txn: &mut Txn<'_>, lit: Lit, what: &str) -> Result<NetId, Diagnostic> {
        if lit.node().raw() == 0 {
            return Ok(txn.add_const_net(self.dm, lit.is_compl())?);
        }
        self.nets.get(&lit.raw()).copied().ok_or_else(|| {
            Diagnostic::new(
                SYN0501,
                format!(
                    "module {}: {what} reads literal {} (node {}{}), which nothing in the cover drives",
                    self.module,
                    lit.raw(),
                    lit.node().raw(),
                    if lit.is_compl() { ", complemented" } else { "" }
                ),
            )
        })
    }

    fn pin(
        &self,
        txn: &mut Txn<'_>,
        inst: InstId,
        master: &Master,
        idx: u16,
        net: NetId,
    ) -> Result<(), Diagnostic> {
        let pin = master
            .pins
            .get(usize::from(idx))
            .ok_or_else(|| self.err(SYN0511, &format!("cell {} has no pin {idx}", master.name)))?;
        let p = txn.add_pin(inst, &pin.name)?;
        txn.connect(p, Some(net))?;
        Ok(())
    }

    /// Adds an instance of a library cell and counts it.
    fn add_cell(
        &mut self,
        txn: &mut Txn<'_>,
        name: &str,
        naming: CellName,
        cell: LibCellId,
        (region, origin): (Option<DpRegionId>, u32),
        stats: &mut NetlistStats,
    ) -> Result<InstId, Diagnostic> {
        let name = match naming {
            CellName::Reserved => name.to_owned(),
            CellName::Free => self.names.free(name),
            CellName::Seq => self.names.free_seq(name),
        };
        let (scope, local) = self.place_at(origin, &name);
        let inst = txn.add_inst(scope, local, self.dm, MasterRef::LibCell(cell))?;
        txn.set_inst_dp_region(inst, region)?;
        let master = self.libs.master(cell);
        stats.area_um2 += master.area_um2.unwrap_or(0.0);
        *stats.by_cell.entry(master.name.clone()).or_default() += 1;
        Ok(inst)
    }

    /// The instances of modules, with the pins named by the ports of the callee.
    fn module_insts(
        &mut self,
        txn: &mut Txn<'_>,
        stats: &mut NetlistStats,
    ) -> Result<(), Diagnostic> {
        let ir = self.ir;
        for i in ir.insts_of(self.m) {
            let callee = ir.inst_callee(i);
            let name = ir.str(ir.inst_name(i)).to_owned();
            let (scope, local) = self.place_at(ir.inst_origin(i), &name);
            let inst = txn.add_inst(
                scope,
                local,
                self.dm,
                MasterRef::Module(self.ids[&callee.raw()]),
            )?;
            let outs = self
                .outs
                .get(&(false, i.raw()))
                .cloned()
                .unwrap_or_default();
            let region = outs.first().and_then(|(_, l)| ir.node_dp_region(l.node()));
            txn.set_inst_dp_region(inst, region)?;
            let ports = &self.callees[&callee.raw()];
            let inputs = ir.inst_inputs(i);
            for (pname, bit, k) in &ports.ins {
                let what = format!("instance {name} pin {}", port_text(pname, *bit));
                let lit = inputs.get(*k).copied().ok_or_else(|| {
                    self.err(SYN0511, &format!("instance {name} has no input {k}"))
                })?;
                let net = self.net(txn, self.cover.driver(lit), &what)?;
                let p = txn.add_pin_bit(inst, pname, *bit)?;
                txn.connect(p, Some(net))?;
            }
            for (pname, bit, k) in &ports.outs {
                let p = txn.add_pin_bit(inst, pname, *bit)?;
                let net = outs
                    .iter()
                    .find(|(j, _)| *j as usize == *k)
                    .and_then(|(_, l)| self.nets.get(&l.raw()));
                if let Some(&net) = net {
                    txn.connect(p, Some(net))?;
                }
            }
            // The `inout` pins, the bits of a port highest first like its other pins.
            let mut joined = self
                .inst_pin_nets
                .get(&i.raw())
                .cloned()
                .unwrap_or_default();
            joined.sort_by_key(|(port, _)| {
                ports
                    .inouts
                    .iter()
                    .position(|(_, _, p)| p == port)
                    .unwrap_or(usize::MAX)
            });
            for (port, net) in joined {
                let Some((pname, bit, _)) = ports.inouts.iter().find(|(_, _, p)| *p == port) else {
                    return Err(
                        self.err(SYN0511, &format!("instance {name} has no inout port bit"))
                    );
                };
                let p = txn.add_pin_bit(inst, pname, *bit)?;
                txn.connect(p, Some(net))?;
            }
            stats.instances += 1;
        }
        Ok(())
    }

    fn fixed_cells(
        &mut self,
        txn: &mut Txn<'_>,
        stats: &mut NetlistStats,
    ) -> Result<(), Diagnostic> {
        let ir = self.ir;
        for c in ir.cells_of(self.m) {
            self.check_fixed(c)?;
            let cell = ir.cell_libcell(c);
            let name = ir.str(ir.cell_name(c)).to_owned();
            let (in_pins, out_pins) = ir.cell_master_pins(c);
            let outs = self.outs.get(&(true, c.raw())).cloned().unwrap_or_default();
            let inst = self.add_cell(
                txn,
                &name,
                CellName::Reserved,
                cell,
                (ir.cell_dp_region(c), ir.cell_origin(c)),
                stats,
            )?;
            // A buffer on a hierarchy pin that a constraint names is kept as it is: no later
            // step removes, merges or resizes it away, so the constraint keeps its pin.
            if ir.pin_cell_of(c).is_some() {
                txn.set_inst_keep(inst, true)?;
                stats.pin_cells += 1;
            }
            let master = self.libs.master(cell);
            stats.fixed_cells += 1;
            for (k, (pin, lit)) in in_pins.iter().zip(ir.cell_inputs(c)).enumerate() {
                let what = format!("fixed cell {name} pin {pin}");
                // A load reads its wire, not the placeholder.
                let net = match self
                    .load_nets
                    .get(&(c.raw(), u32::try_from(k).unwrap_or(u32::MAX)))
                {
                    Some(&n) => n,
                    None => self.net(txn, self.cover.driver(lit), &what)?,
                };
                self.pin(txn, inst, master, *pin, net)?;
            }
            for (pin, net) in self
                .cell_pin_nets
                .get(&c.raw())
                .cloned()
                .unwrap_or_default()
            {
                self.pin(txn, inst, master, pin, net)?;
            }
            for (k, lit) in outs {
                let pin = out_pins.get(k as usize).ok_or_else(|| {
                    self.err(SYN0511, &format!("fixed cell {name} has no output {k}"))
                })?;
                if let Some(&net) = self.nets.get(&lit.raw()) {
                    self.pin(txn, inst, master, *pin, net)?;
                }
            }
        }
        Ok(())
    }

    fn seq_cells(&mut self, txn: &mut Txn<'_>, stats: &mut NetlistStats) -> Result<(), Diagnostic> {
        let ir = self.ir;
        let cover = self.cover;
        for n in self.nodes.clone() {
            let Some(seq) = ir.seq_of(n) else { continue };
            let name = ir.str(ir.seq_name(seq)).to_owned();
            let Some(b) = self.seq.binding(seq) else {
                return Err(self.err(SYN0508, &format!("element {name} has no binding")));
            };
            let region = ir.node_dp_region(n);
            // A flop whose complement the cover reads from the second output of its twin cell
            // is placed as the twin; its pins are found by name.
            let comp = Lit::new(n, true);
            let twin = cover
                .flop_qn
                .binary_search_by_key(&comp.raw(), |c| c.lit.raw())
                .ok()
                .map(|i| cover.flop_qn[i]);
            let cell = twin.map_or(b.cell, |t| t.twin);
            let inst = self.add_cell(
                txn,
                &craft_core::reg_name::make(&name),
                CellName::Seq,
                cell,
                (region, ir.node_origin(n)),
                stats,
            )?;
            if ir.seq_info(seq).keep {
                txn.set_inst_keep(inst, true)?;
            }
            let master = self.libs.master(cell);
            let bound = self.libs.master(b.cell);
            let by_name = |idx: u16| -> Result<u16, Diagnostic> {
                let pin = bound.pins.get(usize::from(idx)).ok_or_else(|| {
                    self.err(SYN0511, &format!("cell {} has no pin {idx}", bound.name))
                })?;
                master
                    .pins
                    .iter()
                    .position(|q| q.name == pin.name)
                    .and_then(|i| u16::try_from(i).ok())
                    .ok_or_else(|| {
                        self.err(
                            SYN0511,
                            &format!("cell {} has no pin {}", master.name, pin.name),
                        )
                    })
            };
            stats.seq_area_um2 += master.area_um2.unwrap_or(0.0);
            stats.flop_complements += u32::from(twin.is_some());
            match ir.node_kind(n) {
                NodeKind::Dff => stats.flops += 1,
                NodeKind::Latch => stats.latches += 1,
                _ => stats.clock_gates += 1,
            }
            // The pins of the flop cell by name, before the multiplexer is written (it needs
            // `self` mutably).
            let targets = b
                .pins
                .iter()
                .map(|p| Ok((by_name(p.pin)?, p)))
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            let q_pin = by_name(b.q)?;
            for (target, p) in targets {
                let what = format!("element {name} pin {}", p.pin);
                let mut net = self.net(txn, self.cover.driver(p.lit), &what)?;
                if let Some(mb) = b.mux.as_ref().filter(|mb| mb.data_pin == p.pin) {
                    // The name the flop instance got, which a clash may have changed.
                    let reg = txn.design().inst_name(inst).into_owned();
                    net = self.scan_mux(txn, &reg, mb, net, (region, ir.node_origin(n)), stats)?;
                }
                self.pin(txn, inst, master, target, net)?;
            }
            let q = self.net(txn, Lit::new(n, false), &format!("element {name}"))?;
            self.pin(txn, inst, master, q_pin, q)?;
            if let Some(t) = twin {
                let qn = self.net(txn, comp, &format!("element {name}"))?;
                self.pin(txn, inst, master, t.qn_pin, qn)?;
            }
        }
        Ok(())
    }

    /// The multiplexer of the test-ready mapping in front of the data pin of the flop `reg`: a
    /// cell `<reg>_scanmux` that takes `data` on its first input and the constant 0 on its select
    /// and second input, so it passes `data`. Returns the net of its output.
    fn scan_mux(
        &mut self,
        txn: &mut Txn<'_>,
        reg: &str,
        mb: &MuxBind,
        data: NetId,
        (region, origin): (Option<DpRegionId>, u32),
        stats: &mut NetlistStats,
    ) -> Result<NetId, Diagnostic> {
        let name = format!("{reg}_scanmux");
        let inst = self.add_cell(
            txn,
            &name,
            CellName::Free,
            mb.mux.cell,
            (region, origin),
            stats,
        )?;
        let master = self.libs.master(mb.mux.cell);
        let out = self.make_net_at(txn, origin, &format!("{reg}_scanmux_x"))?;
        let zero = self.net(txn, Lit::FALSE, &format!("element {reg}"))?;
        let mut pins = vec![
            (mb.mux.lo, data),
            (mb.mux.hi, zero),
            (mb.mux.sel, zero),
            (mb.mux.out, out),
        ];
        // An AND-OR cell takes the complement of the select on its own pin: 1 for a select of 0.
        if let Some(sel_n) = mb.mux.sel_n {
            let one = self.net(txn, Lit::TRUE, &format!("element {reg}"))?;
            pins.push((sel_n, one));
        }
        for (pin, net) in pins {
            self.pin(txn, inst, master, pin, net)?;
        }
        Ok(out)
    }

    fn gates(&mut self, txn: &mut Txn<'_>, stats: &mut NetlistStats) -> Result<(), Diagnostic> {
        let cover = self.cover;
        for (k, g) in cover.gates.iter().enumerate() {
            let master = self.libs.master(g.cell);
            let Some((ins, outs)) = gate_pins(master) else {
                return Err(self.err(
                    SYN0510,
                    &format!(
                        "gate {k} uses cell {}, which is no combinational cell",
                        master.name
                    ),
                ));
            };
            if ins.len() != g.inputs.len() {
                return Err(self.err(
                    SYN0509,
                    &format!(
                        "gate {k} has {} inputs, and cell {} has {} input pins",
                        g.inputs.len(),
                        master.name,
                        ins.len()
                    ),
                ));
            }
            if let Err(why) = check_outputs(g, &outs, &master.name) {
                return Err(self.err(SYN0534, &format!("gate {k}: {why}")));
            }
            // The cell takes the region tag of the root that decides the group.
            let region = self.ir.node_dp_region(g.deciding_root().node());
            let gate_name = name_in(&self.scope_paths, g.origin(self.ir), &format!("g{k}"));
            let inst = self.add_cell(
                txn,
                &gate_name,
                CellName::Free,
                g.cell,
                (region, g.origin(self.ir)),
                stats,
            )?;
            for root in g.roots() {
                self.gate_insts.push((root, g.copy, inst));
            }
            stats.gates += 1;
            for (i, (pin, lit)) in ins.iter().zip(&g.inputs).enumerate() {
                let what = format!("gate g{k} pin {pin}");
                let net = self.net_copy(txn, cover.driver(*lit), g.input_copy(i), &what)?;
                self.pin(txn, inst, master, *pin, net)?;
            }
            for (pos, root_lit) in g.outputs() {
                let root = self.net_copy(txn, root_lit, g.copy, &format!("gate g{k}"))?;
                self.pin(txn, inst, master, outs[usize::from(pos)], root)?;
            }
        }
        Ok(())
    }

    fn tri_cells(
        &mut self,
        txn: &mut Txn<'_>,
        rows: &[PortRow],
        stats: &mut NetlistStats,
    ) -> Result<(), Diagnostic> {
        let ir = self.ir;
        for r in rows.iter().filter(|r| r.dir == BitPortDir::TriOut) {
            let t = TriId::new(r.driver);
            let shape = tri_of(ir, self.m, t, self.libs)?;
            let cell = ir.tri_cell(t);
            let master = self.libs.master(cell);
            let text = port_text(&r.name, r.bit);
            let en = if shape.en_high {
                ir.tri_en(t)
            } else {
                ir.tri_en(t).not()
            };
            let inst = self.add_cell(
                txn,
                &format!("{text}_tri"),
                CellName::Free,
                cell,
                (None, 0),
                stats,
            )?;
            stats.tri_cells += 1;
            let data = self.net(
                txn,
                self.cover.driver(ir.tri_data(t)),
                &format!("tri-state port {text} data"),
            )?;
            let enable = self.net(
                txn,
                self.cover.driver(en),
                &format!("tri-state port {text} enable"),
            )?;
            self.pin(txn, inst, master, shape.data, data)?;
            self.pin(txn, inst, master, shape.en, enable)?;
            let out = self.tri_nets[&r.driver];
            self.pin(txn, inst, master, shape.out, out)?;
        }
        Ok(())
    }
}

fn port_text(name: &str, bit: Option<i32>) -> String {
    bit.map_or(name.to_owned(), |b| {
        craft_core::names::bus_bit_name(name, b)
    })
}

/// The output nodes of the cells and instances of a module: `(is_cell, row)` to the pairs of
/// output index and literal, in node order.
fn output_nodes(ir: &BitIr, m: BModuleId) -> BTreeMap<(bool, u32), Vec<(u32, Lit)>> {
    let mut out: BTreeMap<(bool, u32), Vec<(u32, Lit)>> = BTreeMap::new();
    for n in ir.nodes_of(m) {
        let is_cell = match ir.node_kind(n) {
            NodeKind::CellOut => true,
            NodeKind::InstOut => false,
            _ => continue,
        };
        let [row, k] = ir.fanins(n).map(Lit::raw);
        out.entry((is_cell, row))
            .or_default()
            .push((k, Lit::new(n, false)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reg_names_follow_the_rule() {
        for (from, to) in [
            ("q", "q_reg"),
            ("q[5]", "q_reg[5]"),
            ("mem[3][5]", "mem_reg[3][5]"),
            ("s.f[2]", "s.f_reg[2]"),
            ("g[1].c[3]", "g[1].c_reg[3]"),
            ("g[1].c", "g[1].c_reg"),
            ("a\\[3\\]", "a\\[3\\]_reg"),
            ("a\\[3]", "a\\[3]_reg"),
        ] {
            assert_eq!(craft_core::reg_name::make(from), to, "{from}");
        }
    }

    #[test]
    fn the_top_is_the_uninstantiated_module_and_scalars_are_single_bit_zero() {
        let mut ir = BitIr::new();
        let top = ir.add_module("top");
        let mid = ir.add_module("mid");
        let leaf = ir.add_module("leaf");
        let lone = ir.add_module("lone");
        let x = ir.add_input(leaf, "x", 0).unwrap();
        ir.add_output(leaf, "o", 0, x).unwrap();
        let (_, o) = ir.inst(mid, leaf, "u0", &[Lit::FALSE]).unwrap();
        ir.add_output(mid, "mo", 0, o[0]).unwrap();
        ir.inst(top, mid, "u1", &[]).unwrap();
        // `top` and `lone` are not instantiated; `mid` and `leaf` are.
        assert_eq!(uninstantiated(&ir), [top, lone]);
        // One bit at index 0 is a scalar; one bit at index 1, or two bits, are a vector.
        let m = ir.add_module("ports");
        ir.add_input(m, "s", 0).unwrap();
        ir.add_input(m, "hi", 1).unwrap();
        ir.add_input(m, "v", 0).unwrap();
        ir.add_input(m, "v", 1).unwrap();
        // A one-bit port that the RTL declares with a range is a vector, bit `r[0]`.
        ir.add_input(m, "r", 0).unwrap();
        let r = ir.last_port().unwrap();
        ir.set_port_vector(r).unwrap();
        let scalar = scalar_ports(&ir, m);
        assert_eq!(scalar.into_iter().collect::<Vec<_>>(), ["s"]);
    }
}
