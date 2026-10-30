//! Netlist import: the mapped design read back as a Bit IR, and the self-check of `synth.map`.
//!
//! [`import`] builds a Bit IR from a design whose cells are library cells, reading each cell
//! from its Liberty data only (the function of an output pin, the `Sequential` data of a flop,
//! latch or clock gate). It is the second half of the self-check of the mapping: the Bit IR the
//! mapper started from and the Bit IR read back from the netlist are compared with
//! `sc_check::check_comb`, paired by `sc_bit::name_key` ([`check_netlist`]). Sign-off is the
//! external checker; this is a check of our own work.
//!
//! What an instance becomes follows the names of the writer (`netlist::reg_name`, `g<k>`,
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
//! The ports of a module are read in the order of their first appearance by name, the bits of a
//! name ascending, so the position of a pin of an instance is the one of the Bit IR the writer
//! started from. Nets are followed lazily from their readers with an explicit stack, so the
//! import costs time linear in the size of the design and needs no recursion for a deep cone.
//! The sources that the logic reads (flop outputs, outputs of cells kept as they are and of
//! instances) are placeholders that one call to `resolve_placeholders` replaces at the end.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "literals and tables read best as a, b, l, h, s; libs and lits are both short words"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, DffSpec, Lit, NodeId, SetReset};
use sc_check::{CHK0001, CHK0002, CHK0101, CheckOpts, Cut, CutPoint, SeqPin, check_comb, comb_cut};
use sc_core::id::{InstId, LibCellId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::library::{FnVar, Function, Master, PinDirection, SeqKind};
use sc_db::{Design, LibSet, MasterRef, PortDir};
use sc_kernel::Job;
use sc_sat::BatSolver;

use super::netlist::{TriShape, split_selectors, tri_shape};
use super::seq::{
    FlopShape, GateShape, LatchShape, Level, Load, flop_shape, gate_shape, latch_shape,
};
use crate::codes::{SYN0507, SYN0514, SYN0515, SYN0516, SYN0517, SYN0518, SYN0519};
use crate::matchlib::{SeqCell, q_pin_of};

type Res<T> = Result<T, Diagnostic>;

// ---- what a cell is ----------------------------------------------------------------------------

/// The function of a combinational cell: the output pin and the pins of the variables.
struct CombFn {
    out: u16,
    vars: Vec<u16>,
    f: Function,
}

fn comb_fn(m: &Master) -> Result<CombFn, String> {
    let (out, pin) = m
        .pins
        .iter()
        .enumerate()
        .find(|(_, p)| p.direction == PinDirection::Output)
        .ok_or("it has no output pin")?;
    let f = pin
        .function
        .clone()
        .ok_or("its output pin has no function")?;
    let vars = match &f {
        Function::TruthTable { vars, .. } => vars,
        Function::Aig(a) => &a.vars,
    };
    let vars = vars
        .iter()
        .map(|v| match v {
            FnVar::Pin(p) => Ok(*p),
            FnVar::State(_) => Err("its function reads a state variable"),
        })
        .collect::<Result<Vec<u16>, _>>()?;
    if let Function::TruthTable { .. } = &f
        && vars.len() > 6
    {
        return Err(format!(
            "its function has {} variables, more than 6",
            vars.len()
        ));
    }
    let out = u16::try_from(out).map_err(|_| "its output pin index is too large")?;
    Ok(CombFn { out, vars, f })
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
    };
    match seq.kind {
        SeqKind::Flop => flop_shape(&sc).map(SeqShape::Flop).ok_or_else(|| {
            "it is a flop without a clock pin, a plain or enabled data pin and an output for the stored value, or with a second clock condition, or with a control that is not one pin".to_owned()
        }),
        SeqKind::Latch => latch_shape(&sc).map(SeqShape::Latch).ok_or_else(|| {
            "it is a latch without an enable pin, a data pin and an output for the stored value, or with a clear or preset".to_owned()
        }),
        SeqKind::ClockGate => gate_shape(&sc).map(SeqShape::Clock).ok_or_else(|| {
            "it is a clock gate that is not latch based on the rising edge".to_owned()
        }),
    }
}

/// The element name of a flop, latch or clock gate instance written by the netlist writer:
/// `_reg` and the `_` after it are cut from the name before its trailing selectors.
fn element_name(inst: &str) -> Option<String> {
    let (base, selectors) = split_selectors(inst);
    let core = base.trim_end_matches('_').strip_suffix("_reg")?;
    (!core.is_empty()).then(|| format!("{core}{selectors}"))
}

/// Whether `name` is `g<k>`, with `_` after it for a name clash.
fn is_gate_name(name: &str) -> bool {
    name.strip_prefix('g')
        .map(|r| r.trim_end_matches('_'))
        .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `name` is `<port>_tri`, with `_` after it for a name clash.
fn is_tri_name(name: &str) -> bool {
    name.trim_end_matches('_').ends_with("_tri")
}

// ---- the design, indexed once ------------------------------------------------------------------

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
    cell: LibCellId,
    f: Arc<Result<CombFn, String>>,
    ins: Vec<Option<NetId>>,
    name: String,
}

struct SeqWork {
    name: String,
    inst: String,
    cell: LibCellId,
    shape: Arc<Result<SeqShape, String>>,
    nets: Vec<Option<NetId>>,
    q: Option<NodeId>,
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
    gate_of: BTreeMap<u32, usize>,
    tri_of: BTreeMap<u32, usize>,
    driven: BTreeMap<u32, String>,
}

/// What an inlined module hands to the module that instantiates it.
struct Inlined {
    inputs: Vec<((String, Option<i32>), NodeId)>,
    outputs: Vec<((String, Option<i32>), Lit)>,
}

struct Imp<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    ix: Index,
    flatten: bool,
    ir: BitIr,
    combs: BTreeMap<u32, Arc<Result<CombFn, String>>>,
    seqs: BTreeMap<u32, Arc<Result<SeqShape, String>>>,
    tris: BTreeMap<u32, Option<TriShape>>,
    ports: BTreeMap<u32, Arc<Vec<PortRow>>>,
    built: BTreeMap<u32, BModuleId>,
    active: BTreeSet<u32>,
    holders: Vec<(NodeId, Lit)>,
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
/// `SYN0516` for a net with several drivers, `SYN0517` for a combinational loop, `SYN0519` for
/// a construct the Bit IR cannot hold, `SYN0507` when the design holds no library set, and the
/// errors of the Bit IR builders (`BIT0002` at the node limit).
pub fn import(
    d: &Design,
    top: ModuleId,
    flatten: bool,
) -> Result<(BitIr, BModuleId), Vec<Diagnostic>> {
    import_one(d, top, flatten).map_err(|e| vec![e])
}

fn import_one(d: &Design, top: ModuleId, flatten: bool) -> Res<(BitIr, BModuleId)> {
    let Some(libs) = d.libs.as_deref() else {
        return Err(Diagnostic::new(
            SYN0507,
            "the design holds no library set: run `lib.load` first",
        ));
    };
    let mut imp = Imp {
        d,
        libs,
        ix: Index::new(d),
        flatten,
        ir: BitIr::new(),
        combs: BTreeMap::new(),
        seqs: BTreeMap::new(),
        tris: BTreeMap::new(),
        ports: BTreeMap::new(),
        built: BTreeMap::new(),
        active: BTreeSet::new(),
        holders: Vec::new(),
    };
    let bm = imp.module(top)?;
    imp.ir.resolve_placeholders(&imp.holders)?;
    Ok((imp.ir, bm))
}

impl Imp<'_> {
    fn mname(&self, m: ModuleId) -> String {
        self.d.name(*self.d.modules.name.get(m.raw())).to_owned()
    }

    fn net_text(&self, n: NetId) -> String {
        let name = self.d.name(*self.d.nets.name.get(n.raw()));
        match self.d.nets.bit_of(n) {
            Some(b) => format!("{name}[{b}]"),
            None => name.to_owned(),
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
        for &p in &self.ix.ports[dm.index()] {
            let id = sc_core::id::PortId::new(p);
            let name = d.name(*d.ports.name.get(p)).to_owned();
            let bit = d.ports.bit_of(id);
            let dir = *d.ports.dir.get(p);
            if dir == PortDir::Inout {
                return Err(Diagnostic::new(
                    SYN0519,
                    format!("module {}: port {name} is an inout port", self.mname(dm)),
                ));
            }
            let bit_u32 = match bit {
                None => 0,
                Some(b) => u32::try_from(b).map_err(|_| {
                    Diagnostic::new(
                        SYN0519,
                        format!(
                            "module {}: port {name}[{b}] has a negative bit index",
                            self.mname(dm)
                        ),
                    )
                })?,
            };
            let next = order.len();
            let first = *order.entry(name.clone()).or_insert(next);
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
        rows.sort_by_key(|(first, r)| (*first, r.bit_u32));
        let rows = Arc::new(rows.into_iter().map(|(_, r)| r).collect::<Vec<_>>());
        self.ports.insert(dm.raw(), Arc::clone(&rows));
        Ok(rows)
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

    fn comb_of(&mut self, cell: LibCellId) -> Arc<Result<CombFn, String>> {
        let libs = self.libs;
        Arc::clone(
            self.combs
                .entry(cell.raw())
                .or_insert_with(|| Arc::new(comb_fn(libs.master(cell)))),
        )
    }

    fn seq_of(&mut self, cell: LibCellId) -> Arc<Result<SeqShape, String>> {
        let libs = self.libs;
        Arc::clone(
            self.seqs
                .entry(cell.raw())
                .or_insert_with(|| Arc::new(seq_shape(cell, libs.master(cell)))),
        )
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
                    SYN0519,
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
                SYN0519,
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
        };
        let mut inlined = Inlined {
            inputs: Vec::new(),
            outputs: Vec::new(),
        };
        for p in ports.iter().filter(|p| p.dir == PortDir::Input) {
            let lit = if inline {
                let ph = self.placeholder(bm)?;
                inlined.inputs.push(((p.name.clone(), p.bit), ph));
                Lit::new(ph, false)
            } else {
                self.ir.add_input(bm, &p.name, p.bit_u32)?
            };
            if let Some(net) = p.net {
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
            let iname = d.name(*d.insts.name.get(inst.raw())).to_owned();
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
                    let pinmap: BTreeMap<(String, Option<i32>), Option<NetId>> =
                        pins.into_iter().map(|(n, b, net)| ((n, b), net)).collect();
                    if self.flatten {
                        let path = format!("{prefix}{iname}/");
                        let out = self.run_scope(cm, bm, &path, true)?;
                        for (key, ph) in out.inputs {
                            let net = pinmap.get(&key).copied().flatten();
                            let what = format!("instance {iname} pin {}", pin_text(&key));
                            inline_ins.push((ph, net, what));
                        }
                        for (key, lit) in out.outputs {
                            if let Some(Some(net)) = pinmap.get(&key) {
                                let what = format!("instance {iname} pin {}", pin_text(&key));
                                self.set_driver(&mut sc, *net, Some(lit), what)?;
                            }
                        }
                    } else {
                        let callee = self.module(cm)?;
                        let cports = self.ports_of(cm)?;
                        let mut outs = Vec::new();
                        for p in cports.iter().filter(|p| p.dir == PortDir::Output) {
                            let ph = self.placeholder(bm)?;
                            outs.push(ph);
                            if let Some(Some(net)) = pinmap.get(&(p.name.clone(), p.bit)) {
                                let what = format!(
                                    "instance {iname} pin {}",
                                    pin_text(&(p.name.clone(), p.bit))
                                );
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
                            pins: pinmap,
                            outs,
                        });
                    }
                }
                MasterRef::LibCell(cell) => {
                    let master = self.libs.master(cell);
                    let nets = Self::cell_nets(&sc, &iname, master, &pins)?;
                    let is_seq = master.seq.is_some();
                    if is_seq && let Some(elem) = element_name(&iname) {
                        let shape = self.seq_of(cell);
                        let q = match &*shape {
                            Err(why) => return Err(unreadable(&sc, &iname, master, why)),
                            Ok(SeqShape::Flop(s)) => s.q,
                            Ok(SeqShape::Latch(s)) => s.q,
                            Ok(SeqShape::Clock(s)) => s.cg.out,
                        };
                        let qph = match nets.get(usize::from(q)).copied().flatten() {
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
                        });
                    } else if !is_seq && is_tri_name(&iname) && self.tri_of(cell).is_some() {
                        let shape = self.tri_of(cell).unwrap_or(TriShape {
                            data: 0,
                            en: 0,
                            out: 0,
                            en_high: true,
                        });
                        if let Some(net) = nets.get(usize::from(shape.out)).copied().flatten() {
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
                    } else if !is_seq && is_gate_name(&iname) {
                        let f = self.comb_of(cell);
                        let cf = match &*f {
                            Err(why) => return Err(unreadable(&sc, &iname, master, why)),
                            Ok(cf) => cf,
                        };
                        if let Some(net) = nets.get(usize::from(cf.out)).copied().flatten() {
                            let what = format!(
                                "instance {iname} pin {}",
                                master.pins[usize::from(cf.out)].name
                            );
                            self.set_driver(&mut sc, net, None, what)?;
                            let ins = cf
                                .vars
                                .iter()
                                .map(|&v| nets.get(usize::from(v)).copied().flatten())
                                .collect();
                            sc.gate_of.insert(net.raw(), sc.gates.len());
                            sc.gates.push(GateDef {
                                cell,
                                f: Arc::clone(&f),
                                ins,
                                name: iname,
                            });
                        }
                    } else {
                        let mut outs = Vec::new();
                        for (k, p) in master.pins.iter().enumerate() {
                            let Some(net) = nets[k] else { continue };
                            match p.direction {
                                PinDirection::Input => {}
                                PinDirection::Output => {
                                    let ph = self.placeholder(bm)?;
                                    let what = format!("instance {iname} pin {}", p.name);
                                    self.set_driver(&mut sc, net, Some(Lit::new(ph, false)), what)?;
                                    // Pins are numbered by the master; `u16` holds them.
                                    outs.push((u16::try_from(k).unwrap_or(u16::MAX), ph));
                                }
                                PinDirection::Inout | PinDirection::Internal => {
                                    return Err(Diagnostic::new(
                                        SYN0519,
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
                        SYN0519,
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
        self.active.remove(&dm.raw());
        Ok(inlined)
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
        let Ok(shape) = &*w.shape else {
            return Err(unreadable(
                sc,
                &w.inst,
                master,
                "its sequential data is not readable",
            ));
        };
        let q = match shape {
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
                let (d, en) = match s.load {
                    Load::Plain { d } => (self.pin_lit(sc, &w.inst, master, &w.nets, d)?, None),
                    Load::Enable { d, en } => {
                        let dl = self.pin_lit(sc, &w.inst, master, &w.nets, d)?;
                        let el = self.pin_lit(sc, &w.inst, master, &w.nets, en.pin)?;
                        (dl, Some(drive(el, en)))
                    }
                };
                let spec = DffSpec {
                    clk,
                    d,
                    en,
                    async_ctrl,
                    sync_ctrl: None,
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
            let l = self.lit_of(sc, net)?;
            ins.push((u16::try_from(k).unwrap_or(u16::MAX), l));
        }
        let out_pins: Vec<u16> = w.outs.iter().map(|o| o.0).collect();
        let name = format!("{}{}", sc.prefix, w.name);
        let (_, lits) = self
            .ir
            .fixed_cell(sc.bm, w.cell, &name, &ins, &out_pins, None)?;
        for ((_, ph), l) in w.outs.iter().zip(lits) {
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
        let (_, outs) = self.ir.inst(sc.bm, w.callee, &w.name, &lits)?;
        if outs.len() != w.outs.len() {
            return Err(Diagnostic::new(
                SYN0519,
                format!(
                    "module {}: instance {} has {} output ports, and the Bit IR instance has {}",
                    sc.module,
                    w.name,
                    w.outs.len(),
                    outs.len()
                ),
            ));
        }
        for (ph, l) in w.outs.iter().zip(outs) {
            self.holders.push((*ph, l));
        }
        Ok(())
    }

    /// The literal of a net: a constant, a known source, or the logic of the gate that drives
    /// it, built with an explicit stack.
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
            let Some(&gi) = sc.gate_of.get(&n.raw()) else {
                return Err(if sc.tri_of.contains_key(&n.raw()) {
                    Diagnostic::new(
                        SYN0519,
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
            let ins = sc.gates[gi].ins.clone();
            let mut lits = Vec::with_capacity(ins.len());
            let mut waiting = None;
            for (k, inet) in ins.iter().enumerate() {
                let Some(inet) = *inet else {
                    let pin = match &*f {
                        Ok(cf) => self.libs.master(sc.gates[gi].cell).pins[usize::from(cf.vars[k])]
                            .name
                            .clone(),
                        Err(_) => String::new(),
                    };
                    return Err(Diagnostic::new(
                        SYN0515,
                        format!(
                            "module {}: pin {pin} of instance {} is not connected",
                            sc.module, sc.gates[gi].name
                        ),
                    ));
                };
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
            let Ok(cf) = &*f else { continue };
            let l = self.build_fn(sc.bm, &cf.f, &lits)?;
            sc.known.insert(n.raw(), l);
            stack.pop();
            open.remove(&n.raw());
        }
        Ok(sc.known[&net.raw()])
    }

    fn and(&mut self, m: BModuleId, a: Lit, b: Lit) -> Res<Lit> {
        if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
            return Ok(Lit::FALSE);
        }
        if a == Lit::TRUE || a == b {
            return Ok(b);
        }
        if b == Lit::TRUE {
            return Ok(a);
        }
        self.ir.and(m, a, b, None)
    }

    fn or(&mut self, m: BModuleId, a: Lit, b: Lit) -> Res<Lit> {
        Ok(self.and(m, a.not(), b.not())?.not())
    }

    fn xor(&mut self, m: BModuleId, a: Lit, b: Lit) -> Res<Lit> {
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
        self.ir.xor(m, a, b, None)
    }

    /// The logic of a cell function over the literals of its variables.
    fn build_fn(&mut self, m: BModuleId, f: &Function, lits: &[Lit]) -> Res<Lit> {
        match f {
            Function::TruthTable { bits, .. } => self.table(m, *bits, lits.len(), lits),
            Function::Aig(a) => {
                let mut node = vec![Lit::FALSE];
                node.extend_from_slice(lits);
                let get = |node: &[Lit], l: u32| -> Lit {
                    let v = node.get((l >> 1) as usize).copied().unwrap_or(Lit::FALSE);
                    if l & 1 == 1 { v.not() } else { v }
                };
                for [x, y] in &a.ands {
                    let (x, y) = (get(&node, *x), get(&node, *y));
                    let v = self.and(m, x, y)?;
                    node.push(v);
                }
                Ok(get(&node, a.output))
            }
        }
    }

    /// A truth table of `n` variables, split on the highest variable.
    fn table(&mut self, m: BModuleId, bits: u64, n: usize, lits: &[Lit]) -> Res<Lit> {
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
        let l = self.table(m, lo, v, lits)?;
        let h = self.table(m, hi, v, lits)?;
        if l == h {
            return Ok(l);
        }
        let s = lits[v];
        if l == Lit::FALSE {
            return self.and(m, s, h);
        }
        if h == Lit::FALSE {
            return self.and(m, s.not(), l);
        }
        if l == Lit::TRUE {
            return self.or(m, s.not(), h);
        }
        if h == Lit::TRUE {
            return self.or(m, s, l);
        }
        if h == l.not() {
            return self.xor(m, s, l);
        }
        let a = self.and(m, s, h)?;
        let b = self.and(m, s.not(), l)?;
        self.or(m, a, b)
    }
}

fn pin_text(key: &(String, Option<i32>)) -> String {
    port_text(&key.0, key.1)
}

fn port_text(name: &str, bit: Option<i32>) -> String {
    bit.map_or(name.to_owned(), |b| format!("{name}[{b}]"))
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

fn or_lit(ir: &mut BitIr, m: BModuleId, a: Lit, b: Lit) -> Res<Lit> {
    Ok(ir.and(m, a.not(), b.not(), None)?.not())
}

/// The cut of module `m` with every flop compared by its next-state value: the data, enable and
/// synchronous control fold into the data pin (a mapped flop has the multiplexer or not,
/// whichever is cheaper), and the test enable of a clock gate folds into its gate enable. The
/// nodes of the fold are added to `ir`.
fn folded_cut(ir: &mut BitIr, m: BModuleId) -> Res<Cut> {
    let cut = comb_cut(ir, m);
    let mut outputs = Vec::with_capacity(cut.outputs.len());
    for (p, l) in cut.outputs {
        let CutPoint::Seq { seq, pin } = p else {
            outputs.push((p, l));
            continue;
        };
        let info = ir.seq_info(seq);
        match (info.kind, pin) {
            (sc_bit::NodeKind::Dff, SeqPin::D) => {
                let mut x = info.data;
                if let Some(e) = info.en {
                    let q = Lit::new(info.node, false);
                    let taken = ir.and(m, e, x, None)?;
                    let kept = ir.and(m, e.not(), q, None)?;
                    x = or_lit(ir, m, taken, kept)?;
                }
                if let Some((c, kind)) = info.sync_ctrl {
                    x = match kind {
                        SetReset::Reset => ir.and(m, x, c.not(), None)?,
                        SetReset::Set => or_lit(ir, m, x, c)?,
                    };
                }
                outputs.push((p, x));
            }
            (sc_bit::NodeKind::Dff, SeqPin::En | SeqPin::Sync)
            | (sc_bit::NodeKind::ClockGate, SeqPin::Test) => {}
            (sc_bit::NodeKind::ClockGate, SeqPin::Gate) => {
                let g = if info.data == Lit::FALSE {
                    l
                } else {
                    or_lit(ir, m, l, info.data)?
                };
                outputs.push((p, g));
            }
            _ => outputs.push((p, l)),
        }
    }
    Ok(Cut {
        inputs: cut.inputs,
        outputs,
    })
}

/// The verdict of [`check_netlist`].
#[derive(Debug, Default)]
pub struct NetlistCheck {
    /// The outputs the solver did not decide within its budget (`CHK0002`).
    pub warnings: Vec<Diagnostic>,
}

/// Imports the netlist of `design` (below its top, hierarchy kept) and compares each module
/// with the module of `gold` of the same name, paired by `sc_bit::name_key`. A register is
/// compared by its next-state value (see `folded_cut`).
///
/// This is a self-check of the mapping, never the sign-off. A failure leaves everything as it
/// was: `gold` is cloned for the fold, and the design is only read.
///
/// # Errors
/// `SYN0518` when the design has no top; the errors of [`import`]; `CHK0001` (the pass is
/// `synth.map`, with the module, the output and a counterexample) for an output that differs;
/// `CHK0101` for a module or cut point without a partner, and the other errors of
/// `sc_check::check_comb`.
pub fn check_netlist(
    gold: &BitIr,
    design: &Design,
    opts: &CheckOpts,
    job: &Job,
) -> Result<NetlistCheck, Vec<Diagnostic>> {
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
    let (mut imp, _) = import(design, top, false)?;
    let by_name: BTreeMap<String, BModuleId> = imp
        .modules()
        .into_iter()
        .map(|m| (imp.module_name(m).to_owned(), m))
        .collect();
    let mut gold = gold.clone();
    let mut out = NetlistCheck::default();
    for gm in gold.modules() {
        let name = gold.module_name(gm).to_owned();
        let Some(&im) = by_name.get(&name) else {
            return Err(vec![Diagnostic::new(
                CHK0101,
                format!("synth.map: module {name} of the Bit IR is not in the netlist"),
            )]);
        };
        let cg = folded_cut(&mut gold, gm).map_err(|e| vec![e])?;
        let ci = folded_cut(&mut imp, im).map_err(|e| vec![e])?;
        let kg = sc_bit::name_key(&gold, gm);
        let ki = sc_bit::name_key(&imp, im);
        let pairs = sc_check::pair(&cg, &ci, &kg, &ki).map_err(|mut e| {
            e.message = format!("synth.map: module {name}: {}", e.message);
            vec![e]
        })?;
        let rep = check_comb(
            (&gold, gm),
            (&imp, im),
            &pairs,
            opts,
            &mut BatSolver::new(),
            job,
        )
        .map_err(|e| vec![e])?;
        let mut errors = Vec::new();
        for d in rep.diagnostics(&kg) {
            let is_diff = *d.code() == CHK0001;
            let msg = format!("synth.map: module {name}: {}", d.message);
            let nd = if is_diff {
                Diagnostic::new(CHK0001, msg).with_payload(serde_json::json!({
                    "pass": "synth.map",
                    "module": name,
                }))
            } else {
                debug_assert_eq!(*d.code(), CHK0002);
                Diagnostic::new(CHK0002, msg)
            };
            if is_diff {
                errors.push(nd);
            } else {
                out.warnings.push(nd);
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::netlist::reg_name;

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
