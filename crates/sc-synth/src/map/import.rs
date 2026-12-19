//! Netlist import: the mapped design read back as a Bit IR, and the self-check of the stage `map`.
//!
//! [`import`] builds a Bit IR from a design whose cells are library cells, reading each cell
//! from its Liberty data only (the function of an output pin, the `Sequential` data of a flop,
//! latch or clock gate). It is the second half of the self-check of the mapping: the Bit IR the
//! mapper started from and the Bit IR read back from the netlist are compared with
//! `sc_check::check_comb`, paired by `sc_bit::name_key` ([`check_netlist`]). Sign-off is the
//! external checker; this is a check of our own work.
//!
//! What an instance becomes follows the names of the writer (`sc_core::reg_name::make`, `g<k>`,
//! `<port>_tri`):
//!
//! - a flop, latch or clock gate named `<element>_reg<selectors>` (a `_` more after `_reg` for a
//!   name clash) is the element `<element><selectors>`;
//! - a combinational cell named `g<k>` (and any `_` after it) is logic;
//! - a three-state cell named `<port>_tri` drives a three-state output port;
//! - every other library cell is a cell kept as it is, with its pins by master pin index;
//! - an instance of a module is an instance (or, flattened, the module inlined under the path
//!   of the instance names joined with `/`).
//!
//! The ports of a module are read in the order of the Bit IR module of the same name when it is
//! at hand ([`check_netlist`]), else in the order of their first appearance by name with the bits
//! of a name ascending, so the position of a pin of an instance is the one of the Bit IR. Nets are followed lazily from their readers with an explicit stack, so the
//! import costs time linear in the size of the design and needs no recursion for a deep cone.
//! The sources that the logic reads (flop outputs, outputs of cells kept as they are and of
//! instances) are placeholders that one call to `resolve_placeholders` replaces at the end.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "literals and tables read best as a, b, l, h, s; libs and lits are both short words"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, BitPortDir, CellKind, DffSpec, Lit, NodeId, SetReset};
use sc_check::{
    CHK0001, CHK0002, CHK0101, CheckOpts, CheckReport, Cut, CutPoint, Hint, HintCounts, PairIndex,
    Pairs, SeqPin, check_comb_outputs, comb_cut,
};
use sc_core::hier_name;
use sc_core::id::{DpRegionId, InstId, LibCellId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::{Function, Master, PinDirection, PinUse, SeqKind};
use sc_db::{Design, LibSet, MasterRef, PortDir};
use sc_kernel::{Job, try_map};
use sc_sat::BatSolver;

use super::gates::{expand_clock_gates, read_gates_as_enables};
use super::netlist::{TriShape, tri_shape};
use super::seq::{
    FlopShape, GateShape, LatchShape, Level, flop_shape, gate_shape, latch_shape, scan_shape,
};
use super::units;
use crate::codes::{
    SYN0507, SYN0514, SYN0515, SYN0516, SYN0517, SYN0518, SYN0520, SYN0521, SYN0522, SYN0523,
    SYN0524, SYN0525, SYN0526, SYN0527, SYN0528, SYN0530, SYN0533, SYN0535, SYN0540, SYN0541,
    SYN0542, SYN0543, SYN1307, SYN1308, SYN1309, SYN1310,
};
use crate::matchlib::{
    CombOut, SeqCell, comb_function, comb_outputs, comb_pins, q_pin_of, qn_pin_of,
};
use crate::progress::CheckProgress;
use crate::timing::LitNets;
use sc_core::reg_name::element as element_name;

type Res<T> = Result<T, Diagnostic>;

// ---- what a cell is ----------------------------------------------------------------------------

/// The function of a combinational cell: for each output, its pin, the pins of its variables
/// and its truth table.
pub(super) struct CombFn {
    pub(super) outs: Vec<CombOut>,
}

/// Reads a cell as a gate: with one output exactly when `matchlib::comb_function` does (one
/// signal output that is not three-state, a truth table of 1 to 6 variables, every signal input
/// a variable, no signal inout pin); with several outputs when each is a signal that is not
/// three-state with a truth table of 1 to 6 variables over signal input pins
/// (`matchlib::comb_outputs`). Nothing here asks whether the mapper may choose the cell.
pub(super) fn comb_fn(m: &Master) -> Result<CombFn, String> {
    let n_out = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .count();
    if n_out >= 2 {
        return comb_outputs(m).map(|outs| CombFn { outs });
    }
    if comb_function(m).is_none() {
        return Err(not_a_gate(m));
    }
    let (out, vars) = comb_pins(m).ok_or("its function reads a state variable")?;
    let Some(Function::TruthTable { bits, .. }) = &m.pins[usize::from(out)].function else {
        return Err("its output function is not a truth table".to_owned());
    };
    Ok(CombFn {
        outs: vec![CombOut {
            pin: out,
            vars,
            bits: *bits,
        }],
    })
}

/// Why `comb_function` refuses a cell.
fn not_a_gate(m: &Master) -> String {
    if m.pins
        .iter()
        .any(|p| p.direction == PinDirection::Inout && p.use_ == PinUse::Signal)
    {
        return "it has a signal inout pin".to_owned();
    }
    let outs: Vec<_> = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Output)
        .collect();
    let Some(out) = outs.first() else {
        return "it has no output pin".to_owned();
    };
    if out.three_state.is_some() {
        return "its output is three-state".to_owned();
    }
    if out.use_ != PinUse::Signal {
        return "its output pin is not a signal".to_owned();
    }
    let Some(Function::TruthTable { vars, .. }) = &out.function else {
        return "its output pin has no function that is a truth table".to_owned();
    };
    if !(1..=6).contains(&vars.len()) {
        return format!("its function has {} variables, outside 1 to 6", vars.len());
    }
    let signal_inputs = m
        .pins
        .iter()
        .filter(|p| p.direction == PinDirection::Input && p.use_ == PinUse::Signal)
        .count();
    if signal_inputs != vars.len() {
        return format!(
            "it has {signal_inputs} signal input pins, and its function reads {}",
            vars.len()
        );
    }
    "its function reads a state variable or a pin that is not an input".to_owned()
}

/// The constant outputs of a tie cell as pin index and value: a cell without signal or clock
/// input, not sequential, with at least one signal output, every one of them a constant truth
/// table without variables and not three-state (the cells the stage `ties` places).
pub(super) fn tie_outputs(m: &Master) -> Option<Vec<(usize, bool)>> {
    let has_input = m.pins.iter().any(|p| {
        matches!(p.direction, PinDirection::Input | PinDirection::Inout)
            && matches!(p.use_, PinUse::Signal | PinUse::Clock)
    });
    if has_input || m.seq.is_some() {
        return None;
    }
    let mut outs = Vec::new();
    for (k, p) in m.pins.iter().enumerate() {
        if p.direction != PinDirection::Output || p.use_ != PinUse::Signal {
            continue;
        }
        match &p.function {
            Some(Function::TruthTable { vars, bits })
                if vars.is_empty() && p.three_state.is_none() =>
            {
                outs.push((k, bits & 1 == 1));
            }
            _ => return None,
        }
    }
    (!outs.is_empty()).then_some(outs)
}

/// A flop, latch or clock gate cell as the import reads it.
enum SeqShape {
    Flop(FlopShape),
    Latch(LatchShape),
    Clock(GateShape),
}

fn seq_shape(cell: LibCellId, m: &Master) -> Result<SeqShape, String> {
    let seq = m.seq.as_ref().ok_or("it has no sequential data")?;
    let sc = SeqCell {
        cell,
        area: 0.0,
        seq: seq.clone(),
        q_pin: q_pin_of(m, seq),
        qn_pin: qn_pin_of(m),
        setup_ps: Vec::new(),
    };
    match seq.kind {
        SeqKind::Flop if seq.scan.is_some() => scan_shape(&sc).map(SeqShape::Flop).ok_or_else(|| {
            "it is a scan flop whose next state with the scan enable inactive has no clock pin, no data, enable and synchronous control pins or no output for the stored value, or it has a second clock condition, or a control that is not one pin".to_owned()
        }),
        SeqKind::Flop => flop_shape(&sc).map(SeqShape::Flop).ok_or_else(|| {
            "it is a flop without a clock pin, a next state of data, enable and synchronous control pins and an output for the stored value, or with a second clock condition, or with a control that is not one pin".to_owned()
        }),
        SeqKind::Latch => latch_shape(&sc).map(SeqShape::Latch).ok_or_else(|| {
            "it is a latch without an enable pin, a data pin and an output for the stored value, or with a clear or preset".to_owned()
        }),
        SeqKind::ClockGate => gate_shape(&sc).map(SeqShape::Clock).ok_or_else(|| {
            "it is a clock gate that is not latch based on the rising edge".to_owned()
        }),
    }
}

/// Whether `name` is `g<k>`, with `_` after it for a name clash.
pub(super) fn is_gate_name(name: &str) -> bool {
    name.strip_prefix('g')
        .map(|r| r.trim_end_matches('_'))
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `name` is `<flop>_scanmux`, with `_` after it for a name clash: the multiplexer of
/// the test-ready mapping, logic like a gate.
pub(super) fn is_scan_mux_name(name: &str) -> bool {
    name.trim_end_matches('_').ends_with("_scanmux")
}

/// Whether `name` is `<port>_tri`, with `_` after it for a name clash.
fn is_tri_name(name: &str) -> bool {
    name.trim_end_matches('_').ends_with("_tri")
}

// ---- the design, indexed once ------------------------------------------------------------------

/// A port by name and bit.
type PortKey = (String, Option<i32>);

/// A port bit of a module.
#[derive(Clone)]
struct PortRow {
    name: String,
    bit: Option<i32>,
    bit_u32: u32,
    dir: PortDir,
    net: Option<NetId>,
}

struct Index {
    insts: Vec<Vec<InstId>>,
    ports: Vec<Vec<u32>>,
}

impl Index {
    fn new(d: &Design) -> Index {
        let nm = d.modules.len() as usize;
        let mut insts = vec![Vec::new(); nm];
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i) {
                let p = d.insts.parent.get(i).index();
                if p < nm {
                    insts[p].push(InstId::new(i));
                }
            }
        }
        let mut ports = vec![Vec::new(); nm];
        for p in 0..d.ports.len() {
            if *d.ports.alive.get(p) {
                let m = d.ports.module.get(p).index();
                if m < nm {
                    ports[m].push(p);
                }
            }
        }
        Index { insts, ports }
    }
}

/// The modules that no module instantiates, by name.
fn roots(d: &Design, ix: &Index) -> Vec<String> {
    let mut used: BTreeSet<u32> = BTreeSet::new();
    for list in &ix.insts {
        for &i in list {
            if let MasterRef::Module(m) = *d.insts.master.get(i.raw()) {
                used.insert(m.raw());
            }
        }
    }
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m) && !used.contains(&m))
        .map(|m| d.name(*d.modules.name.get(m)).to_owned())
        .collect()
}

// ---- the import --------------------------------------------------------------------------------

struct GateDef {
    f: Arc<CombFn>,
    /// The net on each pin of the master, by pin index.
    nets: Vec<Option<NetId>>,
}

struct SeqWork {
    name: String,
    inst: String,
    cell: LibCellId,
    shape: Arc<SeqShape>,
    nets: Vec<Option<NetId>>,
    q: Option<NodeId>,
    /// The placeholder of the complement output of a flop that has one and uses it.
    qn: Option<NodeId>,
}

struct FixedWork {
    name: String,
    cell: LibCellId,
    nets: Vec<Option<NetId>>,
    outs: Vec<(u16, NodeId)>,
}

struct InstWork {
    name: String,
    callee: BModuleId,
    ins: Vec<(String, Option<i32>)>,
    /// The port bit that each of `outs` is.
    out_keys: Vec<(String, Option<i32>)>,
    pins: BTreeMap<(String, Option<i32>), Option<NetId>>,
    outs: Vec<NodeId>,
}

struct TriWork {
    inst: String,
    cell: LibCellId,
    shape: TriShape,
    nets: Vec<Option<NetId>>,
}

/// One module (or inlined instance) being read.
struct Scope {
    bm: BModuleId,
    module: String,
    prefix: String,
    known: BTreeMap<u32, Lit>,
    gates: Vec<GateDef>,
    /// For a net that a gate drives: the gate and the position of the output in its function.
    gate_of: BTreeMap<u32, (usize, usize)>,
    tri_of: BTreeMap<u32, usize>,
    driven: BTreeMap<u32, String>,
    /// The nets that an `inout` port or pin is on: the wires of the module.
    wire_nets: BTreeSet<u32>,
    /// The `inout` port bits made for the module, by name and bit.
    inout_ids: BTreeMap<(String, u32), sc_bit::BPortId>,
    /// The members that the instances put on the wire nets, in design order: net and member.
    wire_members: Vec<(u32, Member)>,
    /// The output node that drives each wire net.
    wire_drive: BTreeMap<u32, NodeId>,
    /// The cells and instances made, by instance name.
    made_cells: BTreeMap<String, sc_bit::CellId>,
    made_insts: BTreeMap<String, sc_bit::BInstId>,
}

/// A member of a wire that is read from an instance pin, before the cell or instance is made.
enum Member {
    /// An `inout` pin of a cell: the instance and the master pin.
    CellPin(String, u16),
    /// An input of a cell, by its position among the connected inputs.
    Load(String, u32),
    /// An `inout` pin of an instance of a module: the instance and the port bit of the callee.
    InstPin(String, BModuleId, (String, Option<i32>)),
}

/// What an inlined module hands to the module that instantiates it.
struct Inlined {
    inputs: Vec<((String, Option<i32>), NodeId)>,
    outputs: Vec<((String, Option<i32>), Lit)>,
}

/// What the Bit IR knows about a module and the import must not guess: the names of the cells
/// kept as they are (a cell of the RTL can be called `g0`, `x_tri` or `sync_reg[0]`) and the
/// order of the ports (the position of an instance pin).
struct ModHint {
    fixed: BTreeSet<String>,
    /// The flat paths of the scopes of the module's scope tree (an inlined body): a gate the
    /// writer made in such a scope is named `<path>/g<k>`.
    scopes: BTreeSet<String>,
    ports: Vec<(String, u32, BitPortDir)>,
}

/// The hints of the Bit IR a netlist was written from, by module name.
#[derive(Default)]
struct Hints {
    modules: BTreeMap<String, ModHint>,
    /// The names of the buffers on the hierarchy pins that a constraint names (the table of
    /// `BitIr::pin_cell_of`). Such a cell is a buffer: the import reads it as its library function
    /// and not as a cell of the RTL that only the netlist has, whether or not the Bit IR it
    /// compares with holds the cell.
    pin_cells: BTreeSet<String>,
}

impl Hints {
    fn new(ir: &BitIr) -> Hints {
        let mut modules = BTreeMap::new();
        for m in ir.modules() {
            let fixed = ir
                .cells_of(m)
                .into_iter()
                .filter(|&c| ir.cell_kind(c) == CellKind::Fixed)
                .map(|c| ir.str(ir.cell_name(c)).to_owned())
                .collect();
            let scopes = super::scopes::scope_paths(ir, m)
                .iter()
                .filter(|p| !p.is_root())
                .map(|p| p.as_flat().to_owned())
                .collect();
            let ports = port_list(ir, m);
            modules.insert(
                ir.module_name(m).to_owned(),
                ModHint {
                    fixed,
                    scopes,
                    ports,
                },
            );
        }
        let pin_cells = ir
            .pin_cells()
            .map(|(_, n, _)| ir.str(n).to_owned())
            .collect();
        Hints { modules, pin_cells }
    }

    /// `self` that also knows the pin cells of `stored`, the Bit IR that the stage `lower`
    /// recorded them in (the golden side is lowered again and holds no such cell).
    fn with_pin_cells(mut self, stored: &BitIr) -> Hints {
        self.pin_cells
            .extend(stored.pin_cells().map(|(_, n, _)| stored.str(n).to_owned()));
        self
    }
}

fn port_list(ir: &BitIr, m: BModuleId) -> Vec<(String, u32, BitPortDir)> {
    ir.ports_of(m)
        .into_iter()
        .map(|p| {
            let i = ir.port_info(p);
            (ir.str(i.name).to_owned(), i.bit, i.dir)
        })
        .collect()
}

struct Imp<'a> {
    hints: Option<&'a Hints>,
    d: &'a Design,
    libs: &'a LibSet,
    ix: Index,
    flatten: bool,
    ir: BitIr,
    combs: BTreeMap<u32, Result<Arc<CombFn>, String>>,
    seqs: BTreeMap<u32, Result<Arc<SeqShape>, String>>,
    tris: BTreeMap<u32, Option<TriShape>>,
    ports: BTreeMap<u32, Arc<Vec<PortRow>>>,
    /// Per module: the output ports that only copy another output port (a punched port of
    /// The stage `buffer`), as `(port, bit)` of the copy and of the port it copies. They are not
    /// ports of the Bit IR module; an instance pin of one reads what the copied pin reads.
    aliases: BTreeMap<u32, Vec<(PortKey, PortKey)>>,
    /// The copy links of the design, to find the hints of a copy by its origin.
    origins: BTreeMap<u32, ModuleId>,
    built: BTreeMap<u32, BModuleId>,
    active: BTreeSet<u32>,
    holders: Vec<(NodeId, Lit)>,
    /// With `Some`, the literal of each net of each module that is not inlined, by Bit IR
    /// module and net ([`NetLits`]).
    nets: Option<NetLits>,
    /// The nets of module input ports that are constant in functional mode (the scan record's
    /// constants): such a port is read as the constant, so a scan cell sees its scan enable at
    /// the inactive value.
    test: Option<&'a TestMode>,
    /// Per module: the ports that only carry test signals and that the netlist side leaves out
    /// (see [`TestMode`]).
    ignored: BTreeMap<u32, Vec<PortRow>>,
    /// The test ports that the Bit IR the netlist was written from also has: input ports with a
    /// functional constant that the netlist side reads as the constant and that the golden side
    /// then has to read as the constant too ([`hold_shared_ports`]).
    shared: Vec<SharedPort>,
}

/// A port of the scan record that holds a functional constant and that the golden design has.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SharedPort {
    /// The module of the golden side that has the port.
    pub(crate) module: String,
    pub(crate) port: String,
    pub(crate) bit: u32,
    pub(crate) value: bool,
}

/// The scan record read in functional mode: what the import does with the test signals.
///
/// A module input port that is constant in functional mode reads as the constant. A port that
/// only carries test signals (`test_ports`) and that the Bit IR the netlist was written from
/// does not have is left out of the Bit IR: an input reads as its constant, or as 0 for scan
/// data; an output is not made, so the nets it drives have no driver and anything that reads
/// them is `SYN0515`. The two sides then have the same ports. This is trusted bookkeeping: the
/// resolution of the inserted cells (`SYN1307`) and the external sign-off cover it.
pub(crate) struct TestMode {
    consts: BTreeMap<u32, bool>,
    /// The cells that only the constants make constant, by instance: the nets they drive.
    cells: BTreeMap<u32, Vec<(u32, bool)>>,
    ports: BTreeSet<u32>,
}

/// The literal of each net that the import read, by Bit IR module and net. A literal of a
/// placeholder is dead after the import.
type NetLits = BTreeMap<u32, BTreeMap<u32, Lit>>;

/// `nets` with the literal of each replaced node (`(old, new)`, the old literal positive)
/// moved onto its replacement, so no entry names a removed node.
fn renamed_nets(mut nets: NetLits, replaced: &[(Lit, Lit)]) -> NetLits {
    if replaced.is_empty() {
        return nets;
    }
    let by: BTreeMap<u32, Lit> = replaced.iter().map(|&(o, n)| (o.node().raw(), n)).collect();
    for module in nets.values_mut() {
        for l in module.values_mut() {
            if let Some(&n) = by.get(&l.node().raw()) {
                *l = if l.is_compl() { n.not() } else { n };
            }
        }
    }
    nets
}

/// The constants of the ports in functional mode when the design holds a scan record: the nets
/// of module input ports that are constant (scan enable 0, test mode 0, a held port with a
/// functional value), by net. Every cell that the record names as inserted must resolve under
/// them (`SYN1307` otherwise). `None` without a record: the import is then what it was.
///
/// The resolution is trusted bookkeeping: the proof against the golden side and the external
/// sign-off cover it.
fn functional_consts(design: &Design) -> Result<Option<TestMode>, Vec<Diagnostic>> {
    let Some(rec) = sc_dft::ScanRecord::of(design) else {
        return Ok(None);
    };
    let Some(libs) = design.libs.as_deref() else {
        return Ok(None);
    };
    let mode = sc_dft::functional::functional_mode(design, libs, rec).map_err(|e| vec![e])?;
    if !mode.unresolved.is_empty() {
        return Err(mode
            .unresolved
            .iter()
            .map(|u| {
                Diagnostic::new(
                    if u.port {
                        SYN1309
                    } else if u.gone {
                        SYN1308
                    } else {
                        SYN1307
                    },
                    if u.port {
                        format!("test {}: {}", u.name, u.why)
                    } else {
                        format!(
                            "inserted scan cell `{}` does not resolve in functional mode: {}",
                            u.name, u.why
                        )
                    },
                )
                .with_payload(serde_json::json!({ "cell": u.name }))
            })
            .collect());
    }
    Ok(Some(TestMode {
        consts: mode.net_consts.iter().map(|&(n, b)| (n.raw(), b)).collect(),
        cells: mode
            .const_cells
            .iter()
            .map(|(i, o)| (i.raw(), o.iter().map(|&(n, b)| (n.raw(), b)).collect()))
            .collect(),
        ports: mode.test_ports.iter().map(|p| p.raw()).collect(),
    }))
}

/// Builds the Bit IR of the design below `top`.
///
/// Each module reachable from `top` becomes a Bit IR module of the same name. A flop, latch or
/// clock gate becomes an element called after the instance (see the module documentation), a
/// combinational cell becomes logic, and a cell kept as it is a fixed cell, so
/// `sc_bit::name_key` pairs the result with the Bit IR the netlist was written from. With
/// `flatten` the hierarchy is joined into one module named like `top`: the names of elements
/// and cells are the instance names joined with `/`, and `sc_bit::name_key_in` of the leaf with
/// the same path gives the same keys.
///
/// # Errors
/// `SYN0514` for a cell that cannot be read, `SYN0515` for a net, pin or port with no driver,
/// `SYN0516` for a net with several drivers (a constant net included), `SYN0517` for a
/// combinational loop, `SYN0520` to `SYN0525`, `SYN0540` and `SYN0541` for a construct the Bit IR cannot hold, `SYN0507`
/// when the design holds no library set, and the errors of the Bit IR builders (`BIT0002` at the
/// node limit).
pub fn import(
    d: &Design,
    top: ModuleId,
    flatten: bool,
) -> Result<(BitIr, BModuleId), Vec<Diagnostic>> {
    import_counted(d, top, flatten, sc_bit::Probes::default())
}

/// As [`import`], with the work counters `probes` set on the Bit IR it builds, so a test reads
/// the rows the import visited.
///
/// # Errors
/// As [`import`].
pub fn import_counted(
    d: &Design,
    top: ModuleId,
    flatten: bool,
    probes: sc_bit::Probes,
) -> Result<(BitIr, BModuleId), Vec<Diagnostic>> {
    import_one(d, top, flatten, (None, None), false, probes)
        .map(|(ir, m, _, _)| (ir, m))
        .map_err(|e| vec![e])
}

fn import_one(
    d: &Design,
    top: ModuleId,
    flatten: bool,
    (hints, test): (Option<&Hints>, Option<&TestMode>),
    keep_nets: bool,
    probes: sc_bit::Probes,
) -> Res<(BitIr, BModuleId, NetLits, Vec<SharedPort>)> {
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        ));
    };
    let mut imp = Imp {
        hints,
        d,
        libs,
        ix: Index::new(d),
        flatten,
        ir: {
            let mut ir = BitIr::new();
            ir.set_probes(probes);
            ir
        },
        combs: BTreeMap::new(),
        seqs: BTreeMap::new(),
        tris: BTreeMap::new(),
        ports: BTreeMap::new(),
        aliases: BTreeMap::new(),
        origins: super::copies::copy_origins(d),
        built: BTreeMap::new(),
        active: BTreeSet::new(),
        holders: Vec::new(),
        nets: keep_nets.then(BTreeMap::new),
        test,
        ignored: BTreeMap::new(),
        shared: Vec::new(),
    };
    let bm = imp.module(top)?;
    imp.ir.resolve_placeholders(&imp.holders)?;
    Ok((imp.ir, bm, imp.nets.unwrap_or_default(), imp.shared))
}

impl Imp<'_> {
    /// Whether the instance `name` of module `module` is named like a gate of the writer: a bare
    /// `g<k>`, or, with the hints of the Bit IR at hand, `<scope path>/g<k>` where the path is
    /// a scope of the module's scope tree. Without hints a name with a path is no gate, so a
    /// cell of the RTL called `u0/g3` stays a fixed cell.
    fn is_gate_inst(&self, module: &str, name: &str) -> bool {
        if is_gate_name(name) {
            return true;
        }
        let Some(hint) = self.hints.and_then(|h| h.modules.get(module)) else {
            return false;
        };
        let (scope, leaf) = hier_name::split_leaf(name);
        is_gate_name(leaf) && scope.is_some_and(|s| hint.scopes.contains(s))
    }

    fn mname(&self, m: ModuleId) -> String {
        self.d.name(*self.d.modules.name.get(m.raw())).to_owned()
    }

    fn net_text(&self, n: NetId) -> String {
        let name = self.d.net_name(n);
        match self.d.nets.bit_of(n) {
            Some(b) => format!("{name}[{b}]"),
            None => name.into_owned(),
        }
    }

    /// The ports of a module: inputs and outputs in the order of the first appearance of the
    /// name, the bits of a name ascending.
    fn ports_of(&mut self, dm: ModuleId) -> Res<Arc<Vec<PortRow>>> {
        if let Some(p) = self.ports.get(&dm.raw()) {
            return Ok(Arc::clone(p));
        }
        let d = self.d;
        let mut order: BTreeMap<String, usize> = BTreeMap::new();
        let mut rows: Vec<(usize, PortRow)> = Vec::new();
        let mut ignored: Vec<PortRow> = Vec::new();
        for &p in &self.ix.ports[dm.index()] {
            let id = sc_core::id::PortId::new(p);
            let name = d.name(*d.ports.name.get(p)).to_owned();
            let bit = d.ports.bit_of(id);
            let dir = *d.ports.dir.get(p);
            let bit_u32 = match bit {
                None => 0,
                Some(b) => u32::try_from(b).map_err(|_| {
                    Diagnostic::new(
                        SYN0520,
                        format!(
                            "module {}: port {name}[{b}] has a negative bit index",
                            self.mname(dm)
                        ),
                    )
                })?,
            };
            let next = order.len();
            let first = *order.entry(name.clone()).or_insert(next);
            // A port of test signals that the Bit IR lacks is left out.
            if self.test.is_some_and(|t| t.ports.contains(&p))
                && dir != PortDir::Inout
                && self.gold_ports(dm).is_some_and(|g| {
                    !g.iter().any(|(n, b, gd)| {
                        *n == name
                            && *b == bit_u32
                            && (*gd == BitPortDir::In) == (dir == PortDir::Input)
                    })
                })
            {
                ignored.push(PortRow {
                    name,
                    bit,
                    bit_u32,
                    dir,
                    net: d.ports.net_of(id),
                });
                continue;
            }
            // A functional constant on a port that the Bit IR has: the golden side must hold it
            // too.
            if dir == PortDir::Input
                && let Some(value) = d
                    .ports
                    .net_of(id)
                    .and_then(|n| self.test.and_then(|t| t.consts.get(&n.raw()).copied()))
                && let Some(module) = self.gold_name(dm)
                && self.gold_ports(dm).is_some_and(|g| {
                    g.iter()
                        .any(|(n, b, gd)| *n == name && *b == bit_u32 && *gd == BitPortDir::In)
                })
            {
                self.shared.push(SharedPort {
                    module,
                    port: name.clone(),
                    bit: bit_u32,
                    value,
                });
            }
            rows.push((
                first,
                PortRow {
                    name,
                    bit,
                    bit_u32,
                    dir,
                    net: d.ports.net_of(id),
                },
            ));
        }
        self.take_aliases(dm, &mut rows);
        if !ignored.is_empty() {
            self.ignored.insert(dm.raw(), ignored);
        }
        // The order of the Bit IR the netlist was written from, when it is known; else the
        // order of the first appearance of the name and ascending bits.
        let hint_pos: Option<BTreeMap<(String, u32, bool), usize>> = self
            .hints
            .and_then(|h| h.modules.get(&self.mname(dm)))
            .map(|m| {
                m.ports
                    .iter()
                    .enumerate()
                    .map(|(i, (n, b, dir))| ((n.clone(), *b, *dir == BitPortDir::In), i))
                    .collect()
            });
        rows.sort_by_key(|(first, r)| {
            let key = (r.name.clone(), r.bit_u32, r.dir == PortDir::Input);
            let at = hint_pos
                .as_ref()
                .and_then(|h| h.get(&key))
                .copied()
                .unwrap_or(usize::MAX);
            (at, *first, r.bit_u32)
        });
        let rows = Arc::new(rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>());
        self.ports.insert(dm.raw(), Arc::clone(&rows));
        Ok(rows)
    }

    /// The name of the Bit IR module `dm` was written from, when it is known.
    fn gold_name(&self, dm: ModuleId) -> Option<String> {
        let h = self.hints?;
        let own = self.mname(dm);
        if h.modules.contains_key(&own) {
            return Some(own);
        }
        let o = self.mname(*self.origins.get(&dm.raw())?);
        h.modules.contains_key(&o).then_some(o)
    }

    /// The ports of the Bit IR module `dm` was written from, when they are known.
    fn gold_ports(&self, dm: ModuleId) -> Option<&Vec<(String, u32, BitPortDir)>> {
        let h = self.hints?;
        let own = h.modules.get(&self.mname(dm));
        let from = own.or_else(|| {
            let o = self.origins.get(&dm.raw())?;
            h.modules.get(&self.mname(*o))
        })?;
        Some(&from.ports)
    }

    /// Takes the output ports out of `rows` that the Bit IR lacks and that copy an output port
    /// it has: the net of the port and the net of that port start from the same net through
    /// buffers only (a port that the stage `buffer` punched; never a port the Bit IR has). Anything else stays, and the comparison of the ports reports it.
    fn take_aliases(&mut self, dm: ModuleId, rows: &mut Vec<(usize, PortRow)>) {
        // Only a module that has an instance: the interface of the top is the design's.
        if self.d.top == Some(dm) {
            return;
        }
        let Some(gold) = self.gold_ports(dm) else {
            return;
        };
        let in_gold = |r: &PortRow| {
            gold.iter()
                .any(|(n, b, dir)| *n == r.name && *b == r.bit_u32 && *dir == BitPortDir::Out)
        };
        let extra: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter(|(_, (_, r))| {
                r.dir == PortDir::Output
                    && r.bit.is_none()
                    && !gold.iter().any(|(n, _, _)| *n == r.name)
            })
            .map(|(i, _)| i)
            .collect();
        if extra.is_empty() {
            return;
        }
        // The input net of each buffer, by its output net.
        let d = self.d;
        let mut through: BTreeMap<u32, NetId> = BTreeMap::new();
        for &inst in &self.ix.insts[dm.index()] {
            let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
                continue;
            };
            let m = self.libs.master(c);
            if !super::scope::is_buffer(m) {
                continue;
            }
            let (mut a, mut x) = (None, None);
            for p in d.pins_of(inst) {
                let Some(net) = *d.pins.net.get(p.raw()) else {
                    continue;
                };
                let name = d.name(*d.pins.port.get(p.raw()));
                match m.pins.iter().find(|q| q.name == name).map(|q| q.direction) {
                    Some(PinDirection::Input) => a = Some(net),
                    Some(PinDirection::Output) => x = Some(net),
                    _ => {}
                }
            }
            if let (Some(a), Some(x)) = (a, x) {
                through.insert(x.raw(), a);
            }
        }
        // The net a buffer chain starts from: both nets carry the same value.
        let root = |net: Option<NetId>| -> Option<NetId> {
            let mut cur = net?;
            for _ in 0..=through.len() {
                match through.get(&cur.raw()) {
                    Some(&a) => cur = a,
                    None => return Some(cur),
                }
            }
            None
        };
        let mut found: Vec<(usize, (String, Option<i32>))> = Vec::new();
        for &i in &extra {
            let Some(r0) = root(rows[i].1.net) else {
                continue;
            };
            // A punched port is driven by a buffer; a port on the net of another port is not
            // one.
            if rows[i].1.net == Some(r0) {
                continue;
            }
            if let Some((_, t)) = rows
                .iter()
                .find(|(_, r)| r.dir == PortDir::Output && in_gold(r) && root(r.net) == Some(r0))
            {
                found.push((i, (t.name.clone(), t.bit)));
            }
        }
        let mut list = Vec::new();
        for (i, target) in &found {
            let r = &rows[*i].1;
            list.push(((r.name.clone(), r.bit), target.clone()));
        }
        let gone: BTreeSet<usize> = found.iter().map(|(i, _)| *i).collect();
        let mut k = 0;
        rows.retain(|_| {
            k += 1;
            !gone.contains(&(k - 1))
        });
        if !list.is_empty() {
            self.aliases.insert(dm.raw(), list);
        }
    }

    /// The Bit IR module for design module `dm`, built once.
    fn module(&mut self, dm: ModuleId) -> Res<BModuleId> {
        if let Some(b) = self.built.get(&dm.raw()) {
            return Ok(*b);
        }
        let bm = self.ir.add_module(&self.mname(dm));
        self.run_scope(dm, bm, "", false)?;
        self.built.insert(dm.raw(), bm);
        Ok(bm)
    }

    fn placeholder(&mut self, bm: BModuleId) -> Res<NodeId> {
        Ok(self.ir.and(bm, Lit::TRUE, Lit::TRUE, None)?.node())
    }

    fn set_driver(&self, sc: &mut Scope, net: NetId, lit: Option<Lit>, what: String) -> Res<()> {
        if let Some(v) = self.d.nets.constant_of(net) {
            return Err(Diagnostic::new(
                SYN0516,
                format!(
                    "module {}: net {} is tied to {} and is driven by {what}",
                    sc.module,
                    self.net_text(net),
                    u8::from(v)
                ),
            ));
        }
        if let Some(prev) = sc.driven.get(&net.raw()) {
            return Err(Diagnostic::new(
                SYN0516,
                format!(
                    "module {}: net {} is driven by {prev} and by {what}",
                    sc.module,
                    self.net_text(net)
                ),
            ));
        }
        sc.driven.insert(net.raw(), what);
        if let Some(l) = lit {
            sc.known.insert(net.raw(), l);
        }
        Ok(())
    }

    fn comb_of(&mut self, cell: LibCellId) -> Result<Arc<CombFn>, String> {
        let libs = self.libs;
        self.combs
            .entry(cell.raw())
            .or_insert_with(|| comb_fn(libs.master(cell)).map(Arc::new))
            .clone()
    }

    fn seq_of(&mut self, cell: LibCellId) -> Result<Arc<SeqShape>, String> {
        let libs = self.libs;
        self.seqs
            .entry(cell.raw())
            .or_insert_with(|| seq_shape(cell, libs.master(cell)).map(Arc::new))
            .clone()
    }

    fn tri_of(&mut self, cell: LibCellId) -> Option<TriShape> {
        let libs = self.libs;
        *self
            .tris
            .entry(cell.raw())
            .or_insert_with(|| tri_shape(libs.master(cell)))
    }

    /// The nets on the pins of a library cell instance, by master pin index.
    fn cell_nets(
        sc: &Scope,
        iname: &str,
        master: &Master,
        pins: &[(String, Option<i32>, Option<NetId>)],
    ) -> Res<Vec<Option<NetId>>> {
        let mut nets = vec![None; master.pins.len()];
        for (name, _, net) in pins {
            let Some(k) = master.pins.iter().position(|p| &p.name == name) else {
                return Err(Diagnostic::new(
                    SYN0521,
                    format!(
                        "module {}: instance {iname} has a pin {name}, which cell {} lacks",
                        sc.module, master.name
                    ),
                ));
            };
            nets[k] = *net;
        }
        Ok(nets)
    }

    /// Reads one module (design module `dm`) into Bit IR module `bm`. With `inline` the module
    /// is a part of the module that instantiates it: its input ports are placeholders and its
    /// outputs go back to the caller. Otherwise its ports become ports of `bm`.
    #[allow(clippy::too_many_lines, reason = "the phases of one module in order")]
    fn run_scope(
        &mut self,
        dm: ModuleId,
        bm: BModuleId,
        prefix: &str,
        inline: bool,
    ) -> Res<Inlined> {
        if !self.active.insert(dm.raw()) {
            return Err(Diagnostic::new(
                SYN0522,
                format!("module {} instantiates itself", self.mname(dm)),
            ));
        }
        let d = self.d;
        let ports = self.ports_of(dm)?;
        let mut sc = Scope {
            bm,
            module: self.mname(dm),
            prefix: prefix.to_owned(),
            known: BTreeMap::new(),
            gates: Vec::new(),
            gate_of: BTreeMap::new(),
            tri_of: BTreeMap::new(),
            driven: BTreeMap::new(),
            wire_nets: BTreeSet::new(),
            inout_ids: BTreeMap::new(),
            wire_members: Vec::new(),
            wire_drive: BTreeMap::new(),
            made_cells: BTreeMap::new(),
            made_insts: BTreeMap::new(),
        };
        let mut inlined = Inlined {
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        // The wires: the `inout` ports of the module, and the nets that an `inout` port or pin
        // is on. The bits of such a net are on a wire: only cells and instances connect to it.
        for p in ports.iter().filter(|p| p.dir == PortDir::Inout) {
            if !inline {
                let id = self.ir.add_inout(bm, &p.name, p.bit_u32)?;
                sc.inout_ids.insert((p.name.clone(), p.bit_u32), id);
            }
            if let Some(net) = p.net {
                sc.wire_nets.insert(net.raw());
            }
        }
        for inst in self.ix.insts[dm.index()].clone() {
            for p in d.pins_of(inst) {
                let Some(net) = *d.pins.net.get(p.raw()) else {
                    continue;
                };
                let (name, bit) = (d.name(*d.pins.port.get(p.raw())), d.pins.bit_of(p));
                let inout = match *d.insts.master.get(inst.raw()) {
                    MasterRef::LibCell(cell) => self.libs.master(cell).pins.iter().any(|q| {
                        q.name == name
                            && q.direction == PinDirection::Inout
                            && !matches!(q.use_, PinUse::Power | PinUse::Ground)
                    }),
                    MasterRef::Module(cm) => self
                        .ports_of(cm)?
                        .iter()
                        .any(|q| q.dir == PortDir::Inout && q.name == name && q.bit == bit),
                };
                if inout {
                    sc.wire_nets.insert(net.raw());
                }
            }
        }
        if self.flatten && !sc.wire_nets.is_empty() {
            return Err(Diagnostic::new(
                SYN0541,
                format!(
                    "module {}: the import that flattens the hierarchy has no form for the wires of the module",
                    sc.module
                ),
            ));
        }

        for p in ports.iter().filter(|p| p.dir == PortDir::Input) {
            let lit = if inline {
                let ph = self.placeholder(bm)?;
                inlined.inputs.push(((p.name.clone(), p.bit), ph));
                Lit::new(ph, false)
            } else {
                self.ir.add_input(bm, &p.name, p.bit_u32)?
            };
            if let Some(net) = p.net
                && sc.wire_nets.contains(&net.raw())
            {
                return Err(Diagnostic::new(
                    SYN0540,
                    format!(
                        "module {}: the input port {} is on the net {} of a wire",
                        sc.module,
                        port_text(&p.name, p.bit),
                        self.net_text(net)
                    ),
                ));
            }
            if let Some(net) = p.net {
                let what = format!("input port {}", p.name);
                // A port that is constant in functional mode reads as the constant; the Bit IR
                // module keeps the port, so an instance still connects to it.
                let lit = match self.test.and_then(|t| t.consts.get(&net.raw())) {
                    Some(true) => Lit::TRUE,
                    Some(false) => Lit::FALSE,
                    None => lit,
                };
                self.set_driver(&mut sc, net, Some(lit), what)?;
            }
        }

        // The test ports the Bit IR lacks: an input reads as its constant (0 for scan data).
        for p in self
            .ignored
            .get(&dm.raw())
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter(|p| p.dir == PortDir::Input)
        {
            if let Some(net) = p.net {
                let v = self
                    .test
                    .and_then(|t| t.consts.get(&net.raw()))
                    .copied()
                    .unwrap_or(false);
                let lit = if v { Lit::TRUE } else { Lit::FALSE };
                let what = format!("input port {}", p.name);
                self.set_driver(&mut sc, net, Some(lit), what)?;
            }
        }

        // Phase 1: what each instance is, and the nets its outputs drive.
        let mut seq_work: Vec<SeqWork> = Vec::new();
        let mut fixed_work: Vec<FixedWork> = Vec::new();
        let mut inst_work: Vec<InstWork> = Vec::new();
        let mut tri_work: Vec<TriWork> = Vec::new();
        let mut inline_ins: Vec<(NodeId, Option<NetId>, String)> = Vec::new();
        let insts = self.ix.insts[dm.index()].clone();
        for inst in insts {
            let iname = d.inst_name(inst).into_owned();
            let pins: Vec<(String, Option<i32>, Option<NetId>)> = d
                .pins_of(inst)
                .into_iter()
                .map(|p| {
                    (
                        d.name(*d.pins.port.get(p.raw())).to_owned(),
                        d.pins.bit_of(p),
                        *d.pins.net.get(p.raw()),
                    )
                })
                .collect();
            match *d.insts.master.get(inst.raw()) {
                MasterRef::Module(cm) => {
                    let cports = self.ports_of(cm)?;
                    let alias = self.aliases.get(&cm.raw()).cloned().unwrap_or_default();
                    let known: BTreeSet<(String, Option<i32>)> = cports
                        .iter()
                        .map(|p| (p.name.clone(), p.bit))
                        .chain(alias.iter().map(|(q, _)| q.clone()))
                        .chain(
                            self.ignored
                                .get(&cm.raw())
                                .into_iter()
                                .flatten()
                                .map(|p| (p.name.clone(), p.bit)),
                        )
                        .collect();
                    let pinmap: BTreeMap<(String, Option<i32>), Option<NetId>> =
                        pins.into_iter().map(|(n, b, net)| ((n, b), net)).collect();
                    if let Some(extra) = pinmap.keys().find(|k| !known.contains(*k)) {
                        return Err(Diagnostic::new(
                            SYN0521,
                            format!(
                                "module {}: instance {iname} has a pin {}, which module {} lacks",
                                sc.module,
                                pin_text(extra),
                                self.mname(cm)
                            ),
                        ));
                    }
                    if self.flatten {
                        let path = sc_core::hier_name::scope_prefix(prefix, &iname);
                        let out = self.run_scope(cm, bm, &path, true)?;
                        for (key, ph) in out.inputs {
                            let net = pinmap.get(&key).copied().flatten();
                            let what = format!("instance {iname} pin {}", pin_text(&key));
                            inline_ins.push((ph, net, what));
                        }
                        let by_key: BTreeMap<(String, Option<i32>), Lit> =
                            out.outputs.iter().cloned().collect();
                        for (key, lit) in out.outputs {
                            if let Some(Some(net)) = pinmap.get(&key) {
                                let what = format!("instance {iname} pin {}", pin_text(&key));
                                self.set_driver(&mut sc, *net, Some(lit), what)?;
                            }
                        }
                        for (q, t) in &alias {
                            if let (Some(Some(net)), Some(&lit)) = (pinmap.get(q), by_key.get(t)) {
                                let what = format!("instance {iname} pin {}", pin_text(q));
                                self.set_driver(&mut sc, *net, Some(lit), what)?;
                            }
                        }
                    } else {
                        let callee = self.module(cm)?;
                        for p in cports.iter().filter(|p| p.dir == PortDir::Inout) {
                            let key = (p.name.clone(), p.bit);
                            if let Some(Some(net)) = pinmap.get(&key) {
                                sc.wire_members
                                    .push((net.raw(), Member::InstPin(iname.clone(), callee, key)));
                            }
                        }
                        let mut outs = Vec::new();
                        let mut out_keys = Vec::new();
                        let mut ph_of: BTreeMap<(String, Option<i32>), NodeId> = BTreeMap::new();
                        for p in cports.iter().filter(|p| p.dir == PortDir::Output) {
                            let ph = self.placeholder(bm)?;
                            outs.push(ph);
                            out_keys.push((p.name.clone(), p.bit));
                            ph_of.insert((p.name.clone(), p.bit), ph);
                            if let Some(Some(net)) = pinmap.get(&(p.name.clone(), p.bit)) {
                                let what = format!(
                                    "instance {iname} pin {}",
                                    pin_text(&(p.name.clone(), p.bit))
                                );
                                self.set_driver(&mut sc, *net, Some(Lit::new(ph, false)), what)?;
                            }
                        }
                        for (q, t) in &alias {
                            if let (Some(Some(net)), Some(&ph)) = (pinmap.get(q), ph_of.get(t)) {
                                let what = format!("instance {iname} pin {}", pin_text(q));
                                self.set_driver(&mut sc, *net, Some(Lit::new(ph, false)), what)?;
                            }
                        }
                        let ins = cports
                            .iter()
                            .filter(|p| p.dir == PortDir::Input)
                            .map(|p| (p.name.clone(), p.bit))
                            .collect();
                        inst_work.push(InstWork {
                            name: iname,
                            callee,
                            ins,
                            out_keys,
                            pins: pinmap,
                            outs,
                        });
                    }
                }
                MasterRef::LibCell(cell) => {
                    let master = self.libs.master(cell);
                    let nets = Self::cell_nets(&sc, &iname, master, &pins)?;
                    let is_seq = master.seq.is_some();
                    // With the Bit IR at hand, a cell of the RTL is known by its name; else the
                    // names the writer makes decide.
                    let rtl = self
                        .hints
                        .and_then(|h| h.modules.get(&sc.module))
                        .is_some_and(|m| m.fixed.contains(&iname));
                    // A buffer on a hierarchy pin that the Bit IR it is compared with does not
                    // hold as a cell: it is the buffer of its library function.
                    let pin_buffer =
                        !is_seq && !rtl && self.hints.is_some_and(|h| h.pin_cells.contains(&iname));
                    let element = if is_seq && !rtl {
                        element_name(&iname)
                    } else {
                        None
                    };
                    let tri = if !is_seq && !rtl && is_tri_name(&iname) {
                        self.tri_of(cell)
                    } else {
                        None
                    };
                    // Logic never touches a wire: a gate, a flop, a latch, a clock gate, a
                    // tie or a three-state cell on such a net is tri-state logic.
                    let logic = element.is_some()
                        || (!rtl && tie_outputs(master).is_some())
                        || tri.is_some()
                        || (!is_seq
                            && !rtl
                            && (pin_buffer
                                || self.is_gate_inst(&sc.module, &iname)
                                || is_scan_mux_name(&iname)));
                    if logic
                        && let Some((_, _, Some(net))) = pins
                            .iter()
                            .find(|(_, _, n)| n.is_some_and(|n| sc.wire_nets.contains(&n.raw())))
                    {
                        return Err(Diagnostic::new(
                            SYN0540,
                            format!(
                                "module {}: instance {iname} (cell {}) is logic on the net {} of a wire",
                                sc.module,
                                master.name,
                                self.net_text(*net)
                            ),
                        ));
                    }
                    if let Some(elem) = element {
                        let shape = self
                            .seq_of(cell)
                            .map_err(|why| unreadable(&sc, &iname, master, &why))?;
                        let q = match &*shape {
                            SeqShape::Flop(s) => s.q,
                            SeqShape::Latch(s) => s.q,
                            SeqShape::Clock(s) => s.cg.out,
                        };
                        let qn_pin = match &*shape {
                            SeqShape::Flop(s) => s.qn,
                            _ => None,
                        };
                        let outs: Vec<u16> = std::iter::once(q).chain(qn_pin).collect();
                        check_pins(&sc, &iname, master, &nets, &outs)?;
                        let qnph = match qn_pin.and_then(|p| nets[usize::from(p)]) {
                            Some(net) => {
                                let ph = self.placeholder(bm)?;
                                let what = format!(
                                    "instance {iname} pin {}",
                                    master.pins[usize::from(qn_pin.unwrap_or(q))].name
                                );
                                self.set_driver(&mut sc, net, Some(Lit::new(ph, false)), what)?;
                                Some(ph)
                            }
                            None => None,
                        };
                        let qph = match nets[usize::from(q)] {
                            Some(net) => {
                                let ph = self.placeholder(bm)?;
                                let what = format!(
                                    "instance {iname} pin {}",
                                    master.pins[usize::from(q)].name
                                );
                                self.set_driver(&mut sc, net, Some(Lit::new(ph, false)), what)?;
                                Some(ph)
                            }
                            None => None,
                        };
                        seq_work.push(SeqWork {
                            name: elem,
                            inst: iname,
                            cell,
                            shape,
                            nets,
                            q: qph,
                            qn: qnph,
                        });
                    } else if !rtl && let Some(outs) = tie_outputs(master) {
                        // A tie cell of the stage `ties` is a constant: its nets are the
                        // constants of the Bit IR, which has no tie cells.
                        for (k, value) in outs {
                            if let Some(net) = nets[k] {
                                let what = format!("instance {iname} pin {}", master.pins[k].name);
                                let lit = if value { Lit::TRUE } else { Lit::FALSE };
                                self.set_driver(&mut sc, net, Some(lit), what)?;
                            }
                        }
                    } else if let Some(shape) = tri {
                        check_pins(&sc, &iname, master, &nets, &[shape.out])?;
                        if let Some(net) = nets[usize::from(shape.out)] {
                            let what = format!(
                                "instance {iname} pin {}",
                                master.pins[usize::from(shape.out)].name
                            );
                            self.set_driver(&mut sc, net, None, what)?;
                            sc.tri_of.insert(net.raw(), tri_work.len());
                        }
                        tri_work.push(TriWork {
                            inst: iname,
                            cell,
                            shape,
                            nets,
                        });
                    } else if !is_seq
                        && !rtl
                        && (pin_buffer
                            || self.is_gate_inst(&sc.module, &iname)
                            || is_scan_mux_name(&iname))
                    {
                        let cf = self
                            .comb_of(cell)
                            .map_err(|why| unreadable(&sc, &iname, master, &why))?;
                        let out_pins: Vec<u16> = cf.outs.iter().map(|o| o.pin).collect();
                        check_pins(&sc, &iname, master, &nets, &out_pins)?;
                        // An output that is not connected is open: nothing reads it.
                        let gi = sc.gates.len();
                        for (oi, o) in cf.outs.iter().enumerate() {
                            if let Some(net) = nets[usize::from(o.pin)] {
                                let what = format!(
                                    "instance {iname} pin {}",
                                    master.pins[usize::from(o.pin)].name
                                );
                                self.set_driver(&mut sc, net, None, what)?;
                                sc.gate_of.insert(net.raw(), (gi, oi));
                            }
                        }
                        sc.gates.push(GateDef {
                            f: cf,
                            nets: nets.clone(),
                        });
                    } else if !rtl
                        && let Some(outs) = self.test.and_then(|t| t.cells.get(&inst.raw()))
                    {
                        // A cell that only the functional constants make constant (a buffer on
                        // the scan enable): its outputs are the constants, as with a tie cell.
                        for &(net, value) in outs {
                            let what = format!("instance {iname} (cell {})", master.name);
                            let lit = if value { Lit::TRUE } else { Lit::FALSE };
                            self.set_driver(&mut sc, NetId::new(net), Some(lit), what)?;
                        }
                    } else {
                        let mut outs = Vec::new();
                        for (k, p) in master.pins.iter().enumerate() {
                            let Some(net) = nets[k] else { continue };
                            let on_wire = sc.wire_nets.contains(&net.raw());
                            match p.direction {
                                PinDirection::Input => {
                                    if on_wire {
                                        // A load: its place among the connected inputs.
                                        let at = master.pins[..k]
                                            .iter()
                                            .enumerate()
                                            .filter(|(j, q)| {
                                                q.direction == PinDirection::Input
                                                    && nets[*j].is_some()
                                            })
                                            .count();
                                        sc.wire_members.push((
                                            net.raw(),
                                            Member::Load(
                                                iname.clone(),
                                                u32::try_from(at).unwrap_or(u32::MAX),
                                            ),
                                        ));
                                    }
                                }
                                PinDirection::Output => {
                                    let ph = self.placeholder(bm)?;
                                    let what = format!("instance {iname} pin {}", p.name);
                                    self.set_driver(&mut sc, net, Some(Lit::new(ph, false)), what)?;
                                    // Pins are numbered by the master; `u16` holds them.
                                    outs.push((u16::try_from(k).unwrap_or(u16::MAX), ph));
                                }
                                // The supply pins of a cell can be connected; they carry no signal.
                                PinDirection::Inout | PinDirection::Internal
                                    if matches!(p.use_, PinUse::Power | PinUse::Ground) => {}
                                PinDirection::Inout => {
                                    sc.wire_members.push((
                                        net.raw(),
                                        Member::CellPin(
                                            iname.clone(),
                                            u16::try_from(k).unwrap_or(u16::MAX),
                                        ),
                                    ));
                                }
                                PinDirection::Internal => {
                                    return Err(Diagnostic::new(
                                        SYN0525,
                                        format!(
                                            "module {}: pin {} of instance {iname} (cell {}) is neither an input nor an output",
                                            sc.module, p.name, master.name
                                        ),
                                    ));
                                }
                            }
                        }
                        fixed_work.push(FixedWork {
                            name: iname,
                            cell,
                            nets,
                            outs,
                        });
                    }
                }
            }
        }

        // Phase 2: the elements, the cells kept as they are, the instances, in design order.
        for w in seq_work {
            self.make_seq(&mut sc, &w)?;
        }
        for w in fixed_work {
            self.make_fixed(&mut sc, &w)?;
        }
        for w in inst_work {
            self.make_inst(&mut sc, &w)?;
        }
        for (ph, net, what) in inline_ins {
            let Some(net) = net else {
                return Err(Diagnostic::new(
                    SYN0515,
                    format!("module {}: {what} is not connected", sc.module),
                ));
            };
            let l = self.lit_of(&mut sc, net)?;
            self.holders.push((ph, l));
        }

        // Phase 3: the outputs.
        for p in ports.iter().filter(|p| p.dir == PortDir::Output) {
            let Some(net) = p.net else {
                return Err(Diagnostic::new(
                    SYN0515,
                    format!(
                        "module {}: output port {} is not connected",
                        sc.module,
                        port_text(&p.name, p.bit)
                    ),
                ));
            };
            if let Some(&k) = sc.tri_of.get(&net.raw()) {
                if inline {
                    return Err(Diagnostic::new(
                        SYN0524,
                        format!(
                            "module {}: port {} is driven by a three-state cell, and the module is flattened into its parent",
                            sc.module,
                            port_text(&p.name, p.bit)
                        ),
                    ));
                }
                let (cell, shape, nets, inst) = {
                    let w = &tri_work[k];
                    (w.cell, w.shape, w.nets.clone(), w.inst.clone())
                };
                let pin_lit = |imp: &mut Self, sc: &mut Scope, pin: u16, what: &str| -> Res<Lit> {
                    match nets.get(usize::from(pin)).copied().flatten() {
                        Some(n) => imp.lit_of(sc, n),
                        None => Err(Diagnostic::new(
                            SYN0515,
                            format!(
                                "module {}: instance {inst} has no net on its {what} pin",
                                sc.module
                            ),
                        )),
                    }
                };
                let data = pin_lit(self, &mut sc, shape.data, "data")?;
                let en = pin_lit(self, &mut sc, shape.en, "enable")?;
                let en = if shape.en_high { en } else { en.not() };
                self.ir
                    .add_tri_output(bm, &p.name, p.bit_u32, en, data, cell)?;
            } else {
                let l = self.lit_of(&mut sc, net)?;
                if inline {
                    inlined.outputs.push(((p.name.clone(), p.bit), l));
                } else {
                    self.ir.add_output(bm, &p.name, p.bit_u32, l)?;
                }
            }
        }
        self.build_wires(&sc, &ports)?;
        self.active.remove(&dm.raw());
        if !inline && let Some(nets) = self.nets.as_mut() {
            nets.insert(bm.raw(), std::mem::take(&mut sc.known));
        }
        Ok(inlined)
    }

    /// The wires of a module, one for each net that an `inout` port or pin is on, in net order
    /// (the order the writer made them): named after the net, with the ports first, then the
    /// pins in design order, the driver and the loads.
    fn build_wires(&mut self, sc: &Scope, ports: &[PortRow]) -> Res<()> {
        use sc_bit::WireMember;
        // One index of the ports and of the members by net, and one of the inout ports of each
        // callee, so a net costs its own members and not a pass over all of them.
        let mut ports_by_net: BTreeMap<u32, Vec<&PortRow>> = BTreeMap::new();
        for p in ports.iter().filter(|p| p.dir == PortDir::Inout) {
            self.ir.note_visits(1);
            if let Some(n) = p.net {
                ports_by_net.entry(n.raw()).or_default().push(p);
            }
        }
        let mut members_by_net: BTreeMap<u32, Vec<&Member>> = BTreeMap::new();
        for (k, m) in &sc.wire_members {
            self.ir.note_visits(1);
            members_by_net.entry(*k).or_default().push(m);
        }
        let mut inouts: BTreeMap<u32, BTreeMap<(String, u32), sc_bit::BPortId>> = BTreeMap::new();
        for &net in &sc.wire_nets {
            let n = NetId::new(net);
            let mut members: Vec<(u8, WireMember)> = Vec::new();
            for p in ports_by_net.get(&net).into_iter().flatten() {
                self.ir.note_visits(1);
                if let Some(id) = sc.inout_ids.get(&(p.name.clone(), p.bit_u32)) {
                    members.push((0, WireMember::Port(*id)));
                }
            }
            for m in members_by_net.get(&net).into_iter().flatten().copied() {
                self.ir.note_visits(1);
                let lost = |what: &str| {
                    Diagnostic::new(
                        SYN0515,
                        format!("module {}: {what} was not made", sc.module),
                    )
                };
                match m {
                    Member::CellPin(inst, pin) => {
                        let cell = *sc.made_cells.get(inst).ok_or_else(|| lost(inst))?;
                        members.push((1, WireMember::CellPin { cell, pin: *pin }));
                    }
                    Member::InstPin(inst, callee, key) => {
                        let i = *sc.made_insts.get(inst).ok_or_else(|| lost(inst))?;
                        let bit = u32::try_from(key.1.unwrap_or(0)).unwrap_or(0);
                        let index = inouts.entry(callee.raw()).or_insert_with(|| {
                            self.ir
                                .inouts_of(*callee)
                                .into_iter()
                                .map(|x| {
                                    let info = self.ir.port_info(x);
                                    ((self.ir.str(info.name).to_owned(), info.bit), x)
                                })
                                .collect()
                        });
                        let port = *index
                            .get(&(key.0.clone(), bit))
                            .ok_or_else(|| lost(&key.0))?;
                        members.push((1, WireMember::InstPin { inst: i, port }));
                    }
                    Member::Load(inst, input) => {
                        let cell = *sc.made_cells.get(inst).ok_or_else(|| lost(inst))?;
                        members.push((
                            3,
                            WireMember::Load {
                                cell,
                                input: *input,
                            },
                        ));
                    }
                }
            }
            if let Some(node) = sc.wire_drive.get(&net) {
                members.push((2, WireMember::Drive(*node)));
            }
            members.sort_by_key(|(rank, _)| *rank);
            let list: Vec<WireMember> = members.into_iter().map(|(_, m)| m).collect();
            self.ir.add_wire(sc.bm, &self.net_text(n), &list)?;
        }
        Ok(())
    }

    /// The pin lit of a connected pin, or `SYN0515` for a pin with no net.
    fn pin_lit(
        &mut self,
        sc: &mut Scope,
        inst: &str,
        master: &Master,
        nets: &[Option<NetId>],
        pin: u16,
    ) -> Res<Lit> {
        match nets.get(usize::from(pin)).copied().flatten() {
            Some(n) => self.lit_of(sc, n),
            None => Err(Diagnostic::new(
                SYN0515,
                format!(
                    "module {}: pin {} of instance {inst} (cell {}) is not connected",
                    sc.module,
                    master.pins[usize::from(pin)].name,
                    master.name
                ),
            )),
        }
    }

    fn make_seq(&mut self, sc: &mut Scope, w: &SeqWork) -> Res<()> {
        let libs = self.libs;
        let master = libs.master(w.cell);
        let name = format!("{}{}", sc.prefix, w.name);
        let bm = sc.bm;
        let drive = |l: Lit, lv: Level| if lv.high { l } else { l.not() };
        let q = match &*w.shape {
            SeqShape::Flop(s) => {
                let clk = self.pin_lit(sc, &w.inst, master, &w.nets, s.clk.pin)?;
                let clk = drive(clk, s.clk);
                let ctl = |imp: &mut Self, sc: &mut Scope, lv: Option<Level>| -> Res<Option<Lit>> {
                    let Some(lv) = lv else { return Ok(None) };
                    let l = imp.pin_lit(sc, &w.inst, master, &w.nets, lv.pin)?;
                    let a = drive(l, lv);
                    Ok((a != Lit::FALSE).then_some(a))
                };
                let clear = ctl(self, sc, s.clear)?;
                let preset = ctl(self, sc, s.preset)?;
                let async_ctrl = match (clear, preset) {
                    (None, None) => None,
                    (Some(c), None) => Some((c, SetReset::Reset)),
                    (None, Some(p)) => Some((p, SetReset::Set)),
                    (Some(_), Some(_)) => {
                        return Err(unreadable(
                            sc,
                            &w.inst,
                            master,
                            "its clear and its preset can both be active, and a flop of the Bit IR has one asynchronous control",
                        ));
                    }
                };
                let d = self.pin_lit(sc, &w.inst, master, &w.nets, s.sync.d)?;
                let d = if s.sync.d_high { d } else { d.not() };
                let en = match s.sync.en {
                    Some(lv) => Some(drive(
                        self.pin_lit(sc, &w.inst, master, &w.nets, lv.pin)?,
                        lv,
                    )),
                    None => None,
                };
                // A control under the enable acts while both are active: the flop of the Bit
                // IR takes its synchronous control before the enable.
                let sync_ctrl = match s.sync.ctl {
                    Some(c) => {
                        let a = ctl(self, sc, Some(c.level))?;
                        match (a, en) {
                            (None, _) => None,
                            (Some(a), Some(e)) if c.en_first => Some((self.and(bm, a, e)?, c.kind)),
                            (Some(a), _) => Some((a, c.kind)),
                        }
                    }
                    None => None,
                };
                // A scan cell reads as its plain flop while the scan enable holds its inactive
                // value; a live enable is a flop the Bit IR cannot hold.
                if let Some(sp) = s.scan {
                    let se = self.pin_lit(sc, &w.inst, master, &w.nets, sp.se.pin)?;
                    let inactive = if sp.se.high { Lit::FALSE } else { Lit::TRUE };
                    if se != inactive {
                        return Err(unreadable(
                            sc,
                            &w.inst,
                            master,
                            &format!(
                                "its scan enable pin {} is not held at its inactive value {}, so the cell shifts and is no plain flop",
                                master.pins[usize::from(sp.se.pin)].name,
                                u8::from(inactive == Lit::TRUE)
                            ),
                        ));
                    }
                }
                let spec = DffSpec {
                    clk,
                    d,
                    en,
                    async_ctrl,
                    sync_ctrl,
                };
                self.ir.dff(bm, spec, &name, None)?.1
            }
            SeqShape::Latch(s) => {
                let g = self.pin_lit(sc, &w.inst, master, &w.nets, s.gate.pin)?;
                let d = self.pin_lit(sc, &w.inst, master, &w.nets, s.d)?;
                self.ir.latch(bm, drive(g, s.gate), d, &name, None)?.1
            }
            SeqShape::Clock(s) => {
                let clk = self.pin_lit(sc, &w.inst, master, &w.nets, s.cg.clock)?;
                let en = self.pin_lit(sc, &w.inst, master, &w.nets, s.cg.enable)?;
                let te = match s.cg.test_pin {
                    Some(t) => self.pin_lit(sc, &w.inst, master, &w.nets, t)?,
                    None => Lit::FALSE,
                };
                self.ir.clock_gate(bm, clk, en, te, &name, None)?.1
            }
        };
        if let Some(ph) = w.q {
            self.holders.push((ph, q));
        }
        // The complement output of a flop is the stored value negated.
        if let Some(ph) = w.qn {
            self.holders.push((ph, q.not()));
        }
        Ok(())
    }

    fn make_fixed(&mut self, sc: &mut Scope, w: &FixedWork) -> Res<()> {
        let libs = self.libs;
        let master = libs.master(w.cell);
        let mut ins = Vec::new();
        for (k, p) in master.pins.iter().enumerate() {
            if p.direction != PinDirection::Input {
                continue;
            }
            let Some(net) = w.nets[k] else { continue };
            // A load reads its wire; the input of the cell holds the placeholder 0.
            let l = if sc.wire_nets.contains(&net.raw()) {
                Lit::FALSE
            } else {
                self.lit_of(sc, net)?
            };
            ins.push((u16::try_from(k).unwrap_or(u16::MAX), l));
        }
        let out_pins: Vec<u16> = w.outs.iter().map(|o| o.0).collect();
        let name = format!("{}{}", sc.prefix, w.name);
        let (id, lits) = self
            .ir
            .fixed_cell(sc.bm, w.cell, &name, &ins, &out_pins, None)?;
        sc.made_cells.insert(w.name.clone(), id);
        for ((pin, ph), l) in w.outs.iter().zip(lits) {
            if let Some(Some(net)) = w.nets.get(usize::from(*pin))
                && sc.wire_nets.contains(&net.raw())
            {
                sc.wire_drive.insert(net.raw(), l.node());
            }
            self.holders.push((*ph, l));
        }
        Ok(())
    }

    fn make_inst(&mut self, sc: &mut Scope, w: &InstWork) -> Res<()> {
        let mut lits = Vec::new();
        for key in &w.ins {
            let Some(Some(net)) = w.pins.get(key) else {
                return Err(Diagnostic::new(
                    SYN0515,
                    format!(
                        "module {}: pin {} of instance {} is not connected",
                        sc.module,
                        pin_text(key),
                        w.name
                    ),
                ));
            };
            lits.push(self.lit_of(sc, *net)?);
        }
        let (id, outs) = self.ir.inst(sc.bm, w.callee, &w.name, &lits)?;
        sc.made_insts.insert(w.name.clone(), id);
        // The callee has no three-state port (`inst` refuses it), so every output port of
        // the netlist module is an output of the instance.
        debug_assert_eq!(outs.len(), w.outs.len());
        for ((ph, key), l) in w.outs.iter().zip(&w.out_keys).zip(outs) {
            if let Some(Some(net)) = w.pins.get(key)
                && sc.wire_nets.contains(&net.raw())
            {
                sc.wire_drive.insert(net.raw(), l.node());
            }
            self.holders.push((*ph, l));
        }
        Ok(())
    }

    /// The literal of a net: a constant, a known source, or the logic of the gate that drives
    /// it, built with an explicit stack; `open` holds the nets on the stack, so a net that is
    /// read by the logic that drives it is `SYN0517`.
    fn lit_of(&mut self, sc: &mut Scope, net: NetId) -> Res<Lit> {
        if let Some(v) = self.d.nets.constant_of(net) {
            return Ok(if v { Lit::TRUE } else { Lit::FALSE });
        }
        if let Some(&l) = sc.known.get(&net.raw()) {
            return Ok(l);
        }
        let mut stack = vec![net];
        let mut open: BTreeSet<u32> = BTreeSet::from([net.raw()]);
        while let Some(&n) = stack.last() {
            if sc.known.contains_key(&n.raw()) {
                stack.pop();
                open.remove(&n.raw());
                continue;
            }
            let Some(&(gi, oi)) = sc.gate_of.get(&n.raw()) else {
                return Err(if sc.wire_nets.contains(&n.raw()) {
                    Diagnostic::new(
                        SYN0540,
                        format!(
                            "module {}: net {} of a wire is read as a signal",
                            sc.module,
                            self.net_text(n)
                        ),
                    )
                } else if sc.tri_of.contains_key(&n.raw()) {
                    Diagnostic::new(
                        SYN0523,
                        format!(
                            "module {}: net {} is driven by a three-state cell and read as a signal",
                            sc.module,
                            self.net_text(n)
                        ),
                    )
                } else {
                    Diagnostic::new(
                        SYN0515,
                        format!(
                            "module {}: net {} has no driver",
                            sc.module,
                            self.net_text(n)
                        ),
                    )
                });
            };
            let f = Arc::clone(&sc.gates[gi].f);
            let out = &f.outs[oi];
            let mut lits = Vec::with_capacity(out.vars.len());
            let mut waiting = None;
            // `check_pins` found every signal input connected, and each variable of a gate is
            // one.
            for inet in out
                .vars
                .iter()
                .filter_map(|&v| sc.gates[gi].nets[usize::from(v)])
            {
                if let Some(v) = self.d.nets.constant_of(inet) {
                    lits.push(if v { Lit::TRUE } else { Lit::FALSE });
                } else if let Some(&l) = sc.known.get(&inet.raw()) {
                    lits.push(l);
                } else {
                    waiting = Some(inet);
                    break;
                }
            }
            if let Some(w) = waiting {
                if open.contains(&w.raw()) {
                    return Err(Diagnostic::new(
                        SYN0517,
                        format!(
                            "module {}: net {} is read by the logic that drives it",
                            sc.module,
                            self.net_text(w)
                        ),
                    ));
                }
                stack.push(w);
                open.insert(w.raw());
                continue;
            }
            let l = self.table(sc.bm, out.bits, lits.len(), &lits)?;
            sc.known.insert(n.raw(), l);
            stack.pop();
            open.remove(&n.raw());
        }
        Ok(sc.known[&net.raw()])
    }

    fn and(&mut self, m: BModuleId, a: Lit, b: Lit) -> Res<Lit> {
        fold_and(&mut self.ir, m, None, a, b)
    }

    /// A truth table of `n` variables, split on the highest variable.
    fn table(&mut self, m: BModuleId, bits: u64, n: usize, lits: &[Lit]) -> Res<Lit> {
        table_lit(&mut self.ir, m, None, bits, n, lits)
    }
}

/// `a & b` with the constants and equal operands folded; a new node takes the region tag `dp`.
pub(super) fn fold_and(
    ir: &mut BitIr,
    m: BModuleId,
    dp: Option<DpRegionId>,
    a: Lit,
    b: Lit,
) -> Res<Lit> {
    if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
        return Ok(Lit::FALSE);
    }
    if a == Lit::TRUE || a == b {
        return Ok(b);
    }
    if b == Lit::TRUE {
        return Ok(a);
    }
    ir.and(m, a, b, dp)
}

fn fold_or(ir: &mut BitIr, m: BModuleId, dp: Option<DpRegionId>, a: Lit, b: Lit) -> Res<Lit> {
    Ok(fold_and(ir, m, dp, a.not(), b.not())?.not())
}

fn fold_xor(ir: &mut BitIr, m: BModuleId, dp: Option<DpRegionId>, a: Lit, b: Lit) -> Res<Lit> {
    if a == b {
        return Ok(Lit::FALSE);
    }
    if a == b.not() {
        return Ok(Lit::TRUE);
    }
    if a == Lit::FALSE {
        return Ok(b);
    }
    if a == Lit::TRUE {
        return Ok(b.not());
    }
    if b == Lit::FALSE {
        return Ok(a);
    }
    if b == Lit::TRUE {
        return Ok(a.not());
    }
    ir.xor(m, a, b, dp)
}

/// The logic of a truth table of `n` variables over `lits`, split on the highest variable; the
/// nodes it makes take the region tag `dp`.
pub(super) fn table_lit(
    ir: &mut BitIr,
    m: BModuleId,
    dp: Option<DpRegionId>,
    bits: u64,
    n: usize,
    lits: &[Lit],
) -> Res<Lit> {
    let rows = 1_u32 << n;
    let mask = if rows == 64 {
        u64::MAX
    } else {
        (1_u64 << rows) - 1
    };
    let bits = bits & mask;
    if bits == 0 {
        return Ok(Lit::FALSE);
    }
    if bits == mask {
        return Ok(Lit::TRUE);
    }
    let v = n - 1;
    let half = 1_u32 << v;
    let lo = bits & ((1_u64 << half) - 1);
    let hi = bits >> half;
    let l = table_lit(ir, m, dp, lo, v, lits)?;
    let h = table_lit(ir, m, dp, hi, v, lits)?;
    if l == h {
        return Ok(l);
    }
    let s = lits[v];
    if l == Lit::FALSE {
        return fold_and(ir, m, dp, s, h);
    }
    if h == Lit::FALSE {
        return fold_and(ir, m, dp, s.not(), l);
    }
    if l == Lit::TRUE {
        return fold_or(ir, m, dp, s.not(), h);
    }
    if h == Lit::TRUE {
        return fold_or(ir, m, dp, s, l);
    }
    if h == l.not() {
        return fold_xor(ir, m, dp, s, l);
    }
    let a = fold_and(ir, m, dp, s, h)?;
    let b = fold_and(ir, m, dp, s.not(), l)?;
    fold_or(ir, m, dp, a, b)
}

fn pin_text(key: &(String, Option<i32>)) -> String {
    port_text(&key.0, key.1)
}

fn port_text(name: &str, bit: Option<i32>) -> String {
    bit.map_or(name.to_owned(), |b| format!("{name}[{b}]"))
}

/// The pins of a cell that the import turns into one thing (a gate, an element, a three-state
/// buffer): every signal input is connected, and no output but `out` is.
fn check_pins(
    sc: &Scope,
    inst: &str,
    master: &Master,
    nets: &[Option<NetId>],
    outs: &[u16],
) -> Res<()> {
    for (k, p) in master.pins.iter().enumerate() {
        match (p.direction, nets[k]) {
            (PinDirection::Input, None) if p.use_ == PinUse::Signal => {
                return Err(Diagnostic::new(
                    SYN0515,
                    format!(
                        "module {}: pin {} of instance {inst} (cell {}) is not connected",
                        sc.module, p.name, master.name
                    ),
                ));
            }
            (PinDirection::Output, Some(_)) if !outs.iter().any(|&o| usize::from(o) == k) => {
                return Err(unreadable(
                    sc,
                    inst,
                    master,
                    &format!(
                        "its output pin {} is connected, and the import reads only pin {}",
                        p.name,
                        master.pins[usize::from(outs[0])].name
                    ),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn unreadable(sc: &Scope, inst: &str, master: &Master, why: &str) -> Diagnostic {
    Diagnostic::new(
        SYN0514,
        format!(
            "module {}: the import cannot read instance {inst} of cell {}: {why}",
            sc.module, master.name
        ),
    )
}

// ---- the self-check ----------------------------------------------------------------------------

/// The cut of module `m` with every flop compared by its next-state value: the data, enable and
/// synchronous control fold into the data pin (a mapped flop has the multiplexer or not,
/// whichever is cheaper), and a constant 0 asynchronous control is left out. A clock gate is already in its latch form (`expand_clock_gates`).
/// The nodes of the fold are added to `ir`; the fold is `legalize_dff::next_state`.
fn folded_cut(ir: &mut BitIr, m: BModuleId) -> Res<Cut> {
    let cut = comb_cut(ir, m);
    let mut outputs = Vec::with_capacity(cut.outputs.len());
    let mut sink = crate::adders::BitSink::new(ir, m, None);
    for (p, l) in cut.outputs {
        let CutPoint::Seq { seq, pin } = p else {
            outputs.push((p, l));
            continue;
        };
        let info = sink.ir().seq_info(seq);
        match (info.kind, pin) {
            (sc_bit::NodeKind::Dff, SeqPin::D) => {
                let x = crate::legalize_dff::next_state(&mut sink, &info, true)?;
                outputs.push((p, x));
            }
            (sc_bit::NodeKind::Dff, SeqPin::En | SeqPin::Sync) => {}
            // An asynchronous control that is the constant 0 never acts: the mapper builds a
            // flop without one, so it has no partner in the netlist.
            (sc_bit::NodeKind::Dff, SeqPin::Async) if l == Lit::FALSE => {}
            _ => outputs.push((p, l)),
        }
    }
    Ok(Cut {
        inputs: cut.inputs,
        outputs,
    })
}

fn port_text3(p: &(String, u32, BitPortDir)) -> String {
    format!("{} bit {} ({:?})", p.0, p.1, p.2)
}

/// Compares what a name does not decide: the ports of a module, the master of each cell kept
/// as it is and the module of each instance. Names that have no partner are left to the
/// pairing of the cut points.
fn compare_structure(
    pass: Pass,
    gold: &BitIr,
    gm: BModuleId,
    imp: &BitIr,
    im: BModuleId,
    (libs, canon, members): (
        &LibSet,
        &BTreeMap<String, String>,
        &BTreeMap<String, String>,
    ),
) -> Res<()> {
    let module = gold.module_name(gm);
    let (pname, side) = (pass.name(), pass.side());
    let (gp, ip) = (port_list(gold, gm), port_list(imp, im));
    if gp != ip {
        let at = gp
            .iter()
            .zip(&ip)
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| gp.len().min(ip.len()));
        let show =
            |l: &[(String, u32, BitPortDir)]| l.get(at).map_or("no port".to_owned(), port_text3);
        return Err(Diagnostic::new(
            SYN0528,
            format!(
                "{pname}: module {module}: the {side} has {} ports and the netlist {}; port {at} is {} in the {side} and {} in the netlist",
                gp.len(),
                ip.len(),
                show(&gp),
                show(&ip)
            ),
        ));
    }
    let cells = |ir: &BitIr, m| -> BTreeMap<String, LibCellId> {
        ir.cells_of(m)
            .into_iter()
            .filter(|&c| ir.cell_kind(c) == CellKind::Fixed)
            .map(|c| (ir.str(ir.cell_name(c)).to_owned(), ir.cell_libcell(c)))
            .collect()
    };
    let (gc, ic) = (cells(gold, gm), cells(imp, im));
    for (name, cell) in &gc {
        if let Some(other) = ic.get(name)
            && other != cell
        {
            return Err(Diagnostic::new(
                SYN0526,
                format!(
                    "{pname}: module {module}: cell {name} is {} in the {side} and {} in the netlist",
                    libs.master(*cell).name,
                    libs.master(*other).name
                ),
            ));
        }
    }
    let insts = |ir: &BitIr, m| -> BTreeMap<String, String> {
        ir.insts_of(m)
            .into_iter()
            .map(|i| {
                (
                    ir.str(ir.inst_name(i)).to_owned(),
                    ir.module_name(ir.inst_callee(i)).to_owned(),
                )
            })
            .collect()
    };
    // A golden member of a merged group stands for the module of the netlist that it is
    // compared with ([`member_pairs`]).
    let gi: BTreeMap<String, String> = insts(gold, gm)
        .into_iter()
        .map(|(n, c)| {
            let c = members.get(&c).cloned().unwrap_or(c);
            (n, c)
        })
        .collect();
    // A copy that the `uniquify` stage of `synthesize` made is its origin here; the copy itself is compared
    // with the origin or checked on its own (see `compare_netlist`).
    let ii: BTreeMap<String, String> = insts(imp, im)
        .into_iter()
        .map(|(n, c)| {
            let c = canon.get(&c).cloned().unwrap_or(c);
            (n, c)
        })
        .collect();
    for (name, callee) in &gi {
        if let Some(other) = ii.get(name)
            && other != callee
        {
            return Err(Diagnostic::new(
                SYN0527,
                format!(
                    "{pname}: module {module}: instance {name} is of module {callee} in the {side} and of module {other} in the netlist"
                ),
            ));
        }
    }
    Ok(())
}

/// Imports the netlist of `design` (below its top, hierarchy kept) and compares each module
/// with the module of `gold` of the same name, paired by `sc_bit::name_key`. A register is
/// compared by its next-state value (see `folded_cut`).
///
/// The names of the cells kept as they are and the order of the ports come from `gold`, so a
/// cell of the RTL called `g0` or `x_tri` is read as the cell it is. Before the cut points are
/// paired, the ports of each module, the master of each cell kept as it is and the module of
/// each instance are compared, because a pairing key does not carry them.
///
/// This is a self-check of the mapping, never the sign-off. A failure leaves everything as it
/// was: `gold` is cloned for the fold, and the design is only read.
///
/// # Errors
/// `SYN0518` when the design has no top; the errors of [`import`]; `SYN0526`, `SYN0527` and
/// `SYN0528` for another master, another module or other ports; `CHK0001` (the pass is
/// The stage `map`, with the module, the output and a counterexample) for an output that differs;
/// `CHK0101` for a module or cut point without a partner, and the other errors of
/// `sc_check::check_comb`. An output that is not decided is not an error: it is counted in
/// [`NetlistChecked::unproved`] and reported as a warning.
pub fn check_netlist(
    gold: &BitIr,
    design: &Design,
    opts: &CheckOpts,
    job: &Job,
) -> Result<NetlistChecked, Vec<Diagnostic>> {
    check_netlist_with(gold, design, None, opts, job, &|_, _| {})
}

/// [`check_netlist`] that calls `progress(modules compared, modules)` before the first module
/// and after each one as it finishes (the modules are checked in parallel, the calls are
/// serialised, so the count only goes up). The result does not depend on `progress`.
///
/// With `cover`, the literal table of the mapping that wrote the netlist
/// (`NetlistStats::lit_nets`), each net of the netlist that the table names is a hint to the
/// check (`sc_check::check_comb_hinted`): the literal the import read for the net is asked
/// first against the literal of `gold` that the mapper wrote the net for. The hints only
/// choose what is asked first; every merge is still proved, so a wrong table costs time and
/// never changes a verdict to `Equal`. Literals of nodes that `gold` does not have (logic the
/// mapper added for registers) are left out.
///
/// # Errors
/// The errors of [`check_netlist`].
pub fn check_netlist_with(
    gold: &BitIr,
    design: &Design,
    cover: Option<&LitNets>,
    opts: &CheckOpts,
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<NetlistChecked, Vec<Diagnostic>> {
    check_netlist_units(gold, design, cover, (opts, units::UNIT_COST), job, progress)
}

/// [`check_netlist_with`] with the target of a check unit, in gates of the cones of both sides
/// (see [`units`]): the outputs of a module whose cones are above it are split into units that
/// are proved on their own, in parallel. The default is [`units::UNIT_COST`].
///
/// # Errors
/// The errors of [`check_netlist`].
pub fn check_netlist_units(
    gold: &BitIr,
    design: &Design,
    cover: Option<&LitNets>,
    (opts, unit_cost): (&CheckOpts, u64),
    job: &Job,
    progress: &dyn CheckProgress,
) -> Result<NetlistChecked, Vec<Diagnostic>> {
    compare_netlist(
        gold,
        design,
        (opts, cover, Boundaries::default(), None),
        unit_cost,
        job,
        Pass::Map,
        progress,
    )
    .map(|c| NetlistChecked {
        outputs: c.outputs,
        unproved: c.unproved,
        notes: c.notes,
    })
}

/// The module of the netlist that each golden member of a merged group is compared with
/// (`hier.mode = shared`: the lowering merged modules of equal content, and the instances of each
/// member name the survivor in the netlist), by the name of the member.
///
/// A golden module `G` that is a boundary (in `applied`) and has no module of its name in the
/// netlist is paired through its instances, top down: an instance of `G` in a golden module `P`
/// that is paired already (by name, or as a member itself), and the instance of the same name in
/// the netlist module of `P`, which names the module `S` of the netlist. `G` is then compared on
/// its own with `S`, by the same per-module compare and cut points as every module, so the check
/// does not rest on the merge: a member that is not equal to its survivor fails that compare.
/// The first pairing in the order of the walk (golden modules in ID order, then the members as
/// they are paired) wins; an instance of `G` that names another module of the netlist is
/// `SYN0527` in the compare of its parent. A member that no instance pairs stays without a
/// partner and is `CHK0101`. One pass over the instances of the paired modules.
fn member_pairs(
    gold: &BitIr,
    imp: &BitIr,
    by_name: &BTreeMap<String, BModuleId>,
    applied: &[BModuleId],
) -> BTreeMap<String, BModuleId> {
    let is_applied: BTreeSet<BModuleId> = applied.iter().copied().collect();
    let mut pair: BTreeMap<BModuleId, BModuleId> = BTreeMap::new();
    let mut queue: std::collections::VecDeque<BModuleId> = std::collections::VecDeque::new();
    for p in gold.modules() {
        if let Some(&ip) = by_name.get(gold.module_name(p)) {
            pair.insert(p, ip);
            queue.push_back(p);
        }
    }
    let mut members = BTreeMap::new();
    while let Some(p) = queue.pop_front() {
        let ip = pair[&p];
        let theirs: BTreeMap<&str, BModuleId> = imp
            .insts_of(ip)
            .into_iter()
            .map(|i| (imp.str(imp.inst_name(i)), imp.inst_callee(i)))
            .collect();
        for i in gold.insts_of(p) {
            let g = gold.inst_callee(i);
            if !is_applied.contains(&g) || pair.contains_key(&g) {
                continue;
            }
            let Some(&s) = theirs.get(gold.str(gold.inst_name(i))) else {
                continue;
            };
            pair.insert(g, s);
            members.insert(gold.module_name(g).to_owned(), s);
            queue.push_back(g);
        }
    }
    members
}

/// What [`check_netlist`] found when no output differs.
#[derive(Clone, Debug, Default)]
pub struct NetlistChecked {
    /// The outputs compared.
    pub outputs: u64,
    /// The outputs left open within the budgets (`SYN0542`): neither proved nor different.
    pub unproved: u64,
    /// The warnings of the open outputs (`CHK0002`) and the summary `SYN0542`.
    pub notes: Vec<Diagnostic>,
}

/// The copies of the netlist that the `uniquify` stage of `synthesize` made (`copy_origins`) whose name is not a
/// module of `gold` and whose origin's is: the origin's name of each, by copy name, and the
/// copies that are to be checked on their own against the module of `gold` they were copied
/// from, with the name of that module. A copy with the structure of its origin
/// (`same_structure`, linear) is not checked again: the origin is. Each copy to check comes
/// with its module of the netlist, and the module index of the design is returned when there
/// are copies.
fn copies_to_check(
    gold: &BitIr,
    design: &Design,
    by_name: &BTreeMap<String, BModuleId>,
) -> CopiesToCheck {
    let origins = super::copies::copy_origins(design);
    let mut canon = BTreeMap::new();
    let mut extra = Vec::new();
    if origins.is_empty() {
        return (canon, extra, None);
    }
    let ix = super::copies::ModIndex::new(design);
    let gold_names: BTreeSet<&str> = gold
        .modules()
        .into_iter()
        .map(|m| gold.module_name(m))
        .collect();
    let name_of = |m: ModuleId| design.name(*design.modules.name.get(m.raw())).to_owned();
    for (&c, &o) in &origins {
        let c = ModuleId::new(c);
        let (cn, on) = (name_of(c), name_of(o));
        if gold_names.contains(cn.as_str()) || !gold_names.contains(on.as_str()) {
            continue;
        }
        let Some(&im) = by_name.get(&cn) else {
            continue;
        };
        let same = by_name.contains_key(&on)
            && super::copies::same_structure(design, &ix, &origins, c, o).is_ok();
        if !same {
            extra.push((on.clone(), im, c));
        }
        canon.insert(cn, on);
    }
    (canon, extra, Some(ix))
}

/// What [`copies_to_check`] finds: the origin's name of each copy by copy name, the copies to
/// check on their own (the origin's name, the module of the import, the module of the
/// netlist) and the module index of the design.
type CopiesToCheck = (
    BTreeMap<String, String>,
    Vec<(String, BModuleId, ModuleId)>,
    Option<super::copies::ModIndex>,
);

/// The command that asks for the comparison. It names the pass in a message and decides what
/// an undecided output and a register without a partner are.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pass {
    /// The stage `map`: the Bit IR the mapper started from.
    Map,
    /// `synth.check`: the Bit IR lowered from the frozen Word IR.
    Check,
}

impl Pass {
    fn name(self) -> &'static str {
        match self {
            Pass::Map => "stage `map`",
            Pass::Check => "synth.check",
        }
    }

    /// What the netlist is compared with.
    fn side(self) -> &'static str {
        match self {
            Pass::Map => "Bit IR",
            Pass::Check => "Word IR",
        }
    }
}

/// `gold` with each shared test port read as its functional constant: the readers of the input
/// node of the port read the constant, as the netlist side reads it. `None` when there is no such
/// port. The list names each port held, `module.port = value`, in order.
///
/// A test port that only the netlist has keeps its behaviour: the import leaves it out or reads
/// it as the constant, and the golden side has nothing to hold.
fn hold_shared_ports(
    gold: &BitIr,
    shared: &[SharedPort],
) -> Result<Option<(BitIr, Vec<String>)>, Vec<Diagnostic>> {
    // One value per port: the first one, so a copy that disagrees fails the comparison.
    let mut ports: BTreeMap<(&str, &str, u32), bool> = BTreeMap::new();
    for p in shared {
        ports
            .entry((p.module.as_str(), p.port.as_str(), p.bit))
            .or_insert(p.value);
    }
    let modules: BTreeMap<&str, BModuleId> = gold
        .modules()
        .into_iter()
        .map(|m| (gold.module_name(m), m))
        .collect();
    let mut out: Option<BitIr> = None;
    let mut list = Vec::new();
    for ((module, port, bit), value) in ports {
        let Some(&gm) = modules.get(module) else {
            continue;
        };
        let Some(info) = gold
            .ports_of(gm)
            .into_iter()
            .map(|q| gold.port_info(q))
            .find(|i| i.dir == BitPortDir::In && gold.str(i.name) == port && i.bit == bit)
        else {
            continue;
        };
        let ir = out.get_or_insert_with(|| gold.clone());
        let lit = if value { Lit::TRUE } else { Lit::FALSE };
        ir.replace_uses(Lit::from_raw(info.driver), lit)
            .map_err(|e| vec![e])?;
        let name = if bit == 0 {
            port.to_owned()
        } else {
            format!("{port}[{bit}]")
        };
        list.push(format!("{module}.{name} = {}", u8::from(value)));
    }
    Ok(out.map(|g| (g, list)))
}

/// What a comparison covered.
#[derive(Clone, Debug, Default)]
pub(crate) struct Compared {
    /// The register bits that the hold step replaced by their reset value on the Word IR side.
    pub held: u64,
    /// The Houdini rounds of the hold step.
    pub hold_rounds: u32,
    /// The notes of the hold step.
    pub notes: Vec<Diagnostic>,
    /// The modules compared.
    pub modules: u32,
    /// The register bits paired.
    pub registers: u64,
    /// The outputs of the cuts paired (ports, register pins, cell and instance pins).
    pub outputs: u64,
    /// The register bits of the Word IR that the netlist lacks and nothing reads
    /// ([`drop_unread`]); always 0 for [`Pass::Map`].
    pub unread: u64,
    /// The register bits of the netlist side that were read as enabled by a gate: their clock was a gated clock
    /// (`read_gates_as_enables`).
    pub gated_registers: u64,
    /// The check units the outputs were split into (one per module that fits the target).
    pub units: u64,
    /// The gates of the cones of the largest unit, both sides.
    pub largest_unit: u64,
    /// The gates that the split of groups above the target checks twice.
    pub duplicated: u64,
    /// The outputs that the check left open within its budgets: neither proved nor different.
    pub unproved: u64,
    /// The second checks of the units that were not run because the escalation allowance left
    /// could not pay one round of escalation (`CheckReport::second_skipped`).
    pub second_skipped: u64,
    /// What became of the hints of the check units, summed.
    pub hints: HintCounts,
    /// The recorded relations that the check assumed because its budget and escalation left
    /// them open (`SYN1112`, `SYN1122`); the check is no proof of them, and they are not outputs.
    pub assumed: u64,
    /// The test ports held at their functional value on both sides, `module.port = value`
    /// ([`hold_shared_ports`], `SYN1310`).
    pub held_ports: Vec<String>,
}

/// The register names (`<name>` of the key `<name>#Q`) of a cut.
fn register_names(cut: &Cut, key: &dyn Fn(&CutPoint) -> Option<String>) -> BTreeSet<String> {
    cut.inputs
        .iter()
        .filter(|(p, _)| matches!(p, CutPoint::Seq { pin: SeqPin::Q, .. }))
        .filter_map(|(p, _)| key(p))
        .filter_map(|k| k.strip_suffix("#Q").map(str::to_owned))
        .collect()
}

/// The registers of `gold` that the netlist `imp` keeps (paired by name in the module of that
/// name), in node order. The registers of the netlist are read, whatever reads them there: a
/// register that the netlist keeps is a root of the unread walk, and what it reads stays.
fn register_roots(
    gold: &BitIr,
    imp: &BitIr,
    by_name: &BTreeMap<String, BModuleId>,
) -> Vec<sc_bit::NodeId> {
    // The register names of the netlist, by module.
    let mut present: BTreeMap<u32, BTreeSet<&str>> = BTreeMap::new();
    for i in 0..imp.node_count() {
        let n = sc_bit::NodeId::new(i);
        if !imp.is_alive(n) || !imp.node_kind(n).is_seq() {
            continue;
        }
        let (Some(m), Some(seq)) = (imp.node_module(n), imp.seq_of(n)) else {
            continue;
        };
        present
            .entry(m.raw())
            .or_default()
            .insert(imp.str(imp.seq_name(seq)));
    }
    // The registers of the netlist are read, whatever reads them there: a register that the
    // netlist keeps is a root, and what it reads stays.
    let mut kept = Vec::new();
    for i in 0..gold.node_count() {
        let n = sc_bit::NodeId::new(i);
        if !gold.is_alive(n) {
            continue;
        }
        let (Some(m), Some(seq)) = (gold.node_module(n), gold.seq_of(n)) else {
            continue;
        };
        let Some(im) = by_name.get(gold.module_name(m)) else {
            continue;
        };
        if present
            .get(&im.raw())
            .is_some_and(|p| p.contains(gold.str(gold.seq_name(seq))))
        {
            kept.push(n);
        }
    }
    kept
}

/// The flops of `gold` that the netlist lacks, read or not (the hint of the hold step,
/// `hold::check`). The unread ones count too: the pass replaced them by their constant before it
/// removed them, and the netlist has the constants that this propagated across the modules, so
/// the golden side must be specialised the same way.
fn lacking(
    gold: &BitIr,
    imp: &BitIr,
    by_name: &BTreeMap<String, BModuleId>,
) -> Vec<(BModuleId, sc_bit::NodeId)> {
    let roots: BTreeSet<u32> = register_roots(gold, imp, by_name)
        .iter()
        .map(|n| n.raw())
        .collect();
    let mut out = Vec::new();
    for i in 0..gold.node_count() {
        let n = sc_bit::NodeId::new(i);
        if !gold.is_alive(n) || gold.node_kind(n) != sc_bit::NodeKind::Dff || roots.contains(&i) {
            continue;
        }
        let Some(m) = gold.node_module(n) else {
            continue;
        };
        if by_name.contains_key(gold.module_name(m)) {
            out.push((m, n));
        }
    }
    out
}

/// Removes from `gold` the registers that the netlist `imp` lacks and that nothing reads in
/// `gold`, with the gates that nothing reads, and gives the number of register bits removed.
///
/// The stage `dce` removes the registers that nothing reads, so the Word IR side has
/// registers without a partner. They are not paired; they are proved unobservable instead: the
/// walk is `BitIr::unread_nodes` on the Bit IR lowered from the frozen Word IR, and
/// `BitIr::kill_nodes` checks by its own scan that no live row outside the set reads one of
/// them. Everything else is compared as before: a register of the Word IR side that is read
/// and has no partner is still `SYN0530`, and so is one that nothing reads when the netlist
/// keeps another unread register that reads it (the set of that module cannot be removed
/// together, so that module removes nothing and the others are not affected).
fn drop_unread(
    gold: &mut BitIr,
    imp: &mut BitIr,
    by_name: &BTreeMap<String, BModuleId>,
    canon: &BTreeMap<String, String>,
    (top, blanked): (&str, &mut Blanked),
    boundaries: &[BModuleId],
) -> u64 {
    let mut kept = register_roots(gold, imp, by_name);
    // A register that the RTL keeps is read whatever the netlist has: if the netlist lacks it
    // the comparison reports it.
    kept.extend(crate::keep_mark::kept_roots(gold));
    // One walk across the instance tree: an instance input is read only when the callee reads
    // the port bit, and an output of a callee only when an instance output of it is read. The
    // top of the netlist (and every module nothing instantiates) is read at its outputs.
    let tops: Vec<BModuleId> = gold
        .modules()
        .into_iter()
        .filter(|&m| gold.module_name(m) == top)
        .collect();
    let Ok(unread) = gold.unread_nodes_across_kept(&kept, &tops, boundaries) else {
        return 0;
    };
    // The victims by module of the Word IR side: (register bits, nodes).
    let mut by_module: BTreeMap<u32, (u64, Vec<sc_bit::NodeId>)> = BTreeMap::new();
    for n in unread {
        let Some(m) = gold.node_module(n) else {
            continue;
        };
        if !by_name.contains_key(gold.module_name(m)) {
            continue;
        }
        let e = by_module.entry(m.raw()).or_default();
        if gold.seq_of(n).is_some() {
            e.0 += 1;
        }
        e.1.push(n);
    }
    let all: Vec<sc_bit::NodeId> = by_module.values().flat_map(|(_, v)| v.clone()).collect();
    // The netlist modules behind each module of the Word IR side: the namesake and the copies
    // of it (the `uniquify` stage of `synthesize`). An instance of a copy is an instance of its origin, so the
    // pins and ports that no instance reads are dead in the copy too, whether it is checked on
    // its own or skipped for having the structure of its origin.
    let mut targets: BTreeMap<String, Vec<BModuleId>> = BTreeMap::new();
    for (name, &m) in by_name {
        let origin = canon.get(name).unwrap_or(name);
        targets.entry(origin.clone()).or_default().push(m);
    }
    blank_dead_pins(gold, imp, &targets, (&all, blanked));
    if gold.kill_nodes(&all).is_ok() {
        return by_module.values().map(|(r, _)| *r).sum();
    }
    // One module whose set cannot go together keeps its registers (they are `SYN0530`); the
    // other modules are not affected.
    let mut registers = 0;
    for (r, nodes) in by_module.values() {
        if gold.kill_nodes(nodes).is_ok() {
            registers += r;
        }
    }
    registers
}

/// An instance input that reads a node of `dead` (a node the callee never reads, because the
/// walk of [`drop_unread`] found it unread across the instance tree) goes to the constant 0 in
/// `gold`, and so does the same pin of the instance of the same name in `imp`. The callee does
/// not depend on the pin: its outputs are compared as functions of its free inputs, so the
/// netlist callee cannot depend on it either. Without this the pin would still read a node
/// that is removed, and would be compared with whatever the netlist drives there.
fn blank_dead_pins(
    gold: &mut BitIr,
    imp: &mut BitIr,
    targets: &BTreeMap<String, Vec<BModuleId>>,
    (dead, blanked): (&[sc_bit::NodeId], &mut Blanked),
) {
    let set: BTreeSet<u32> = dead.iter().map(|n| n.raw()).collect();
    if set.is_empty() {
        return;
    }
    // The output port bits of a callee that nothing reads, whose driver is removed, go to 0
    // too: no instance reads them (the walk reached no instance output of the bit), and the
    // top is never blanked because its outputs are roots.
    let mut ports_by_name: BTreeMap<u32, BTreeMap<(String, u32), sc_bit::BPortId>> =
        BTreeMap::new();
    for gm in gold.modules() {
        let mut out_ordinal = 0u32;
        for p in gold.ports_of(gm) {
            let info = gold.port_info(p);
            if info.dir != BitPortDir::Out {
                continue;
            }
            out_ordinal += 1;
            if !set.contains(&Lit::from_raw(info.driver).node().raw()) {
                continue;
            }
            blanked.insert((gold.module_name(gm).to_owned(), out_ordinal - 1));
            let _ = gold.set_port_driver(gm, p, Lit::FALSE);
            for &im in targets
                .get(gold.module_name(gm))
                .map_or(&[][..], Vec::as_slice)
            {
                let named = ports_by_name.entry(im.raw()).or_insert_with(|| {
                    imp.ports_of(im)
                        .into_iter()
                        .map(|q| {
                            let i = imp.port_info(q);
                            ((imp.str(i.name).to_owned(), i.bit), q)
                        })
                        .collect()
                });
                if let Some(&q) = named.get(&(gold.str(info.name).to_owned(), info.bit))
                    && imp.port_info(q).dir == BitPortDir::Out
                {
                    let _ = imp.set_port_driver(im, q, Lit::FALSE);
                }
            }
        }
    }
    let mut blank = Vec::new();
    for gm in gold.modules() {
        for i in gold.insts_of(gm) {
            for (k, l) in gold.inst_inputs(i).into_iter().enumerate() {
                if set.contains(&l.node().raw()) {
                    blank.push((gm, i, u32::try_from(k).unwrap_or(u32::MAX)));
                }
            }
        }
    }
    // The instances of the netlist by (module, name), built for the modules that need it.
    let mut named: BTreeMap<u32, BTreeMap<String, sc_bit::BInstId>> = BTreeMap::new();
    for (gm, i, k) in blank {
        let name = gold.str(gold.inst_name(i)).to_owned();
        for &im in targets
            .get(gold.module_name(gm))
            .map_or(&[][..], Vec::as_slice)
        {
            let insts = named.entry(im.raw()).or_insert_with(|| {
                imp.insts_of(im)
                    .into_iter()
                    .map(|j| (imp.str(imp.inst_name(j)).to_owned(), j))
                    .collect()
            });
            if let Some(&j) = insts.get(&name) {
                let _ = imp.set_inst_input(j, k, Lit::FALSE);
            }
        }
        let _ = gold.set_inst_input(i, k, Lit::FALSE);
    }
}

/// `SYN0530` when a register of the Word IR cut `cg` has no partner in the netlist cut `ci`, or
/// the other way round; else the number of registers.
fn pair_registers(
    module: &str,
    cg: &Cut,
    kg: &dyn Fn(&CutPoint) -> Option<String>,
    ci: &Cut,
    ki: &dyn Fn(&CutPoint) -> Option<String>,
) -> Result<usize, Vec<Diagnostic>> {
    let (rg, ri) = (register_names(cg, kg), register_names(ci, ki));
    for (only, other, side, partner) in [
        (&rg, &ri, "Word IR", "netlist"),
        (&ri, &rg, "netlist", "Word IR"),
    ] {
        if let Some(r) = only.difference(other).next() {
            return Err(vec![Diagnostic::new(
                SYN0530,
                format!(
                    "synth.check: module {module}: register `{r}` of the {side} has no partner in the {partner}"
                ),
            )]);
        }
    }
    Ok(rg.len())
}

/// The errors among the diagnostics of one module. An undecided output is a `CHK0002` warning
/// put into `undecided`, for both passes.
fn classify(
    diags: Vec<Diagnostic>,
    pass: Pass,
    (module, label): (&str, &str),
    undecided: &mut Vec<Diagnostic>,
) -> Vec<Diagnostic> {
    let pname = pass.name();
    let mut errors = Vec::new();
    for d in diags {
        let msg = format!("{pname}: module {label}: {}", d.message);
        if *d.code() == CHK0001 {
            errors.push(
                Diagnostic::new(CHK0001, msg).with_payload(serde_json::json!({
                    "pass": pname,
                    "module": module,
                })),
            );
        } else {
            debug_assert_eq!(*d.code(), CHK0002);
            undecided.push(Diagnostic::new(CHK0002, msg));
        }
    }
    errors
}

/// The output ports of the Word IR side that `drop_unread` set to 0: the module name and the
/// position among its output ports.
type Blanked = BTreeSet<(String, u32)>;

/// What one module comparison needs.
struct Side<'a> {
    pass: Pass,
    libs: &'a LibSet,
    opts: &'a CheckOpts,
    job: &'a Job,
    /// The literal table of the mapping, for the hints.
    cover: Option<&'a LitNets>,
    /// The nodes of `gold` before the comparison changed its copy: a hint names one of them.
    base: u32,
    /// The literal of each net that the import read.
    nets: &'a NetLits,
    /// The origin of each copy of the netlist, by module name.
    canon: &'a BTreeMap<String, String>,
    /// The netlist module (by its origin's name) that each golden member of a merged group is
    /// compared with, by the member's name ([`member_pairs`]).
    members: &'a BTreeMap<String, String>,
    /// The design, for the hints of a copy checked on its own.
    design: &'a Design,
    /// The module index of the design, when the hints of a copy need it.
    copy_ix: Option<&'a super::copies::ModIndex>,
    /// The netlist module of each copy checked on its own, by its module of the import.
    copies: &'a BTreeMap<u32, ModuleId>,
    /// The output ports that were set to 0 because nothing reads them: `join_equal_outputs`
    /// keeps each of them apart, as they stand for no signal.
    blanked: &'a Blanked,
}

/// The hints of module `gm` of the Bit IR against module `im` of the import: for each net that
/// the literal table of the mapping names for a node of the Bit IR before the comparison, its
/// literal there and the literal that the import read for the net, in the order of the table.
///
/// The table names the nets of the module that the mapping wrote (the origin). A copy that is
/// checked on its own against the origin's module of the Bit IR has nets of its own, so its
/// nets are found by the names of the origin's nets ([`super::copies::copy_nets_by_name`]).
fn hints_of(ctx: &Side<'_>, gold: &BitIr, gm: BModuleId, im: BModuleId) -> Vec<Hint> {
    let (Some(mn), Some(known)) = (
        ctx.cover.and_then(|c| c.module(gm)),
        ctx.nets.get(&im.raw()),
    ) else {
        return Vec::new();
    };
    let copied;
    let nets: &[(Lit, NetId)] = match (ctx.copies.get(&im.raw()), ctx.copy_ix) {
        (Some(&c), Some(ix)) => {
            copied = super::copies::copy_nets_by_name(ctx.design, ix, mn, c);
            &copied
        }
        _ => &mn.nets,
    };
    let mut hints: Vec<Hint> = nets
        .iter()
        .filter(|(l, _)| l.node().raw() < ctx.base && gold.is_alive(l.node()))
        .filter_map(|&(a, net)| known.get(&net.raw()).map(|&b| Hint { a, b }))
        .collect();
    // By the node of the second literal (stable: the hints of one node keep their order), so
    // that a check of some outputs finds the hints of its cones without scanning the list.
    hints.sort_by_key(|h| h.b.node().raw());
    hints
}

/// What the check of one module needs, made by [`prepare_module`].
struct Prepared {
    gm: BModuleId,
    im: BModuleId,
    pairs: Pairs,
}

/// The output nodes of the instances of module `m`, by instance name: for each output `k` of
/// the instance, its node.
fn instance_outputs(ir: &BitIr, m: BModuleId) -> BTreeMap<String, Vec<(u32, Lit)>> {
    let mut by_inst: BTreeMap<String, Vec<(u32, Lit)>> = BTreeMap::new();
    for (p, l) in comb_cut(ir, m).inputs {
        if let CutPoint::Inst { inst, pin } = p {
            let n_in = u32::try_from(ir.inst_inputs(inst).len()).unwrap_or(u32::MAX);
            by_inst
                .entry(ir.str(ir.inst_name(inst)).to_owned())
                .or_default()
                .push((pin.saturating_sub(n_in), l));
        }
    }
    for v in by_inst.values_mut() {
        v.sort_by_key(|e| e.0);
    }
    by_inst
}

/// Joins the output pins of one instance whose output ports the module behind it drives from
/// one literal, in the Bit IR of the Word IR or in the netlist module (the groups are closed
/// under both): on both sides, the nodes of the later pins of a group are replaced by the node
/// of the first.
///
/// A module-level check takes an instance output as a free input. A port that the stage `buffer`
/// punched stands for several ports of the module that carry one signal, and the netlist
/// reads one new pin where the Word IR reads one pin for each. The ports share a literal in
/// the Word IR, or only in the netlist when the optimiser merged the logic of ports that the
/// Word IR drives from different nodes. Without the join the check would let those pins
/// differ. The join is sound: the module behind the instance is checked on its own in the
/// same run, so each of its ports equals its output of the Word IR. Ports driven from one
/// literal in the Word IR carry one signal in the netlist too, and ports driven from one
/// literal in the netlist carry one signal in the Word IR; a netlist that merges ports that
/// differ fails the check of that module.
fn join_equal_outputs(
    (gold, gm): (&mut BitIr, BModuleId),
    (imp, im): (&mut BitIr, BModuleId),
    blanked: &Blanked,
) -> Res<()> {
    let outs_g = instance_outputs(gold, gm);
    let outs_i = instance_outputs(imp, im);
    let imp_insts: BTreeMap<String, BModuleId> = imp
        .insts_of(im)
        .into_iter()
        .map(|i| (imp.str(imp.inst_name(i)).to_owned(), imp.inst_callee(i)))
        .collect();
    let mut joins_g: Vec<(Lit, Lit)> = Vec::new();
    let mut joins_i: Vec<(Lit, Lit)> = Vec::new();
    for inst in gold.insts_of(gm) {
        let name = gold.str(gold.inst_name(inst)).to_owned();
        let callee = gold.inst_callee(inst);
        // The driver of each output port of the callee, in port order: output `k` of the
        // instance is the `k`-th of them.
        let drivers: Vec<u32> = out_drivers(gold, callee);
        let (Some(g), Some(i)) = (outs_g.get(&name), outs_i.get(&name)) else {
            continue;
        };
        if g.len() != drivers.len() || i.len() != drivers.len() {
            continue;
        }
        // Ports that one literal drives in the netlist module behind the instance carry one
        // signal there; the check of that module proves each of them equal to its port of the
        // Word IR, so they are one signal in the Word IR as well, even on other gates.
        let net_drivers = imp_insts
            .get(&name)
            .map(|&c| out_drivers(imp, c))
            .filter(|d| d.len() == drivers.len());
        // Ports in one class: equal driver in the Word IR or in the netlist module (closed
        // under both).
        let mut class: Vec<usize> = (0..drivers.len()).collect();
        let find = |class: &mut Vec<usize>, mut k: usize| {
            while class[k] != k {
                class[k] = class[class[k]];
                k = class[k];
            }
            k
        };
        let callee_name = gold.module_name(callee).to_owned();
        for ds in std::iter::once(&drivers).chain(net_drivers.as_ref()) {
            let mut first: BTreeMap<u32, usize> = BTreeMap::new();
            for (k, d) in ds.iter().enumerate() {
                // A port set to 0 because nothing reads it stands for no signal: it is
                // joined with no other port, on either side.
                let dead =
                    u32::try_from(k).is_ok_and(|k| blanked.contains(&(callee_name.clone(), k)));
                if dead {
                    continue;
                }
                match first.get(d) {
                    Some(&f) => {
                        let (a, b) = (find(&mut class, f), find(&mut class, k));
                        // The lowest port stays the root.
                        class[a.max(b)] = a.min(b);
                    }
                    None => {
                        first.insert(*d, k);
                    }
                }
            }
        }
        for k in 0..drivers.len() {
            let f = find(&mut class, k);
            if f != k {
                joins_g.push((g[k].1, g[f].1));
                joins_i.push((i[k].1, i[f].1));
            }
        }
    }
    gold.replace_uses_many(&joins_g)?;
    imp.replace_uses_many(&joins_i)?;
    Ok(())
}

/// The driver of each output port of module `m`, in port order.
fn out_drivers(ir: &BitIr, m: BModuleId) -> Vec<u32> {
    ir.ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|i| i.dir == BitPortDir::Out)
        .map(|i| i.driver)
        .collect()
}

/// Makes the check of module `gm` of `gold` against its partner `im` in the netlist (none:
/// `CHK0101`): the structure (for [`Pass::Check`]), the cuts with the flop controls folded
/// (which adds nodes to both sides, so the modules are prepared one after the other), the
/// pairs.
fn prepare_module(
    ctx: &Side<'_>,
    (gold, gm): (&mut BitIr, BModuleId),
    (imp, im): (&mut BitIr, Option<BModuleId>),
    done: &mut Compared,
) -> Result<Prepared, Vec<Diagnostic>> {
    let pass = ctx.pass;
    let pname = pass.name();
    let name = gold.module_name(gm).to_owned();
    let Some(im) = im else {
        return Err(vec![Diagnostic::new(
            CHK0101,
            format!(
                "{pname}: module {name} of the {} is not in the netlist",
                pass.side()
            ),
        )]);
    };
    if pass == Pass::Check {
        compare_structure(pass, gold, gm, imp, im, (ctx.libs, ctx.canon, ctx.members))
            .map_err(|e| vec![e])?;
        join_equal_outputs((gold, gm), (imp, im), ctx.blanked).map_err(|e| vec![e])?;
    }
    let cg = folded_cut(gold, gm).map_err(|e| vec![e])?;
    let ci = folded_cut(imp, im).map_err(|e| vec![e])?;
    let kg = sc_bit::name_key(gold, gm);
    let ki = sc_bit::name_key(imp, im);
    if pass == Pass::Check {
        done.registers += pair_registers(&name, &cg, &kg, &ci, &ki)? as u64;
    }
    let pairs = sc_check::pair(&cg, &ci, &kg, &ki).map_err(|mut e| {
        e.message = format!("{pname}: module {name}: {}", e.message);
        vec![e]
    })?;
    done.modules += 1;
    done.outputs += pairs.outputs.len() as u64;
    Ok(Prepared { gm, im, pairs })
}

/// The check of the outputs `outs` of a prepared module with its `hints`, on `job`. It only
/// reads the two sides. The check sizes its tables by the cones of `outs` on each side (and
/// the inputs they read), never by the module.
fn check_module(
    ctx: &Side<'_>,
    (gold, imp): (&BitIr, &BitIr),
    (p, hints, index): (&Prepared, &[Hint], &PairIndex),
    (outs, escalation): (&[usize], u64),
    job: &Job,
) -> Result<CheckReport, Diagnostic> {
    let opts = CheckOpts {
        escalation,
        ..*ctx.opts
    };
    check_comb_outputs(
        (gold, p.gm),
        (imp, p.im),
        (&p.pairs, index, outs),
        (&opts, hints),
        &mut BatSolver::new(),
        job,
    )
}

/// The error of units that do not partition the outputs of a module.
fn partition_failure(why: &str) -> Diagnostic {
    Diagnostic::new(
        SYN0535,
        format!("the check units do not partition the outputs: {why}"),
    )
}

/// What the units of a comparison measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct UnitStats {
    /// The check units.
    units: u64,
    /// The gates of the cones of the largest unit, both sides.
    largest: u64,
    /// The gates that the split of large groups checks twice.
    duplicated: u64,
}

/// The checks of the prepared modules, in their order. Without a work budget the outputs of
/// each module are split into check units by the cost of their cones ([`units::plan`], target
/// `unit_cost`) and all units of all modules run in parallel, each on a solver and a child job
/// of its own whose work is charged to `job` afterwards, in module and unit order; the reports
/// of the units of a module are put back in output order. With a budget the solver of each
/// check is limited by what the checks before it left, so each module is one unit and they
/// run one after the other on `job`, as the budget needs.
///
/// Memory: the plan of a module holds three arrays by its nodes (two owners and a mark
/// stamp per side), freed when the plan is made, so planning holds at most threads times the
/// largest module. A running unit holds the tables of its own cones, the hints of those cones and the inputs they read
/// (`check_comb_outputs`), so the peak of the checks is threads times the largest unit
/// (`UNIT_COST` gates of both sides, more only for one output whose cone is bigger), plus
/// the plans and hints of all modules (a few words per output and per cell output).
///
/// A module with no output pair is one empty unit: its check validates the cut and the
/// structure of the two modules (`CHK0103`, `CHK0105`, `CHK0106`) and proves nothing.
fn check_all(
    ctx: &Side<'_>,
    gold: &BitIr,
    imp: &BitIr,
    tasks: &[&Prepared],
    (progress, total): (&dyn CheckProgress, u64),
    unit_cost: u64,
) -> Result<(Vec<Result<CheckReport, Diagnostic>>, UnitStats), Diagnostic> {
    let checked = Mutex::new(0u64);
    let tick = || {
        if let Ok(mut n) = checked.lock() {
            *n += 1;
            progress.tick(*n, total);
        }
    };
    if ctx.job.remaining().is_some() {
        let out = tasks
            .iter()
            .map(|p| {
                let _unit = progress.unit(gold.module_name(p.gm));
                let all: Vec<usize> = (0..p.pairs.outputs.len()).collect();
                let hints = hints_of(ctx, gold, p.gm, p.im);
                let index = PairIndex::new(&p.pairs);
                let r = check_module(
                    ctx,
                    (gold, imp),
                    (p, &hints, &index),
                    (&all, ctx.opts.escalation),
                    ctx.job,
                );
                tick();
                r
            })
            .collect();
        return Ok((out, UnitStats::default()));
    }
    let plans = try_map(tasks, |_, p| {
        Ok(units::plan(
            (gold, p.gm),
            (imp, p.im),
            &p.pairs.outputs,
            unit_cost,
        ))
    })?;
    // The hints of a module (8 bytes per cell output of the module) are made once and shared
    // by its units, so a unit never walks the module for them.
    let hints = try_map(tasks, |_, p| {
        Ok((hints_of(ctx, gold, p.gm, p.im), PairIndex::new(&p.pairs)))
    })?;
    let by_task = units::run_plans(
        &plans,
        ctx.job,
        |t, u, child| {
            let _unit = progress.unit(gold.module_name(tasks[t].gm));
            check_module(
                ctx,
                (gold, imp),
                (tasks[t], &hints[t].0, &hints[t].1),
                (&plans[t].units[u], plans[t].share(u, ctx.opts.escalation)),
                child,
            )
        },
        |_| tick(),
    )?;
    let mut stats = UnitStats::default();
    let mut out = Vec::with_capacity(tasks.len());
    for ((pl, results), p) in plans.iter().zip(by_task).zip(tasks) {
        stats.units += pl.units.len() as u64;
        stats.largest = stats.largest.max(pl.largest);
        stats.duplicated += pl.duplicated;
        let mut reports = Vec::with_capacity(results.len());
        let mut failed = None;
        for r in results {
            match r {
                Ok(rep) => reports.push(rep),
                Err(e) => {
                    failed.get_or_insert(e);
                }
            }
        }
        out.push(match failed {
            Some(e) => Err(e),
            None => units::merge(pl, &p.pairs.outputs, reports).map_err(|m| partition_failure(&m)),
        });
    }
    Ok((out, stats))
}

/// The modules the comparison treats as boundaries: the ones the stage `lower` applied (the
/// golden side keeps their members apart), and the sealed ones, whose port bits a constraint names
/// (the walk of unread nodes does not cross them).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Boundaries<'a> {
    pub(crate) applied: &'a [BModuleId],
    pub(crate) sealed: &'a [BModuleId],
}

/// [`check_netlist`] for either pass. With [`Pass::Check`] a register that only one side has
/// is `SYN0530`, and outputs that are not decided are reported together: a `CHK0002` warning
/// for each, counted and summed up by `SYN0542` or `SYN0543`; none of them fails the check.
#[allow(
    clippy::too_many_lines,
    reason = "one comparison for both passes, in the order of its steps"
)]
pub(crate) fn compare_netlist(
    gold: &BitIr,
    design: &Design,
    (opts, cover, Boundaries { applied, sealed }, hold): (
        &CheckOpts,
        Option<&LitNets>,
        Boundaries<'_>,
        Option<&crate::seq_constprop::HoldCheck<'_>>,
    ),
    unit_cost: u64,
    job: &Job,
    pass: Pass,
    progress: &dyn CheckProgress,
) -> Result<Compared, Vec<Diagnostic>> {
    let pname = pass.name();
    let mut done = Compared::default();
    let mut undecided: Vec<Diagnostic> = Vec::new();
    let Some(top) = design.top else {
        let ix = Index::new(design);
        let r = roots(design, &ix);
        return Err(vec![Diagnostic::new(
            SYN0518,
            if r.is_empty() {
                "the design has no module, so the netlist has no top".to_owned()
            } else {
                format!(
                    "the design has no top: {} modules are not instantiated ({})",
                    r.len(),
                    r.join(", ")
                )
            },
        )]);
    };
    let mut hints = Hints::new(gold);
    if let Some(stored) = design.ext::<BitIr>(&sc_bit::BIT) {
        hints = hints.with_pin_cells(stored);
    }
    let import_span = tracing::info_span!("phase", name = "import").entered();
    let func = functional_consts(design)?;
    let (mut imp, imp_top, nets, shared) = import_one(
        design,
        top,
        false,
        (Some(&hints), func.as_ref()),
        cover.is_some(),
        sc_bit::Probes::default(),
    )
    .map_err(|e| vec![e])?;
    drop(import_span);
    // A test port that the golden design has too is held on both sides.
    let held_gold = hold_shared_ports(gold, &shared)?;
    let gold = held_gold.as_ref().map_or(gold, |(g, _)| g);
    let held_ports: Vec<String> = held_gold.as_ref().map_or_else(Vec::new, |(_, l)| l.clone());
    if !held_ports.is_empty() {
        done.notes.push(Diagnostic::new(
            SYN1310,
            format!(
                "{pname}: {} test port{} held at the functional value on both sides: {}",
                held_ports.len(),
                if held_ports.len() == 1 { "" } else { "s" },
                held_ports.join(", ")
            ),
        ));
    }
    done.held_ports = held_ports;
    let base = gold.node_count();
    let Some(libs) = design.libs.as_deref() else {
        return Err(vec![Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        )]);
    };
    let by_name: BTreeMap<String, BModuleId> = imp
        .modules()
        .into_iter()
        .map(|m| (imp.module_name(m).to_owned(), m))
        .collect();
    let (canon, extra, copy_ix) = copies_to_check(gold, design, &by_name);
    // The golden side before any substitution, for the base of the recorded relations.
    let seq_base = match hold {
        Some(hc) if pass == Pass::Check && hc.inputs.scorr => Some(
            crate::scorr::base::GoldBase::new(
                gold.clone(),
                hc.inputs,
                applied,
                hc.occurrences.cloned(),
            )
            .map_err(|d| vec![d])?,
        ),
        _ => None,
    };
    let mut gold = gold.clone();
    // The netlist module of each golden module: its namesake, or for a member of a merged group
    // the survivor its instance names (`member_pairs`).
    let members = if pass == Pass::Check {
        member_pairs(&gold, &imp, &by_name, applied)
    } else {
        BTreeMap::new()
    };
    let paired: BTreeMap<String, BModuleId> = by_name
        .iter()
        .map(|(n, &m)| (n.clone(), m))
        .chain(members.iter().map(|(n, &m)| (n.clone(), m)))
        .collect();
    let member_names: BTreeMap<String, String> = members
        .iter()
        .map(|(g, &m)| {
            let n = imp.module_name(m);
            (
                g.clone(),
                canon.get(n).cloned().unwrap_or_else(|| n.to_owned()),
            )
        })
        .collect();
    // The registers that the netlist lacks and that something reads: when they hold their reset
    // value, the golden side is compared without them (`hold::check`).
    if pass == Pass::Check
        && let Some(hc) = hold
    {
        let hold_span = tracing::info_span!("phase", name = "hold_golden").entered();
        let held = if hc.inputs.skip_hold {
            crate::seq_constprop::Held::default()
        } else {
            let hint = lacking(&gold, &imp, &paired);
            crate::seq_constprop::check::hold_golden(
                &mut gold,
                &hint,
                (hc, applied),
                (&design.dp_regions, design.libs.as_deref()),
                opts,
                job,
            )?
        };
        drop(hold_span);
        done.held = held.registers;
        done.hold_rounds = held.rounds;
        done.notes.extend(held.notes);
        // The relations that the register correspondence recorded (`scorr::check`), proved
        // here and not searched for.
        if let Some(base) = &seq_base {
            let rows = design
                .ext::<crate::stored::SeqRelations>(&crate::stored::SEQ_RELATIONS)
                .map(crate::stored::SeqRelations::rows)
                .unwrap_or_default();
            let given = crate::scorr::check::Given {
                rows: &rows,
                held: &held.replaced,
                hold_complete: held.dropped == 0 && !hc.inputs.incomplete_hold,
                inputs: hc.inputs,
            };
            let merged = crate::scorr::check::seq_golden(&mut gold, base, &given, opts, job)?;
            done.held += merged.registers;
            done.assumed = merged.assumed;
            done.notes.extend(merged.notes);
        }
    }
    // A clock gate is compared in its latch form on both sides, so a latch in clock-gate form
    // that the mapping took as a clock gate pairs with the latch of its read-back.
    expand_clock_gates(&mut gold).map_err(|e| vec![e])?;
    let replaced = expand_clock_gates(&mut imp).map_err(|e| vec![e])?;
    // A gated clock is read as the enable of its flops on both sides, so a gate that the
    // insertion of clock gates added pairs with the enable of the flops in the frozen Word IR.
    let side = read_gates_as_enables(&mut gold).map_err(|e| vec![e])?;
    let netlist = read_gates_as_enables(&mut imp).map_err(|e| vec![e])?;
    done.gated_registers = netlist.moved;
    done.notes.extend(side.notes(pass.side()));
    done.notes.extend(netlist.notes("netlist"));
    let mut nets = renamed_nets(nets, &replaced);
    // The literal of a net that a removed node carried is no hint.
    for module in nets.values_mut() {
        module.retain(|_, l| imp.is_alive(l.node()));
    }
    let mut failures: Vec<Diagnostic> = Vec::new();
    let mut blanked = Blanked::new();
    if pass == Pass::Check {
        let top_name = imp.module_name(imp_top).to_owned();
        let boundaries = sealed;
        let unread_span = tracing::info_span!("phase", name = "drop_unread").entered();
        done.unread = drop_unread(
            &mut gold,
            &mut imp,
            &paired,
            &canon,
            (&top_name, &mut blanked),
            boundaries,
        );
        drop(unread_span);
        // A frozen Word IR without the module of the top compares nothing.
        if !gold
            .modules()
            .iter()
            .any(|&m| gold.module_name(m) == top_name)
        {
            return Err(vec![Diagnostic::new(
                SYN0533,
                format!(
                    "{pname}: the frozen Word IR has no module {top_name}, the top of the netlist, so nothing is compared"
                ),
            )]);
        }
        for m in imp.modules() {
            let n = imp.module_name(m);
            if !canon.contains_key(n) && !gold.modules().iter().any(|&g| gold.module_name(g) == n) {
                failures.push(Diagnostic::new(
                    CHK0101,
                    format!("{pname}: module {n} of the netlist is not in the Word IR"),
                ));
            }
        }
    } else {
        // What a name does not decide, in every module, before any cut point is paired.
        for gm in gold.modules() {
            if let Some(&im) = by_name.get(gold.module_name(gm)) {
                compare_structure(pass, &gold, gm, &imp, im, (libs, &canon, &member_names))
                    .map_err(|e| vec![e])?;
            }
            // A copy proved on its own: against the module it was copied from.
            for (_, im, _) in extra.iter().filter(|(on, ..)| on == gold.module_name(gm)) {
                compare_structure(pass, &gold, gm, &imp, *im, (libs, &canon, &member_names))
                    .map_err(|e| vec![e])?;
            }
        }
    }
    let gold_modules = gold.modules();
    let total = u64::try_from(gold_modules.len() + extra.len()).unwrap_or(u64::MAX);
    // The hints of a copy checked on its own read the table of its origin by name.
    let copies: BTreeMap<u32, ModuleId> = extra.iter().map(|(_, im, c)| (im.raw(), *c)).collect();
    let ctx = Side {
        pass,
        libs,
        opts,
        job,
        cover,
        base,
        nets: &nets,
        canon: &canon,
        members: &member_names,
        design,
        copy_ix: copy_ix.as_ref(),
        copies: &copies,
        blanked: &blanked,
    };
    // The modules are prepared in order (the folding adds nodes, in the same order as one
    // module after the other), checked in parallel, and their results read in order, so the
    // report is the one of the serial order. `Map` stops at the first failing module: no
    // module after a failed preparation is prepared, and the first failure in module order
    // is the error.
    progress.tick(0, total);
    let mut prepared: Vec<Result<Prepared, Vec<Diagnostic>>> = Vec::new();
    // The modules of `gold` with their namesakes, then each copy that is not the same as its
    // origin with the module of `gold` it was copied from.
    let pairs = gold_modules
        .iter()
        .map(|&gm| (gm, paired.get(gold.module_name(gm)).copied()))
        .chain({
            let gold_of: BTreeMap<&str, BModuleId> = gold_modules
                .iter()
                .map(|&g| (gold.module_name(g), g))
                .collect();
            extra
                .iter()
                .filter_map(|(on, im, _)| gold_of.get(on.as_str()).map(|&g| (g, Some(*im))))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    for (gm, im) in pairs {
        let r = prepare_module(&ctx, (&mut gold, gm), (&mut imp, im), &mut done);
        let stop = r.is_err() && pass == Pass::Map;
        prepared.push(r);
        if stop {
            break;
        }
    }
    let tasks: Vec<&Prepared> = prepared.iter().filter_map(|r| r.as_ref().ok()).collect();
    let (reports, stats) =
        check_all(&ctx, &gold, &imp, &tasks, (progress, total), unit_cost).map_err(|e| vec![e])?;
    done.units = stats.units;
    done.largest_unit = stats.largest;
    done.duplicated = stats.duplicated;
    let mut reports = reports.into_iter();
    for r in prepared {
        let errors = match r {
            Err(e) => e,
            Ok(p) => match reports.next() {
                Some(Ok(rep)) => {
                    done.second_skipped += u64::from(rep.second_skipped);
                    done.hints = done.hints.plus(rep.hints);
                    let name = imp.module_name(p.im).to_owned();
                    // A member compared with its survivor names both.
                    let label = if members.contains_key(gold.module_name(p.gm)) {
                        format!(
                            "{name} (the {} module {})",
                            pass.side(),
                            gold.module_name(p.gm)
                        )
                    } else {
                        name.clone()
                    };
                    let kg = sc_bit::name_key(&gold, p.gm);
                    classify(rep.diagnostics(&kg), pass, (&name, &label), &mut undecided)
                }
                Some(Err(e)) => vec![e],
                None => Vec::new(),
            },
        };
        if errors.is_empty() {
            continue;
        }
        if pass == Pass::Map {
            return Err(errors);
        }
        failures.extend(errors);
    }
    progress.tick(total, total);
    if !failures.is_empty() {
        // The notes first, then the warnings for the undecided outputs, then every failure.
        let mut all = std::mem::take(&mut done.notes);
        all.extend(undecided);
        all.extend(failures);
        return Err(all);
    }
    // An output that is not decided is not a failure: the netlist is used, the outputs are
    // reported one by one and counted.
    let n = undecided.len();
    done.unproved = n as u64;
    done.notes.extend(undecided);
    if n > 0 {
        let (code, other) = match pass {
            Pass::Map => (SYN0542, "the Bit IR"),
            Pass::Check => (SYN0543, "the Word IR"),
        };
        done.notes.push(Diagnostic::new(
            code,
            format!(
                "{pname}: {n} of {} outputs are not proved equal to {other} within the budgets (`sat.inproc_conflicts`, `check.escalation_conflicts`), and none differs on the patterns; the netlist is used",
                done.outputs
            ),
        ));
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_core::reg_name::make as reg_name;

    #[test]
    fn a_bad_partition_is_syn0535_and_not_a_counterexample_fault() {
        let d = partition_failure("an output is in no unit");
        assert_eq!(d.code().as_str(), "SYN0535");
        assert!(
            d.message.ends_with("an output is in no unit"),
            "{}",
            d.message
        );
    }

    #[test]
    fn element_names_undo_reg_name() {
        for name in [
            "q",
            "q[5]",
            "mem[3][5]",
            "g[1].c[3]",
            "g[1].c",
            "q_reg",
            "a_",
            "a\\[3\\]",
            "x_reg_y",
        ] {
            assert_eq!(
                element_name(&reg_name(name)).as_deref(),
                Some(name),
                "{name}"
            );
        }
    }

    #[test]
    fn a_name_clash_adds_underscores_after_reg() {
        for (inst, element) in [
            ("q_reg_", "q"),
            ("q_reg__", "q"),
            ("q_reg_[5]", "q[5]"),
            ("g[1].c_reg_[3]", "g[1].c[3]"),
            ("q_reg_reg_", "q_reg"),
        ] {
            assert_eq!(element_name(inst).as_deref(), Some(element), "{inst}");
        }
    }

    #[test]
    fn other_names_are_not_registers() {
        for inst in ["q", "u_icg", "_reg", "_reg_", "g0", "reg", "q_reg[5]x"] {
            assert_eq!(element_name(inst), None, "{inst}");
        }
    }

    #[test]
    fn gate_and_tri_names() {
        for yes in ["g0", "g12", "g3_", "g3__"] {
            assert!(is_gate_name(yes), "{yes}");
        }
        for no in ["g", "g_", "ga", "gx1", "h1", "u_g1", "g1a"] {
            assert!(!is_gate_name(no), "{no}");
        }
        for yes in ["t_tri", "t[0]_tri", "t_tri_"] {
            assert!(is_tri_name(yes), "{yes}");
        }
        for no in ["tri", "t_trix", "u_tri2"] {
            assert!(!is_tri_name(no), "{no}");
        }
    }
}
