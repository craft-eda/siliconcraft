//! The mapping of the Verilog parse model onto the equivalence model.
//!
//! # Rules
//!
//! - One model module per netlist module that the top reaches, in file order. Modules that the
//!   top does not reach are not read.
//! - Ports: the header order. A scalar port is named `p`, a vector port `p[msb:lsb]` with the
//!   declared bounds; the characters `\ , . [ ]` of a name are escaped with a backslash so the
//!   name is one identifier. Bit 0 of a signal is the rightmost declared position (index `lsb`
//!   of `[msb:lsb]`, whichever of the two is larger), so `[0:7]` has index 7 at bit 0. An
//!   `inout` port is a wire port: it has no model port, see Wires.
//! - Nets are joined by name only. A net has one signal, made when the net is first read or
//!   is a port; a net that nothing reads has none. Every bit of a net has at most one driver:
//!   an input port, a supply, an output pin of an instance, or the right side of an `assign`.
//!   A second driver of a bit is refused (`EQV0410`). A bit with no driver is
//!   `Op::Tristate{en: 0, d: x}`, which is z, as on the gold side.
//! - Undeclared names are refused, not made implicit (`EQV0403`). Widths must agree exactly
//!   (`EQV0407`).
//! - Constants: `0` and `1` as written. An `x` is a constant x: the gold side reads it as
//!   x and the implementation side as a free value (the model's rule for an x primary). A `z`
//!   read by an instance input or the right side of an `assign` is a constant z, which the
//!   model refuses where it reaches logic (`EQV0311`); on the driven side of an `assign` a `z`
//!   bit drives nothing, so the bit stays undriven or keeps its other driver.
//! - `assign l = r` makes each bit of `l` a copy of the same position of `r`.
//! - Instances of netlist modules are `InstTarget::Module`, bound by port name (or by position
//!   when the instance connects by position); an unconnected input is an undriven net, an
//!   unconnected output a signal that nothing reads.
//! - An instance of a library cell with a function is an instance of the functional module of
//!   the cell (`sc_equiv_model::cells::functional_module`), built once for each distinct
//!   cell and appended to the model after the netlist modules; a pin the netlist leaves open
//!   reads an undriven net or drives a signal that nothing reads. A cell that cannot be built
//!   (`EQV0336` to `EQV0338` and `EQV0343`) stops the run, reported once for the cell. A cell without a
//!   function is an `InstTarget::Cell` black box with the pin directions of the Liberty
//!   library; pins the netlist leaves unconnected are not bound. A connection of such a cell
//!   has the width of its pin or bus in the library (`EQV0413`), a bus runs down to bit 0
//!   (`EQV0347`) and its type numbers its members (`EQV0349`). A bus, and only a bus, may be
//!   bound bit by bit (`.\d[3] (x)`): each bit once (`EQV0409`, also for a scalar pin) and
//!   below its width (`EQV0414`), at most `MAX_BITS` wide (`EQV0415`); a bit left out is an
//!   open pin. An integrated clock gate
//!   cell becomes a `ClockGate`, and a cell instance of the other pins only when one of them is
//!   neither the enable nor the test enable ([`CellLib::split_gate`], `GateSplit::keeps_instance`).
//! - An instance of a cell that cannot change a logic value (`CellLib::inert`) is mapped like
//!   any other and marked: `sc_equiv_model::left_out` decides whether the check leaves it out.
//!
//! # Cost
//!
//! Linear in the size of the netlist: every module is read about three times, every
//! connection bit costs a constant number of steps and a constant number of nodes per run of
//! consecutive bits. The Liberty library is consulted once per distinct master (a hash map
//! of pin directions per cell), never once per instance. Instances in a module of `n`
//! instances need `O(n)` memory beyond the model.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use sc_api::diag::{Code, Diagnostic};
use sc_equiv_model::cells::{CellLib, PinShape};
use sc_equiv_model::codes::{EQV0347, EQV0349};
use sc_equiv_model::ir::{
    Bit4, Bits4, ClockGate, Conn, DeclName, Dir, Inst, InstTarget, Model, Module, ModuleId,
    NamePiece, Node, Op, Port, Selector, Sig, SigId,
};
use sc_equiv_model::ir::{Wire, WireMember};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_verilog::model::{
    Assign, Bit, Conns, DeclKind, Expr, Instance, Module as VModule, Netlist, Sel,
};

use crate::codes::{
    EQV0401, EQV0402, EQV0403, EQV0404, EQV0406, EQV0407, EQV0408, EQV0409, EQV0410, EQV0411,
    EQV0412, EQV0413, EQV0414, EQV0415, EQV0416, EQV0417, EQV0418,
};
use crate::deps::CellDeps;

/// The widest expression or net the mapping accepts, in bits.
const MAX_BITS: u64 = 1 << 24;
/// The most diagnostics one mapping keeps.
const MAX_ERRS: usize = 200;

/// Maps the module `top` of `nl` and the modules it instantiates onto the equivalence model.
///
/// `cells` gives the pins, clock gates and functions of the library cells. A cell without a
/// function is a black box without dependency data here, so a ring through it is refused as a
/// loop; use [`map_netlist_with`] with the [`CellDeps`] of the library to read the registered
/// outputs of black boxes.
/// `rules` is the rule set the model is checked under (the mapping itself applies none).
///
/// The model is returned only after the verifier of the model has accepted it.
///
/// # Errors
///
/// `EQV0401` to `EQV0412`, and every error of the verifier of the model.
pub fn map_netlist(
    nl: &Netlist<'_>,
    top: &str,
    cells: &CellLib,
    rules: &Rules,
) -> Result<Model, Vec<Diagnostic>> {
    map_netlist_with(nl, top, cells, &CellDeps::default(), rules)
}

/// As [`map_netlist`], with the combinational dependencies of the library cells.
///
/// # Errors
///
/// As [`map_netlist`].
#[allow(
    clippy::too_many_lines,
    reason = "the passes over the modules, then the assembly of the model and its wires"
)]
pub fn map_netlist_with(
    nl: &Netlist<'_>,
    top: &str,
    cells: &CellLib,
    deps: &CellDeps,
    rules: &Rules,
) -> Result<Model, Vec<Diagnostic>> {
    let _ = rules;
    let mut errs = Errs::default();
    let mut midx: HashMap<&str, usize> = HashMap::with_capacity(nl.modules.len());
    for (i, m) in nl.modules.iter().enumerate() {
        if midx.insert(m.text(m.name), i).is_some() {
            errs.add(
                EQV0402,
                format!("the netlist defines module `{}` twice", m.text(m.name)),
            );
        }
    }
    let Some(&top_i) = midx.get(top) else {
        errs.add(
            EQV0401,
            format!("the netlist has no module `{top}` to use as the top"),
        );
        return Err(errs.0);
    };
    if !errs.0.is_empty() {
        return Err(errs.0);
    }
    // The modules the top reaches.
    let mut seen = vec![false; nl.modules.len()];
    seen[top_i] = true;
    let mut todo = vec![top_i];
    while let Some(i) = todo.pop() {
        for inst in &nl.modules[i].insts {
            if let Some(&j) = midx.get(nl.modules[i].text(inst.master))
                && !seen[j]
            {
                seen[j] = true;
                todo.push(j);
            }
        }
    }
    let mut ids: HashMap<&str, ModuleId> = HashMap::new();
    let mut order = Vec::new();
    for (i, m) in nl.modules.iter().enumerate() {
        if seen[i] {
            let id = ModuleId(u32::try_from(order.len()).unwrap_or(u32::MAX));
            ids.insert(m.text(m.name), id);
            order.push(i);
        }
    }
    // Pass one: the declarations and the port summary of each module.
    let mut sums: Vec<Option<Summary>> = (0..nl.modules.len()).map(|_| None).collect();
    let mut locals: Vec<Option<Local>> = (0..nl.modules.len()).map(|_| None).collect();
    for &i in &order {
        let (local, sum) = declare(&nl.modules[i], &mut errs);
        locals[i] = Some(local);
        sums[i] = Some(sum);
    }
    if !errs.0.is_empty() {
        return Err(errs.0);
    }
    // Pass two: the bodies.
    let world = World {
        midx: &midx,
        ids: &ids,
        sums: &sums,
        cells,
        deps,
        first_extra: u32::try_from(order.len()).unwrap_or(u32::MAX),
    };
    let mut cache = Cache::default();
    let mut mapped = Vec::with_capacity(order.len());
    for &i in &order {
        let Some(local) = locals[i].take() else {
            continue;
        };
        mapped.push(map_module(
            &world,
            &mut cache,
            &nl.modules[i],
            local,
            &mut errs,
        ));
    }
    errs.0.append(&mut cache.errs);
    if !errs.0.is_empty() {
        return Err(errs.0);
    }
    let mut wires = std::collections::BTreeMap::new();
    let modules: Vec<Module> = mapped
        .into_iter()
        .enumerate()
        .map(|(k, (m, w))| {
            if !w.is_empty() {
                wires.insert(u32::try_from(k).unwrap_or(u32::MAX), w);
            }
            m
        })
        .collect();
    let mut modules = modules;
    modules.append(&mut cache.extra);
    let top_id = ids.get(top).copied().unwrap_or(ModuleId(0));
    let model = Model {
        modules,
        top: top_id,
        wires,
    };
    verify(&model)?;
    Ok(model)
}

#[derive(Default)]
struct Errs(Vec<Diagnostic>);

impl Errs {
    fn add(&mut self, code: Code, msg: String) {
        if self.0.len() < MAX_ERRS {
            self.0.push(Diagnostic::new(code, msg));
        }
    }
}

/// The state of one net bit: who drives it.
#[derive(Clone, Copy, Debug)]
enum BitState {
    /// No driver yet.
    Free,
    /// The whole net is driven by its own signal (an input port or an output pin bound to the
    /// whole net).
    Direct,
    /// A constant.
    Const(Bit4),
    /// Bit `offset` of the signal.
    Src(SigId, u32),
    /// A copy of bit `offset` of another net (an `assign`); resolved to its source in
    /// `finish`.
    Alias(usize, u32),
}

struct Net<'a> {
    name: &'a str,
    msb: i32,
    lsb: i32,
    scalar: bool,
    width: u32,
    base: usize,
    sig: Option<SigId>,
    dir: Option<Dir>,
    inout: bool,
    supply: Option<bool>,
}

impl Net<'_> {
    /// The model bit (0 = rightmost declared position) of index `k`.
    fn offset(&self, k: i32) -> Option<u32> {
        if self.scalar {
            return None;
        }
        let d = if self.msb >= self.lsb {
            i64::from(k) - i64::from(self.lsb)
        } else {
            i64::from(self.lsb) - i64::from(k)
        };
        u32::try_from(d).ok().filter(|d| *d < self.width)
    }

    /// The declared index of model bit `off`.
    fn index(&self, off: u32) -> i64 {
        if self.msb >= self.lsb {
            i64::from(self.lsb) + i64::from(off)
        } else {
            i64::from(self.lsb) - i64::from(off)
        }
    }

    fn label(&self, off: u32) -> String {
        if self.scalar {
            format!("`{}`", self.name)
        } else {
            format!("`{}[{}]`", self.name, self.index(off))
        }
    }
}

struct Local<'a> {
    nets: Vec<Net<'a>>,
    bits: Vec<BitState>,
    by_name: HashMap<&'a str, usize>,
    /// The nets of the port list that are inputs or outputs, in order.
    header: Vec<usize>,
    /// The `inout` nets of the port list.
    inout_header: Vec<usize>,
}

struct PortSum {
    text: String,
    /// The plain name of the port (the name a wire member uses).
    name: String,
    dir: Dir,
    width: u32,
    /// A wire port: it has no model port and no connection.
    inout: bool,
}

struct Summary<'a> {
    ports: Vec<PortSum>,
    by_name: HashMap<&'a str, usize>,
}

struct World<'w, 'a> {
    midx: &'w HashMap<&'a str, usize>,
    ids: &'w HashMap<&'a str, ModuleId>,
    sums: &'w [Option<Summary<'a>>],
    cells: &'a CellLib,
    deps: &'a CellDeps,
    first_extra: u32,
}

struct CellEntry<'a> {
    dirs: HashMap<&'a str, Dir>,
    /// The `inout` pins of the cell: its wire pins.
    inouts: HashSet<&'a str>,
    gate: bool,
    target: InstTarget,
}

#[derive(Default)]
struct Cache<'a> {
    cells: HashMap<&'a str, Option<Rc<CellEntry<'a>>>>,
    extra: Vec<Module>,
    errs: Vec<Diagnostic>,
}

impl<'a> Cache<'a> {
    fn cell(&mut self, w: &World<'_, 'a>, master: &'a str) -> Option<Rc<CellEntry<'a>>> {
        if let Some(e) = self.cells.get(master) {
            return e.clone();
        }
        let entry = self.build(w, master).map(Rc::new);
        self.cells.insert(master, entry.clone());
        entry
    }

    fn build(&mut self, w: &World<'_, 'a>, master: &'a str) -> Option<CellEntry<'a>> {
        let info = w.cells.get(master)?;
        let dirs: HashMap<&'a str, Dir> = info.pins.iter().map(|(n, d)| (n.as_str(), *d)).collect();
        let gate = info.clock_gate.is_some();
        let plain = || {
            let mut t = w.deps.target(master);
            t.inert = w.cells.inert(master);
            InstTarget::Cell(t)
        };
        let target = if gate {
            plain()
        } else {
            match sc_equiv_model::cells::functional_module(w.cells, master) {
                Ok(Some(m)) => {
                    let id = ModuleId(
                        w.first_extra + u32::try_from(self.extra.len()).unwrap_or(u32::MAX),
                    );
                    self.extra.push(m);
                    InstTarget::Module(id)
                }
                Ok(None) => plain(),
                Err(mut e) => {
                    self.errs.append(&mut e);
                    plain()
                }
            }
        };
        let inouts: HashSet<&'a str> = info.inouts.iter().map(String::as_str).collect();
        Some(CellEntry {
            dirs,
            inouts,
            gate,
            target,
        })
    }
}

/// The bus name and the bit of a pin name `base[k]`.
fn bus_bit(name: &str) -> Option<(&str, u32)> {
    let open = name.rfind('[')?;
    let k = name.get(open + 1..)?.strip_suffix(']')?.parse().ok()?;
    Some((&name[..open], k))
}

/// The declared name of a port or net: the name as one identifier and the bounds.
fn decl_name(name: &str, range: Option<(i32, i32)>) -> DeclName {
    let mut prefix = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '\\' | ',' | '.' | '[' | ']') {
            prefix.push('\\');
        }
        prefix.push(c);
    }
    DeclName::from_pieces(vec![NamePiece {
        prefix,
        selectors: range
            .map(|(m, l)| Selector::Range {
                msb: i64::from(m),
                lsb: i64::from(l),
            })
            .into_iter()
            .collect(),
        written: None,
    }])
}

fn bit4(b: Bit) -> Bit4 {
    match b {
        Bit::Zero => Bit4::Zero,
        Bit::One => Bit4::One,
        Bit::X => Bit4::X,
        Bit::Z => Bit4::Z,
    }
}

/// Pass one for a module: the nets, the port list and the port summary.
#[allow(
    clippy::too_many_lines,
    reason = "one pass over the declarations, the port list and the first bit states"
)]
fn declare<'a>(m: &'a VModule<'a>, errs: &mut Errs) -> (Local<'a>, Summary<'a>) {
    let mname = m.text(m.name);
    let mut nets: Vec<Net<'a>> = Vec::new();
    let mut by_name: HashMap<&'a str, usize> = HashMap::new();
    for d in &m.decls {
        let (scalar, msb, lsb) = match d.range {
            None => (true, 0, 0),
            Some((a, b)) => (false, a, b),
        };
        let width = if scalar {
            1
        } else {
            (i64::from(msb) - i64::from(lsb)).unsigned_abs() + 1
        };
        for n in &d.names {
            let name = m.text(*n);
            if width > MAX_BITS {
                errs.add(
                    EQV0407,
                    format!(
                        "module `{mname}`: net `{name}` has {width} bits, more than {MAX_BITS}"
                    ),
                );
                continue;
            }
            let i = if let Some(&i) = by_name.get(name) {
                let net = &nets[i];
                if net.scalar != scalar || (!scalar && (net.msb, net.lsb) != (msb, lsb)) {
                    errs.add(
                        EQV0404,
                        format!(
                            "module `{mname}`: `{name}` is declared twice with different ranges"
                        ),
                    );
                }
                i
            } else {
                nets.push(Net {
                    name,
                    msb,
                    lsb,
                    scalar,
                    width: u32::try_from(width).unwrap_or(u32::MAX),
                    base: 0,
                    sig: None,
                    dir: None,
                    inout: false,
                    supply: None,
                });
                by_name.insert(name, nets.len() - 1);
                nets.len() - 1
            };
            let net = &mut nets[i];
            let want = match d.kind {
                DeclKind::Input => Some(Dir::In),
                DeclKind::Output => Some(Dir::Out),
                DeclKind::Inout => {
                    net.inout = true;
                    None
                }
                DeclKind::Wire => None,
                DeclKind::Supply0 => {
                    net.supply = Some(false);
                    None
                }
                DeclKind::Supply1 => {
                    net.supply = Some(true);
                    None
                }
            };
            if let Some(dir) = want {
                if net.dir.is_some_and(|old| old != dir) {
                    errs.add(
                        EQV0404,
                        format!("module `{mname}`: `{name}` is declared as input and as output"),
                    );
                }
                net.dir = Some(dir);
            }
        }
    }
    let mut base = 0usize;
    for net in &mut nets {
        net.base = base;
        base += net.width as usize;
    }
    let mut bits = vec![BitState::Free; base];
    let mut in_header = vec![false; nets.len()];
    let mut header = Vec::with_capacity(m.ports.len());
    let mut inout_header = Vec::new();
    let mut ports = Vec::with_capacity(m.ports.len());
    let mut sum_names: HashMap<&'a str, usize> = HashMap::new();
    for p in &m.ports {
        let name = m.text(*p);
        let Some(&i) = by_name.get(name) else {
            errs.add(
                EQV0404,
                format!("module `{mname}`: the port `{name}` has no declaration"),
            );
            continue;
        };
        if nets[i].inout && nets[i].dir.is_none() {
            if std::mem::replace(&mut in_header[i], true) {
                errs.add(
                    EQV0404,
                    format!("module `{mname}`: the port list repeats `{name}`"),
                );
                continue;
            }
            inout_header.push(i);
            let net = &nets[i];
            sum_names.insert(name, ports.len());
            ports.push(PortSum {
                text: name.to_owned(),
                name: name.to_owned(),
                dir: Dir::In,
                width: net.width,
                inout: true,
            });
            continue;
        }
        let Some(dir) = nets[i].dir else {
            errs.add(
                EQV0404,
                format!("module `{mname}`: the port `{name}` is declared neither input nor output"),
            );
            continue;
        };
        if std::mem::replace(&mut in_header[i], true) {
            errs.add(
                EQV0404,
                format!("module `{mname}`: the port list repeats `{name}`"),
            );
            continue;
        }
        header.push(i);
        let net = &nets[i];
        let range = (!net.scalar).then_some((net.msb, net.lsb));
        sum_names.insert(name, ports.len());
        ports.push(PortSum {
            text: decl_name(name, range).to_string(),
            name: name.to_owned(),
            dir,
            width: net.width,
            inout: false,
        });
    }
    for (i, net) in nets.iter().enumerate() {
        if (net.dir.is_some() || net.inout) && !in_header[i] {
            errs.add(
                EQV0404,
                format!(
                    "module `{mname}`: `{}` is declared as a port but not in the port list",
                    net.name
                ),
            );
        }
        let state = match (net.dir, net.supply) {
            (Some(Dir::In), _) => Some(BitState::Direct),
            (_, Some(s)) => Some(BitState::Const(if s { Bit4::One } else { Bit4::Zero })),
            _ => None,
        };
        if let Some(state) = state {
            bits[net.base..net.base + net.width as usize].fill(state);
        }
    }
    (
        Local {
            nets,
            bits,
            by_name,
            header,
            inout_header,
        },
        Summary {
            ports,
            by_name: sum_names,
        },
    )
}

/// One bit of an expression, before signals are chosen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum P {
    Net(usize, u32),
    Const(Bit4),
}

/// One bit of a value to build, in terms of signals.
#[derive(Clone, Copy)]
enum Q {
    Sig(SigId, u32),
    Const(Bit4),
    Undriven,
}

/// A run of bits that one node can build.
enum Piece {
    Sig {
        sig: SigId,
        lo: u32,
        len: u32,
    },
    /// Bits, most significant first.
    Const(Vec<Bit4>),
    Undriven(u32),
}

impl Piece {
    fn width(&self) -> u32 {
        match self {
            Piece::Sig { len, .. } | Piece::Undriven(len) => *len,
            Piece::Const(b) => u32::try_from(b.len()).unwrap_or(u32::MAX),
        }
    }
}

struct Cx<'w, 'a, 'c> {
    w: &'w World<'w, 'a>,
    cache: &'c mut Cache<'a>,
    mname: &'a str,
    /// The source bytes the names of the module point into.
    src: &'a [u8],
    local: Local<'a>,
    sigs: Vec<Sig>,
    nodes: Vec<Node>,
    consts: HashMap<Vec<Bit4>, SigId>,
    ports: Vec<Port>,
    insts: Vec<Inst>,
    clock_gates: Vec<ClockGate>,
    /// Nets whose signal was made and whose driver is not built yet.
    pending: Vec<usize>,
    errs: &'c mut Errs,
    /// For each net bit (as `local.bits`), whether it is on a wire: it touches an `inout` port
    /// or pin of this module or of an instance in it.
    wire: Vec<bool>,
    /// Whether any bit is on a wire; a module with none pays nothing for the wires.
    any_wire: bool,
    /// The members of the wires, by net bit.
    members: std::collections::BTreeMap<(usize, u32), Vec<WireMember>>,
    /// While true, errors are not kept: the first sweep over the connections only marks bits.
    quiet: bool,
}

/// What a connection is on a wire.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Pin,
    Drive,
    Load,
}

/// A wire member of an instance that is not made yet (its position is known once the instance
/// is pushed).
struct Pend {
    net: usize,
    off: u32,
    role: Role,
    pin: String,
    bit: u32,
}

fn map_module<'w, 'a>(
    w: &'w World<'w, 'a>,
    cache: &mut Cache<'a>,
    vm: &'a VModule<'a>,
    local: Local<'a>,
    errs: &mut Errs,
) -> (Module, Vec<Wire>) {
    let nbits = local.bits.len();
    let mut cx = Cx {
        w,
        cache,
        mname: vm.text(vm.name),
        src: vm.src,
        local,
        sigs: Vec::new(),
        nodes: Vec::new(),
        consts: HashMap::new(),
        ports: Vec::new(),
        insts: Vec::new(),
        clock_gates: Vec::new(),
        pending: Vec::new(),
        errs,
        wire: vec![false; nbits],
        any_wire: false,
        members: std::collections::BTreeMap::new(),
        quiet: false,
    };
    cx.mark_wires(vm);
    for k in 0..cx.local.header.len() {
        let n = cx.local.header[k];
        let sig = cx.net_sig(n);
        let net = &cx.local.nets[n];
        let range = (!net.scalar).then_some((net.msb, net.lsb));
        let dir = net.dir.unwrap_or(Dir::In);
        let name = decl_name(net.name, range);
        cx.ports.push(Port { name, dir, sig });
    }
    for k in 0..cx.local.inout_header.len() {
        let n = cx.local.inout_header[k];
        let (name, width) = (cx.local.nets[n].name, cx.local.nets[n].width);
        for off in 0..width {
            cx.members
                .entry((n, off))
                .or_default()
                .push(WireMember::Port {
                    name: name.to_owned(),
                    bit: off,
                });
        }
    }
    for inst in &vm.insts {
        cx.instance(inst);
    }
    for a in &vm.assigns {
        cx.assign(a);
    }
    cx.finish();
    let wires = std::mem::take(&mut cx.members)
        .into_values()
        .map(|members| Wire { members })
        .collect();
    let module = Module {
        name: cx.mname.to_owned(),
        ports: cx.ports,
        sigs: cx.sigs,
        nodes: cx.nodes,
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: cx.clock_gates,
        insts: cx.insts,
    };
    (module, wires)
}

impl<'a> Cx<'_, 'a, '_> {
    fn err(&mut self, code: Code, msg: impl AsRef<str>) {
        if self.quiet {
            return;
        }
        let m = format!("module `{}`: {}", self.mname, msg.as_ref());
        self.errs.add(code, m);
    }

    /// The instance name `text` as a path (`/` separates the names), or `EQV0354`.
    fn inst_path(&mut self, text: &str) -> Option<sc_core::hier_name::HierPath> {
        match sc_equiv_model::ir::net_inst_name(text) {
            Ok(p) => Some(p),
            Err(mut d) => {
                if !self.quiet {
                    d.message = format!("module `{}`: {}", self.mname, d.message);
                    self.errs.0.push(d);
                }
                None
            }
        }
    }

    fn new_sig(&mut self, width: u32, name: Option<DeclName>) -> SigId {
        self.sigs.push(Sig { width, name });
        SigId(u32::try_from(self.sigs.len() - 1).unwrap_or(u32::MAX))
    }

    fn net_sig(&mut self, n: usize) -> SigId {
        if let Some(s) = self.local.nets[n].sig {
            return s;
        }
        let net = &self.local.nets[n];
        let range = (!net.scalar).then_some((net.msb, net.lsb));
        let name = decl_name(net.name, range);
        let s = self.new_sig(net.width, Some(name));
        self.local.nets[n].sig = Some(s);
        self.pending.push(n);
        s
    }

    fn node(&mut self, op: Op, args: Vec<SigId>, width: u32) -> SigId {
        let out = self.new_sig(width, None);
        self.nodes.push(Node { op, args, out });
        out
    }

    fn const_sig(&mut self, bits: Vec<Bit4>) -> SigId {
        // A constant with an x bit is a free value on the implementation side: each
        // occurrence is its own node, so two readers do not get one shared value.
        let shareable = !bits.contains(&Bit4::X);
        if shareable && let Some(s) = self.consts.get(&bits) {
            return *s;
        }
        let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
        let s = self.node(Op::Const(Bits4::new(bits.clone())), Vec::new(), width);
        if shareable {
            self.consts.insert(bits, s);
        }
        s
    }

    fn state(&self, n: usize, off: u32) -> BitState {
        let net = &self.local.nets[n];
        self.local.bits[net.base + off as usize]
    }

    fn set_state(&mut self, n: usize, off: u32, s: BitState) {
        let at = self.local.nets[n].base + off as usize;
        self.local.bits[at] = s;
    }

    /// The bits of `e`, most significant first.
    fn flatten(&mut self, e: &'a Expr, out: &mut Vec<P>, what: &str) -> bool {
        match e {
            Expr::Ref { name, sel } => {
                let Some(&n) = self.local.by_name.get(name.text(self.src)) else {
                    self.err(
                        EQV0403,
                        format!("{what}: the net `{}` is not declared", name.text(self.src)),
                    );
                    return false;
                };
                let net = &self.local.nets[n];
                let width = net.width;
                let lo_hi = match sel {
                    None => Some((0, width - 1)),
                    Some(Sel::Bit(i)) => net.offset(*i).map(|o| (o, o)),
                    Some(Sel::Part(a, b)) => match (net.offset(*a), net.offset(*b)) {
                        (Some(hi), Some(lo)) if hi >= lo => Some((lo, hi)),
                        _ => None,
                    },
                };
                let Some((lo, hi)) = lo_hi else {
                    let text = match sel {
                        Some(Sel::Bit(i)) => format!("[{i}]"),
                        Some(Sel::Part(a, b)) => format!("[{a}:{b}]"),
                        None => String::new(),
                    };
                    let range = if net.scalar {
                        "a scalar".to_owned()
                    } else {
                        format!("declared [{}:{}]", net.msb, net.lsb)
                    };
                    self.err(
                        EQV0406,
                        format!(
                            "{what}: the select `{}{text}` does not fit the net, {range}",
                            name.text(self.src)
                        ),
                    );
                    return false;
                };
                if out.len() as u64 + u64::from(hi - lo) + 1 > MAX_BITS {
                    self.err(
                        EQV0407,
                        format!("{what}: the expression is wider than {MAX_BITS} bits"),
                    );
                    return false;
                }
                out.extend((lo..=hi).rev().map(|o| P::Net(n, o)));
            }
            Expr::Const(c) => {
                if out.len() as u64 + c.value.len() as u64 > MAX_BITS {
                    self.err(
                        EQV0407,
                        format!("{what}: the expression is wider than {MAX_BITS} bits"),
                    );
                    return false;
                }
                out.extend(c.value.iter().map(|b| P::Const(bit4(*b))));
            }
            Expr::Concat(es) => {
                for e in es {
                    if !self.flatten(e, out, what) {
                        return false;
                    }
                }
            }
            Expr::Repl(n, es) => {
                let mut one = Vec::new();
                for e in es {
                    if !self.flatten(e, &mut one, what) {
                        return false;
                    }
                }
                if out.len() as u64 + one.len() as u64 * u64::from(*n) > MAX_BITS {
                    self.err(
                        EQV0407,
                        format!("{what}: the expression is wider than {MAX_BITS} bits"),
                    );
                    return false;
                }
                for _ in 0..*n {
                    out.extend_from_slice(&one);
                }
            }
        }
        true
    }

    /// Groups bits, most significant first, into runs.
    fn pieces(items: &[Q]) -> Vec<Piece> {
        let mut out: Vec<Piece> = Vec::new();
        for q in items {
            match (*q, out.last_mut()) {
                (Q::Sig(s, o), Some(Piece::Sig { sig, lo, len })) if *sig == s && *lo == o + 1 => {
                    *lo = o;
                    *len += 1;
                }
                (Q::Sig(s, o), _) => out.push(Piece::Sig {
                    sig: s,
                    lo: o,
                    len: 1,
                }),
                (Q::Const(b), Some(Piece::Const(bits))) => bits.push(b),
                (Q::Const(b), _) => out.push(Piece::Const(vec![b])),
                (Q::Undriven, Some(Piece::Undriven(n))) => *n += 1,
                (Q::Undriven, _) => out.push(Piece::Undriven(1)),
            }
        }
        out
    }

    fn rev_bits(bits: &[Bit4]) -> Vec<Bit4> {
        bits.iter().rev().copied().collect()
    }

    /// The op and operands that build `p`; `None` for a piece that is a whole signal.
    fn piece_op(&mut self, p: &Piece) -> (Op, Vec<SigId>) {
        match p {
            Piece::Sig { sig, lo, len } => {
                if *lo == 0 && self.sigs[sig.index()].width == *len {
                    (Op::Concat, vec![*sig])
                } else {
                    (
                        Op::Slice {
                            lo: *lo,
                            width: *len,
                        },
                        vec![*sig],
                    )
                }
            }
            Piece::Const(bits) => (Op::Const(Bits4::new(Self::rev_bits(bits))), Vec::new()),
            Piece::Undriven(n) => {
                let en = self.const_sig(vec![Bit4::Zero]);
                let d = self.const_sig(vec![Bit4::X; *n as usize]);
                (Op::Tristate { en, d }, Vec::new())
            }
        }
    }

    /// The signal of one piece; a whole signal is itself, a constant is shared.
    fn piece_sig(&mut self, p: &Piece) -> SigId {
        match p {
            Piece::Sig { sig, lo, len } if *lo == 0 && self.sigs[sig.index()].width == *len => *sig,
            Piece::Const(bits) => self.const_sig(Self::rev_bits(bits)),
            _ => {
                let (op, args) = self.piece_op(p);
                self.node(op, args, p.width())
            }
        }
    }

    /// Builds the value of `pieces` (most significant first). With `target`, the last node
    /// drives `target`, which has the width of the value.
    fn emit(&mut self, pieces: &[Piece], target: Option<SigId>) -> SigId {
        if let [p] = pieces {
            return match target {
                None => self.piece_sig(p),
                Some(t) => {
                    let (op, args) = self.piece_op(p);
                    self.nodes.push(Node { op, args, out: t });
                    t
                }
            };
        }
        let args: Vec<SigId> = pieces.iter().map(|p| self.piece_sig(p)).collect();
        let width: u32 = pieces.iter().map(Piece::width).sum();
        match target {
            Some(t) => {
                self.nodes.push(Node {
                    op: Op::Concat,
                    args,
                    out: t,
                });
                t
            }
            None => self.node(Op::Concat, args, width),
        }
    }

    /// The signal that reads the bits of `parts`.
    fn read_parts(&mut self, parts: &[P]) -> SigId {
        let items: Vec<Q> = parts
            .iter()
            .map(|p| match *p {
                P::Net(n, o) => Q::Sig(self.net_sig(n), o),
                P::Const(b) => Q::Const(b),
            })
            .collect();
        let pieces = Self::pieces(&items);
        self.emit(&pieces, None)
    }

    /// An undriven signal of the given width.
    fn undriven(&mut self, width: u32) -> SigId {
        self.emit(&[Piece::Undriven(width)], None)
    }

    /// The signal and the width of the value of `e`.
    fn read(&mut self, e: &'a Expr, what: &str) -> Option<(SigId, u32)> {
        let mut parts = Vec::new();
        if !self.flatten(e, &mut parts, what) {
            return None;
        }
        let w = u32::try_from(parts.len()).unwrap_or(u32::MAX);
        Some((self.read_parts(&parts), w))
    }

    fn two_drivers(&mut self, n: usize, off: u32, who: &str) {
        let label = self.local.nets[n].label(off);
        self.err(
            EQV0410,
            format!("{who}: the net bit {label} already has a driver"),
        );
    }

    /// The signal that `e` is driven from, a pin of `width` bits. The bits of the nets of `e`
    /// get the signal as their driver.
    fn drive(&mut self, e: &'a Expr, width: Option<u32>, what: &str) -> Option<SigId> {
        let mut parts = Vec::new();
        if !self.flatten(e, &mut parts, what) {
            return None;
        }
        self.drive_parts(&parts, width, what)
    }

    /// [`Self::drive`] for the flattened bits `parts`, the most significant first.
    fn drive_parts(&mut self, parts: &[P], width: Option<u32>, what: &str) -> Option<SigId> {
        let w = u32::try_from(parts.len()).unwrap_or(u32::MAX);
        if parts.iter().any(|p| matches!(p, P::Const(_))) {
            self.err(
                EQV0411,
                format!("{what}: an output pin is connected to a constant"),
            );
            return None;
        }
        if let Some(want) = width.filter(|x| *x != w) {
            self.err(
                EQV0407,
                format!("{what}: the pin has {want} bits and the connection {w}"),
            );
            return None;
        }
        // The whole net, in order: the net's own signal is the pin's.
        if let Some(&P::Net(n, top)) = parts.first() {
            let whole = self.local.nets[n].width == w
                && top == w - 1
                && parts
                    .iter()
                    .enumerate()
                    .all(|(i, p)| *p == P::Net(n, w - 1 - u32::try_from(i).unwrap_or(0)));
            if whole {
                let bad = (0..w).find(|o| !matches!(self.state(n, *o), BitState::Free));
                if let Some(o) = bad {
                    self.two_drivers(n, o, what);
                    return None;
                }
                for o in 0..w {
                    self.set_state(n, o, BitState::Direct);
                }
                return Some(self.net_sig(n));
            }
        }
        // A pin of one bit that drives one net bit carries the declared name of that bit: the
        // net has no signal of its own (its bit is an alias of the pin), and the name is what
        // pairs a flop with the register of the other design.
        let name = match parts {
            [P::Net(n, off)] => {
                let net = &self.local.nets[*n];
                let idx = i32::try_from(net.index(*off)).unwrap_or(0);
                Some(decl_name(net.name, (!net.scalar).then_some((idx, idx))))
            }
            _ => None,
        };
        let pin = self.new_sig(w, name);
        let mut ok = true;
        for (i, p) in parts.iter().enumerate() {
            let P::Net(n, off) = *p else { continue };
            let j = w - 1 - u32::try_from(i).unwrap_or(0);
            if matches!(self.state(n, off), BitState::Free) {
                self.set_state(n, off, BitState::Src(pin, j));
            } else {
                self.two_drivers(n, off, what);
                ok = false;
            }
        }
        ok.then_some(pin)
    }

    fn assign(&mut self, asg: &'a Assign) {
        let (mut lhs, mut rhs) = (Vec::new(), Vec::new());
        let what = "an assign";
        if !self.flatten(&asg.lhs, &mut lhs, what) || !self.flatten(&asg.rhs, &mut rhs, what) {
            return;
        }
        if self.any_wire {
            for p in lhs.iter().chain(&rhs) {
                if let P::Net(n, o) = *p
                    && self.wire[self.local.nets[n].base + o as usize]
                {
                    let label = self.local.nets[n].label(o);
                    self.err(
                        EQV0416,
                        format!("an assign reads or drives the wire bit {label}"),
                    );
                    return;
                }
            }
        }
        if lhs.iter().any(|p| matches!(p, P::Const(_))) {
            self.err(EQV0411, "an assign has a constant on its left side");
            return;
        }
        if lhs.len() != rhs.len() {
            self.err(
                EQV0407,
                format!(
                    "an assign has {} bits on the left and {} on the right",
                    lhs.len(),
                    rhs.len()
                ),
            );
            return;
        }
        for (to, from) in lhs.iter().zip(&rhs) {
            let P::Net(net, off) = *to else { continue };
            let src = match *from {
                P::Net(other, at) => BitState::Alias(other, at),
                // A z drives nothing.
                P::Const(Bit4::Z) => continue,
                P::Const(bit) => BitState::Const(bit),
            };
            if matches!(self.state(net, off), BitState::Free) {
                self.set_state(net, off, src);
            } else {
                self.two_drivers(net, off, what);
            }
        }
    }

    /// The first sweep over the connections: marks the net bits on a wire. Reads each
    /// connection of an `inout` pin or port once, with errors off (the second sweep reports
    /// them). A module with no `inout` port and no `inout` pin on an instance does no more than
    /// look at the pins.
    fn mark_wires(&mut self, vm: &'a VModule<'a>) {
        self.quiet = true;
        for k in 0..self.local.inout_header.len() {
            let n = self.local.inout_header[k];
            let (base, width) = (self.local.nets[n].base, self.local.nets[n].width as usize);
            self.wire[base..base + width].fill(true);
            self.any_wire = true;
        }
        for inst in &vm.insts {
            let master = inst.master.text(self.src);
            let mut found: Vec<&'a Expr> = Vec::new();
            if let Some(&mi) = self.w.midx.get(master) {
                let Some(sum) = self.w.sums[mi].as_ref() else {
                    continue;
                };
                if !sum.ports.iter().any(|p| p.inout) {
                    continue;
                }
                match &inst.conns {
                    Conns::Named(list) => {
                        for (pin, e) in list {
                            if let (Some(&k), Some(e)) = (sum.by_name.get(pin.text(self.src)), e)
                                && sum.ports[k].inout
                            {
                                found.push(e);
                            }
                        }
                    }
                    Conns::Ordered(list) => {
                        for (k, e) in list.iter().enumerate() {
                            if let (Some(p), Some(e)) = (sum.ports.get(k), e)
                                && p.inout
                            {
                                found.push(e);
                            }
                        }
                    }
                }
            } else {
                let w = self.w;
                let Some(entry) = self.cache.cell(w, master) else {
                    continue;
                };
                if entry.inouts.is_empty() {
                    continue;
                }
                if let Conns::Named(list) = &inst.conns {
                    for (pin, e) in list {
                        let name = pin.text(self.src);
                        if let Some(e) = e
                            && (entry.inouts.contains(name)
                                || bus_bit(name).is_some_and(|(b, _)| entry.inouts.contains(b)))
                        {
                            found.push(e);
                        }
                    }
                }
            }
            for e in found {
                let mut parts = Vec::new();
                if self.flatten(e, &mut parts, "") {
                    for p in parts {
                        if let P::Net(n, o) = p {
                            let at = self.local.nets[n].base + o as usize;
                            self.wire[at] = true;
                            self.any_wire = true;
                        }
                    }
                }
            }
        }
        self.quiet = false;
    }

    /// The bits of `e` that are on a wire, as pending members of the role `role` for pin `pin`
    /// (bit `first + position` from the least significant end), and the number of bits of `e`.
    /// `None` when the expression does not read. With no wire in the module this does nothing.
    fn wire_bits(
        &mut self,
        e: &'a Expr,
        pin: &str,
        first: u32,
        role: Role,
    ) -> Option<(Vec<Pend>, usize)> {
        // An `inout` pin is always read: its constant bits are an error even when no net is a
        // wire yet.
        if !self.any_wire && role != Role::Pin {
            return Some((Vec::new(), 0));
        }
        let mut parts = Vec::new();
        self.quiet = true;
        let ok = self.flatten(e, &mut parts, "");
        self.quiet = false;
        if !ok {
            return None;
        }
        let w = u32::try_from(parts.len()).unwrap_or(u32::MAX);
        let mut out = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            if let P::Net(n, o) = *p
                && self.wire[self.local.nets[n].base + o as usize]
            {
                out.push(Pend {
                    net: n,
                    off: o,
                    role,
                    pin: pin.to_owned(),
                    bit: first + (w - 1 - u32::try_from(i).unwrap_or(0)),
                });
            }
        }
        Some((out, parts.len()))
    }

    /// Adds the pending members of the instance at position `inst`.
    fn add_members(&mut self, inst: usize, pend: Vec<Pend>) {
        let inst = u32::try_from(inst).unwrap_or(u32::MAX);
        for p in pend {
            let m = match p.role {
                Role::Pin => WireMember::Pin {
                    inst,
                    pin: p.pin,
                    bit: p.bit,
                },
                Role::Drive => WireMember::Drive {
                    inst,
                    pin: p.pin,
                    bit: p.bit,
                },
                Role::Load => WireMember::Load {
                    inst,
                    pin: p.pin,
                    bit: p.bit,
                },
            };
            self.members.entry((p.net, p.off)).or_default().push(m);
        }
    }

    fn instance(&mut self, inst: &'a Instance) {
        let master = inst.master.text(self.src);
        let what = format!("instance `{}` of `{master}`", inst.name.text(self.src));
        if let Some(&mi) = self.w.midx.get(master) {
            self.module_inst(inst, mi, &what);
        } else {
            self.cell_inst(inst, &what);
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the ports of one instance: wire ports, logic on wires, inputs and outputs"
    )]
    fn module_inst(&mut self, inst: &'a Instance, mi: usize, what: &str) {
        let master = inst.master.text(self.src);
        let (Some(sum), Some(&cid)) = (self.w.sums[mi].as_ref(), self.w.ids.get(master)) else {
            return;
        };
        let n = sum.ports.len();
        let mut bound: Vec<Option<&'a Expr>> = vec![None; n];
        let mut taken = vec![false; n];
        match &inst.conns {
            Conns::Named(list) => {
                for (pin, e) in list {
                    let Some(&k) = sum.by_name.get(pin.text(self.src)) else {
                        self.err(
                            EQV0409,
                            format!("{what}: the module has no port `{}`", pin.text(self.src)),
                        );
                        continue;
                    };
                    if std::mem::replace(&mut taken[k], true) {
                        self.err(
                            EQV0409,
                            format!("{what}: the port `{}` is bound twice", pin.text(self.src)),
                        );
                        continue;
                    }
                    bound[k] = e.as_ref();
                }
            }
            Conns::Ordered(list) => {
                if list.len() > n {
                    self.err(
                        EQV0409,
                        format!(
                            "{what}: {} connections by position, the module has {n} ports",
                            list.len()
                        ),
                    );
                }
                for (k, e) in list.iter().take(n).enumerate() {
                    bound[k] = e.as_ref();
                }
            }
        }
        let mut conns = Vec::with_capacity(n);
        let mut pend: Vec<Pend> = Vec::new();
        for (k, port) in sum.ports.iter().enumerate() {
            let pwhat = format!("{what}, port `{}`", port.text);
            if port.inout {
                // A wire port: no connection, only members of the wire.
                if let Some(e) = bound[k]
                    && let Some((mut v, got)) = self.wire_bits(e, &port.name, 0, Role::Pin)
                {
                    if got != port.width as usize {
                        self.err(
                            EQV0407,
                            format!(
                                "{pwhat}: the port has {} bits and the connection {got}",
                                port.width
                            ),
                        );
                    } else if v.len() != got {
                        self.err(
                            EQV0418,
                            format!("{pwhat}: an inout port is connected to a constant"),
                        );
                    }
                    pend.append(&mut v);
                }
                continue;
            }
            if let Some(e) = bound[k]
                && let Some((v, _)) = self.wire_bits(e, &port.name, 0, Role::Load)
                && let Some(first) = v.first()
            {
                let label = self.local.nets[first.net].label(first.off);
                self.err(
                    EQV0416,
                    format!("{pwhat}: the port of a module is connected to the wire bit {label}"),
                );
                continue;
            }
            let sig = match (port.dir, bound[k]) {
                (Dir::In, Some(e)) => match self.read(e, &pwhat) {
                    Some((s, w)) if w == port.width => Some(s),
                    Some((_, w)) => {
                        self.err(
                            EQV0407,
                            format!(
                                "{pwhat}: the port has {} bits and the connection {w}",
                                port.width
                            ),
                        );
                        None
                    }
                    None => None,
                },
                (Dir::In, None) => Some(self.undriven(port.width)),
                (Dir::Out, Some(e)) => self.drive(e, Some(port.width), &pwhat),
                (Dir::Out, None) => Some(self.new_sig(port.width, None)),
            };
            if let Some(sig) = sig {
                conns.push(Conn {
                    port: port.text.clone(),
                    dir: port.dir,
                    sig,
                });
            }
        }
        let at = self.insts.len();
        let Some(name) = self.inst_path(inst.name.text(self.src)) else {
            return;
        };
        self.insts.push(Inst {
            name,
            target: InstTarget::Module(cid),
            conns,
        });
        self.add_members(at, pend);
    }

    /// The place from the least significant bit of member `k` of the inout bus pin `base`, from
    /// its `shape`; `k` itself for a pin the library gives no bus for. `None` after the error
    /// of a member the bus does not have (`EQV0414`) or a type that does not number its members
    /// (`EQV0349`).
    fn member_place(
        &mut self,
        what: &str,
        base: &str,
        shape: Option<Result<PinShape, &str>>,
        k: u32,
    ) -> Option<u32> {
        match shape {
            Some(Ok(s)) if s.bus => {
                let place = s.position(k);
                if place.is_none() {
                    self.err(
                        EQV0414,
                        format!(
                            "{what}, pin `{base}`: the member {k} is bound, but the bus has the members {} to {}",
                            s.first, s.last
                        ),
                    );
                }
                place
            }
            Some(Err(why)) => {
                self.err(EQV0349, format!("{what}, pin `{base}`: {why}"));
                None
            }
            _ => Some(k),
        }
    }

    /// The width of the bus pin bound bit by bit (`v`, sorted, each bit once) from its `shape`
    /// in the library: a bus (`EQV0409` for a scalar pin or a pin the library gives no shape)
    /// whose type numbers its members (`EQV0349`), down to bit 0 (`EQV0347`), not wider than
    /// the mapping accepts (`EQV0415`), each bit below its width (`EQV0414`).
    fn bus_width<T>(
        &mut self,
        pwhat: &str,
        shape: Option<Result<PinShape, &str>>,
        v: &[(u32, T)],
    ) -> Option<u32> {
        let shape = match shape {
            Some(Ok(s)) if s.bus => s,
            Some(Ok(_)) | None => {
                self.err(
                    EQV0409,
                    format!("{pwhat}: the pin is no bus of the cell, so it has no bits to bind"),
                );
                return None;
            }
            Some(Err(why)) => {
                self.err(EQV0349, format!("{pwhat}: {why}"));
                return None;
            }
        };
        if !shape.runs_down {
            self.err(
                EQV0347,
                format!("{pwhat}: the bus of the cell does not run down to bit 0"),
            );
            return None;
        }
        if u64::from(shape.width) > MAX_BITS {
            self.err(
                EQV0415,
                format!(
                    "{pwhat}: the bus of the cell has {} bits, more than {MAX_BITS}",
                    shape.width
                ),
            );
            return None;
        }
        if let Some((k, _)) = v.iter().find(|(k, _)| *k >= shape.width) {
            self.err(
                EQV0414,
                format!(
                    "{pwhat}: the bit {k} is bound, but the bus has {} bits",
                    shape.width
                ),
            );
            return None;
        }
        Some(shape.width)
    }

    /// The connection of the bus pin `base` of direction `dir` bound bit by bit (`v`: bit and
    /// expression), as one value. With the `shape` of the bus from the library each bit is
    /// below its width and bound once; a bit the instance leaves out is undriven on an input
    /// and drives nothing on an output, as a whole bus pin left open would. Without a shape the
    /// bits are `0` up to the highest, each once.
    fn bus_bits(
        &mut self,
        base: &str,
        dir: Dir,
        shape: Option<Result<PinShape, &str>>,
        mut v: Vec<(u32, &'a Expr)>,
        what: &str,
    ) -> Option<Conn> {
        let pwhat = format!("{what}, pin `{base}`");
        v.sort_by_key(|(k, _)| *k);
        if let Some(pair) = v.windows(2).find(|p| p[0].0 == p[1].0) {
            self.err(
                EQV0409,
                format!("{pwhat}: the bit {} is bound twice", pair[0].0),
            );
            return None;
        }
        let width = self.bus_width(&pwhat, shape, &v)?;
        // One net bit or constant per bound bit.
        let mut bit: Vec<(u32, P)> = Vec::with_capacity(v.len());
        for (k, e) in &v {
            let mut one = Vec::new();
            if !self.flatten(e, &mut one, &pwhat) {
                return None;
            }
            if one.len() != 1 {
                self.err(
                    EQV0413,
                    format!("{pwhat}: bit {k} is connected to {} bits", one.len()),
                );
                return None;
            }
            bit.push((*k, one[0]));
        }
        let sig = match dir {
            Dir::In => {
                // The most significant bit first; a run of bits left out is one undriven piece,
                // so the cost follows the bits bound, not the width of the bus.
                let mut pieces = Vec::new();
                let mut run: Vec<Q> = Vec::new();
                let mut next = width;
                for (k, p) in bit.iter().rev() {
                    if *k + 1 < next {
                        pieces.extend(Self::pieces(&run));
                        run.clear();
                        pieces.push(Piece::Undriven(next - 1 - k));
                    }
                    run.push(match *p {
                        P::Net(n, o) => Q::Sig(self.net_sig(n), o),
                        P::Const(b) => Q::Const(b),
                    });
                    next = *k;
                }
                pieces.extend(Self::pieces(&run));
                if next > 0 {
                    pieces.push(Piece::Undriven(next));
                }
                self.emit(&pieces, None)
            }
            Dir::Out => {
                if bit.iter().any(|(_, p)| matches!(p, P::Const(_))) {
                    self.err(
                        EQV0411,
                        format!("{pwhat}: an output pin is connected to a constant"),
                    );
                    return None;
                }
                let pin = self.new_sig(width, None);
                let mut ok = true;
                for (k, p) in &bit {
                    let P::Net(n, off) = *p else { continue };
                    if matches!(self.state(n, off), BitState::Free) {
                        self.set_state(n, off, BitState::Src(pin, *k));
                    } else {
                        self.two_drivers(n, off, &pwhat);
                        ok = false;
                    }
                }
                if !ok {
                    return None;
                }
                pin
            }
        };
        Some(Conn {
            port: base.to_owned(),
            dir,
            sig,
        })
    }

    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "the pins, the bus pins bound bit by bit and the gate split of one instance"
    )]
    fn cell_inst(&mut self, inst: &'a Instance, what: &str) {
        let master = inst.master.text(self.src);
        let w = self.w;
        let Some(entry) = self.cache.cell(w, master) else {
            self.err(
                EQV0408,
                format!("{what}: `{master}` is neither a module of the netlist nor a library cell"),
            );
            return;
        };
        let Conns::Named(list) = &inst.conns else {
            self.err(
                EQV0409,
                format!("{what}: a library cell is bound by pin name, not by position"),
            );
            return;
        };
        let mut conns: Vec<Conn> = Vec::with_capacity(list.len());
        let mut seen: HashSet<&str> = HashSet::with_capacity(list.len());
        // Bits of a bus pin bound one by one (`.\d[3] (x)`), by bus in the order first seen.
        let mut bits: Vec<(&str, Vec<(u32, &'a Expr)>)> = Vec::new();
        let mut pend: Vec<Pend> = Vec::new();
        for (pin, e) in list {
            let pname = pin.text(self.src);
            let Some(e) = e else { continue };
            // An `inout` pin is a wire pin: members of the wire, no connection. The bits of a
            // pin are numbered from its least significant bit: a bit bound by its member
            // number (`.PAD[k]`) is the place of member `k` in the declared range.
            let wire_pin = if entry.inouts.contains(pname) {
                Some((pname, None))
            } else {
                bus_bit(pname)
                    .filter(|(b, _)| entry.inouts.contains(b))
                    .map(|(b, k)| (b, Some(k)))
            };
            if let Some((base, member)) = wire_pin {
                let first = match member {
                    None => 0,
                    Some(k) => {
                        let Some(p) =
                            self.member_place(what, base, w.cells.pin_shape(master, base), k)
                        else {
                            continue;
                        };
                        p
                    }
                };
                if let Some((mut v, total)) = self.wire_bits(e, base, first, Role::Pin) {
                    if v.len() != total {
                        self.err(
                            EQV0418,
                            format!(
                                "{what}, pin `{base}`: an inout pin is connected to a constant"
                            ),
                        );
                    }
                    pend.append(&mut v);
                }
                continue;
            }
            if !entry.dirs.contains_key(pname)
                && let Some((base, k)) = bus_bit(pname)
                && entry.dirs.contains_key(base)
            {
                match bits.iter_mut().find(|(b, _)| *b == base) {
                    Some((_, v)) => v.push((k, e)),
                    None => bits.push((base, vec![(k, e)])),
                }
                continue;
            }
            let Some(&dir) = entry.dirs.get(pname) else {
                self.err(
                    EQV0409,
                    format!("{what}: the cell has no input or output pin `{pname}`"),
                );
                continue;
            };
            if !seen.insert(pname) {
                self.err(EQV0409, format!("{what}: the pin `{pname}` is bound twice"));
                continue;
            }
            let pwhat = format!("{what}, pin `{pname}`");
            // A cell that is not modelled has no module whose ports state the widths.
            let shape = match entry.target {
                InstTarget::Cell(_) => match w.cells.pin_shape(master, pname) {
                    Some(Err(why)) => {
                        self.err(EQV0349, format!("{pwhat}: {why}"));
                        continue;
                    }
                    Some(Ok(s)) => Some(s),
                    None => None,
                },
                InstTarget::Module(_) => None,
            };
            if shape.is_some_and(|s| !s.runs_down) {
                self.err(
                    EQV0347,
                    format!("{pwhat}: the bus of the cell does not run down to bit 0"),
                );
                continue;
            }
            if self.any_wire {
                let role = if dir == Dir::In {
                    Role::Load
                } else {
                    Role::Drive
                };
                if let Some((mut v, total)) = self.wire_bits(e, pname, 0, role)
                    && !v.is_empty()
                {
                    if !matches!(entry.target, InstTarget::Cell(_)) {
                        self.wire_in_logic(&pwhat, &v[0]);
                        continue;
                    }
                    // A load is no observation point of the logic check: the pin is left out
                    // of the connections, on both sides. A driver stays a free input.
                    if dir == Dir::In {
                        if v.len() == total {
                            pend.append(&mut v);
                        } else {
                            self.err(
                                EQV0417,
                                format!("{pwhat}: the pin takes wire bits and other bits"),
                            );
                        }
                        continue;
                    }
                    pend.append(&mut v);
                }
            }
            let sig = match dir {
                Dir::In => self.read(e, &pwhat),
                Dir::Out => self
                    .drive(e, None, &pwhat)
                    .map(|s| (s, self.sigs[s.0 as usize].width)),
            };
            if let (Some((_, got)), Some(shape)) = (sig, shape)
                && got != shape.width
            {
                self.err(
                    EQV0413,
                    format!(
                        "{pwhat}: the pin has {} bits and the connection {got}",
                        shape.width
                    ),
                );
                continue;
            }
            if let Some((sig, _)) = sig {
                conns.push(Conn {
                    port: pname.to_owned(),
                    dir,
                    sig,
                });
            }
        }
        for (base, v) in bits {
            if !seen.insert(base) {
                self.err(
                    EQV0409,
                    format!("{what}, pin `{base}`: the pin is bound whole and by bits"),
                );
                continue;
            }
            let shape = w.cells.pin_shape(master, base);
            if self.any_wire {
                let dir = entry.dirs[base];
                let role = if dir == Dir::In {
                    Role::Load
                } else {
                    Role::Drive
                };
                let mut found: Vec<Pend> = Vec::new();
                for (k, e) in &v {
                    if let Some((mut p, _)) = self.wire_bits(e, base, *k, role) {
                        found.append(&mut p);
                    }
                }
                if !found.is_empty() {
                    let pwhat = format!("{what}, pin `{base}`");
                    if !matches!(entry.target, InstTarget::Cell(_)) {
                        self.wire_in_logic(&pwhat, &found[0]);
                        continue;
                    }
                    if dir == Dir::In {
                        if found.len() == v.len() {
                            pend.append(&mut found);
                        } else {
                            self.err(
                                EQV0417,
                                format!("{pwhat}: the pin takes wire bits and other bits"),
                            );
                        }
                        continue;
                    }
                    pend.append(&mut found);
                }
            }
            if let Some(c) = self.bus_bits(base, entry.dirs[base], shape, v, what) {
                conns.push(c);
            }
        }
        let Some(name) = self.inst_path(inst.name.text(self.src)) else {
            return;
        };
        if entry.gate {
            match w.cells.split_gate(master, &conns) {
                Ok(g) => {
                    let te = match g.te {
                        Some(te) => te,
                        None => self.const_sig(vec![Bit4::Zero]),
                    };
                    self.clock_gates.push(ClockGate {
                        clk: g.clk,
                        en: g.en,
                        te,
                        gclk: g.gclk,
                    });
                    if g.keeps_instance() {
                        self.insts.push(Inst {
                            name,
                            target: entry.target.clone(),
                            conns: g.rest,
                        });
                    }
                }
                Err(why) => self.err(EQV0412, format!("{what}: {why}")),
            }
            return;
        }
        if matches!(entry.target, InstTarget::Module(_))
            && let Some(info) = w.cells.get(master)
        {
            // A functional module has all its ports bound (the verifier requires it): a pin
            // the netlist leaves open reads an undriven net or drives a signal nothing reads.
            // File order of the pins, so the model does not depend on hash order.
            for (pin, dir) in &info.pins {
                if seen.contains(pin.as_str()) {
                    continue;
                }
                let sig = match dir {
                    Dir::In => self.undriven(1),
                    Dir::Out => self.new_sig(1, None),
                };
                conns.push(Conn {
                    port: pin.clone(),
                    dir: *dir,
                    sig,
                });
            }
        }
        let at = self.insts.len();
        self.insts.push(Inst {
            name,
            target: entry.target.clone(),
            conns,
        });
        self.add_members(at, pend);
    }

    /// `EQV0416`: logic (a functional cell or a module port) reads or drives a wire bit.
    fn wire_in_logic(&mut self, what: &str, p: &Pend) {
        let label = self.local.nets[p.net].label(p.off);
        self.err(
            EQV0416,
            format!("{what}: logic reads or drives the wire bit {label}"),
        );
    }

    /// The driver of bit `off` of net `n` with the aliases followed: a constant, a signal bit,
    /// no driver, or (for a loop of aliases) the net bit itself, which the verifier then
    /// reports as a loop. The aliases on the way are set to the result, so a chain is followed
    /// once.
    fn resolve(&mut self, n: usize, off: u32) -> BitState {
        let mut path: Vec<(usize, u32)> = Vec::new();
        let (mut cn, mut co) = (n, off);
        let end = loop {
            match self.state(cn, co) {
                BitState::Alias(m, o) => {
                    if path.len() > self.local.bits.len() {
                        // A loop of aliases: keep the net bit as the source.
                        return BitState::Src(self.net_sig(cn), co);
                    }
                    path.push((cn, co));
                    cn = m;
                    co = o;
                }
                BitState::Direct => break BitState::Src(self.net_sig(cn), co),
                other => break other,
            }
        };
        for (pn, po) in path {
            self.set_state(pn, po, end);
        }
        end
    }

    /// Drives the signal of every net that was made.
    fn finish(&mut self) {
        while let Some(n) = self.pending.pop() {
            let sig = self.local.nets[n].sig.unwrap_or(SigId(0));
            let width = self.local.nets[n].width;
            if matches!(self.state(n, 0), BitState::Direct) {
                continue;
            }
            let items: Vec<Q> = (0..width)
                .rev()
                .map(|o| match self.resolve(n, o) {
                    BitState::Const(b) => Q::Const(b),
                    BitState::Src(s, so) => Q::Sig(s, so),
                    BitState::Free | BitState::Direct | BitState::Alias(..) => Q::Undriven,
                })
                .collect();
            let pieces = Self::pieces(&items);
            self.emit(&pieces, Some(sig));
        }
    }
}
