//! Wires: the `inout` ports of a module and its attach list, beside the dataflow graph.
//!
//! A pad wire passes through the hierarchy and is read and driven by nothing in the design.
//! The model is the `Analog` type and the `attach` statement of FIRRTL. A module has `inout`
//! ports, which are not ops and have no value, and a list of entries. An entry is one wire: its
//! name and the bit ranges it joins, all of one width. A member is a range of an `inout` port
//! of the module, of an `inout` pin of an instance, or of an output pin of an instance (the
//! driver of the wire). The graph does not change: a bit is in the graph or in the attach list,
//! never in both, so no op reads or drives a wire (the verifier, `WRD0123`).
//!
//! The tables are flat columns like the rest of the IR; `by_module` is derived.

use std::collections::BTreeMap;
use std::sync::Arc;

use craft_core::dsu::Dsu;

use craft_api::diag::Diagnostic;
use craft_db::Column;
use craft_db::occurrence::{HierSource, occurrences};

use crate::codes::{WRD0101, WRD0102, WRD0103, WRD0105, WRD0109, WRD0118};
use crate::ids::{MAX_WIDTH, OpId, StrId, WModuleId};
use crate::ir::{PORT_VECTOR, WordIr};
use crate::op::OpKind;

/// The kind codes of a member in the tables, pinned by the checkpoint.
pub(crate) const MEMBER_PORT: u32 = 0;
pub(crate) const MEMBER_PIN: u32 = 1;
pub(crate) const MEMBER_DRIVE: u32 = 2;
pub(crate) const MEMBER_LOAD: u32 = 3;

/// What a member is a range of.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum MemberOf {
    /// An `inout` port of the module itself; `port` is its index in the `inout` ports of the
    /// module, in creation order.
    Port { port: u32 },
    /// An `inout` pin of an instance: the `inst` op and the index of the `inout` port of the
    /// callee.
    Pin { inst: OpId, pin: u32 },
    /// An output pin of an instance, which drives the wire: the `inst` op and the index of its
    /// result (the output of the callee).
    Drive { inst: OpId, result: u32 },
    /// An input pin of an instance of a cell that is on the wire (a load, such as an analog
    /// input on a pad wire): the `inst` op and the index of the input of the callee, that is
    /// the index of the operand. The operand is a placeholder, the bits come from the wire.
    Load { inst: OpId, pin: u32 },
}

/// The bits `lo..hi` of a port or pin, one member of an entry.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The port or pin.
    pub of: MemberOf,
    /// The lowest bit.
    pub lo: u32,
    /// One past the highest bit.
    pub hi: u32,
}

impl Member {
    /// The number of bits.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.hi.saturating_sub(self.lo)
    }
}

/// An `inout` port of a module.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct InoutPort<'a> {
    /// The name, unique among the ports of the module.
    pub name: &'a str,
    /// The width in bits.
    pub width: u32,
    /// Whether the one-bit port is declared with a range (`inout logic [0:0] pad`): the
    /// netlist writes its bit as `pad[0]`, as for the other ports ([`WordIr::port_is_vector`]).
    pub vector: bool,
}

/// One entry of an attach list: a wire.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attach<'a> {
    /// The name of the wire. An entry with one member that is a port of the module is named
    /// like that port.
    pub name: &'a str,
    /// The members, in the order they were added.
    pub members: Vec<Member>,
}

/// The rows of one module in the tables.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModWires {
    pub inouts: Vec<u32>,
    pub entries: Vec<u32>,
}

/// The tables of the inout ports and the attach lists of every module.
#[derive(Clone, Debug)]
pub(crate) struct Wires {
    pub inout_module: Column<u32>,
    pub inout_name: Column<u32>,
    pub inout_width: Column<u32>,
    pub entry_module: Column<u32>,
    pub entry_name: Column<u32>,
    /// Per entry: `[start, count]` in the member tables.
    pub entry_members: Column<[u32; 2]>,
    /// Per member: `[kind, port or inst]`.
    pub member_a: Column<[u32; 2]>,
    /// Per member: `[pin or result, lo]`.
    pub member_b: Column<[u32; 2]>,
    pub member_hi: Column<u32>,
    /// Derived: the rows of each module.
    pub by_module: Arc<Vec<ModWires>>,
}

impl Wires {
    pub(crate) fn new() -> Wires {
        Wires {
            inout_module: Column::new(),
            inout_name: Column::new(),
            inout_width: Column::new(),
            entry_module: Column::new(),
            entry_name: Column::new(),
            entry_members: Column::new(),
            member_a: Column::new(),
            member_b: Column::new(),
            member_hi: Column::new(),
            by_module: Arc::new(Vec::new()),
        }
    }

    /// The members of entry `e`.
    pub(crate) fn members(&self, e: u32) -> Vec<Member> {
        let [start, count] = *self.entry_members.get(e);
        (start..start + count)
            .map(|i| {
                let [kind, a] = *self.member_a.get(i);
                let [b, lo] = *self.member_b.get(i);
                let of = match kind {
                    MEMBER_PORT => MemberOf::Port { port: a },
                    MEMBER_PIN => MemberOf::Pin {
                        inst: OpId::new(a),
                        pin: b,
                    },
                    MEMBER_DRIVE => MemberOf::Drive {
                        inst: OpId::new(a),
                        result: b,
                    },
                    _ => MemberOf::Load {
                        inst: OpId::new(a),
                        pin: b,
                    },
                };
                Member {
                    of,
                    lo,
                    hi: *self.member_hi.get(i),
                }
            })
            .collect()
    }
}

fn err(code: craft_api::diag::Code, msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(code, msg)
}

impl WordIr {
    /// Adds an `inout` port to a module and returns its index among the `inout` ports of the
    /// module. An `inout` port is not an op and has no value: only the attach list uses it.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` when the module does not exist, `WRD0101` for a
    /// width outside `1..=MAX_WIDTH`, `WRD0105` when the name is already a port name of the
    /// module.
    pub fn add_inout(&mut self, m: WModuleId, name: &str, width: u32) -> Result<u32, Diagnostic> {
        self.check_editable()?;
        self.check_module(m)?;
        if !(1..=MAX_WIDTH).contains(&width) {
            return Err(err(
                WRD0101,
                format!("inout port {name:?} has width {width}, not between 1 and {MAX_WIDTH}"),
            ));
        }
        if self.port_name_taken(m, name) {
            return Err(err(
                WRD0105,
                format!(
                    "port name {name:?} is already a port name of module {:?}",
                    self.module_name(m)
                ),
            ));
        }
        Ok(self.push_inout(m, name, width))
    }

    /// Adds the row of an `inout` port and gives its index. `width` is the stored word: the
    /// width and the vector mark.
    pub(crate) fn push_inout(&mut self, m: WModuleId, name: &str, width: u32) -> u32 {
        let n = self.intern(name);
        let row = self.wires.inout_module.push(m.raw());
        self.wires.inout_name.push(n);
        self.wires.inout_width.push(width);
        let by = Arc::make_mut(&mut self.wires.by_module);
        let list = &mut by[m.index()].inouts;
        list.push(row);
        u32::try_from(list.len() - 1).unwrap_or(0)
    }

    /// Marks the one-bit `inout` port `index` of module `m` as declared with a range, as
    /// `inout logic [0:0] pad`: a netlist writes its bit as `pad[0]`. A port of more bits is a
    /// vector already and needs no mark. The mark is kept in the top bit of the stored width.
    ///
    /// # Errors
    /// `WRD0103` when the module or the port does not exist; `WRD0109` when the port is not
    /// one bit wide. A failing call changes nothing.
    pub fn set_inout_vector(&mut self, m: WModuleId, index: u32) -> Result<(), Diagnostic> {
        self.check_editable()?;
        self.check_module(m)?;
        let row = usize::try_from(index)
            .ok()
            .and_then(|i| self.wires.by_module[m.index()].inouts.get(i).copied())
            .ok_or_else(|| {
                err(
                    WRD0103,
                    format!("module {:?} has no inout port {index}", self.module_name(m)),
                )
            })?;
        let width = *self.wires.inout_width.get(row) & !PORT_VECTOR;
        if width != 1 {
            return Err(err(
                WRD0109,
                format!(
                    "inout port {index} of module {:?} is {width} bits wide: only a one-bit \
                     port takes the vector mark",
                    self.module_name(m)
                ),
            ));
        }
        self.wires.inout_width.set(row, width | PORT_VECTOR);
        Ok(())
    }

    /// Whether `name` is the name of an input, an output or an `inout` port of `m`.
    fn port_name_taken(&self, m: WModuleId, name: &str) -> bool {
        let strings = self.strings.len();
        self.ports[m.index()].iter().any(|p| {
            self.is_alive(OpId::new(*p)) && {
                let s = self.op_attr(OpId::new(*p))[0];
                s < strings && self.str(StrId::new(s)) == name
            }
        }) || self.wires.by_module[m.index()]
            .inouts
            .iter()
            .any(|r| self.str(StrId::new(*self.wires.inout_name.get(*r))) == name)
    }

    /// The `inout` ports of a module, in creation order.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[must_use]
    pub fn inout_ports(&self, m: WModuleId) -> Vec<InoutPort<'_>> {
        self.wires.by_module[m.index()]
            .inouts
            .iter()
            .map(|r| {
                let stored = *self.wires.inout_width.get(*r);
                InoutPort {
                    name: self.str(StrId::new(*self.wires.inout_name.get(*r))),
                    width: stored & !PORT_VECTOR,
                    vector: stored & PORT_VECTOR != 0,
                }
            })
            .collect()
    }

    /// The width of the `inout` port `index` of module `m`: one lookup, not a list of the
    /// ports.
    fn inout_width_of(&self, m: WModuleId, index: u32) -> Option<u32> {
        let row = self
            .wires
            .by_module
            .get(m.index())?
            .inouts
            .get(usize::try_from(index).ok()?)?;
        Some(*self.wires.inout_width.get(*row) & !PORT_VECTOR)
    }

    /// The width of the range-addressed target of a member in module `m`, or `None` when the
    /// member names something that is not there.
    pub(crate) fn member_target_width(&self, m: WModuleId, of: MemberOf) -> Option<u32> {
        match of {
            MemberOf::Port { port } => self.inout_width_of(m, port),
            MemberOf::Pin { inst, pin } => {
                let callee = self.inst_callee(m, inst)?;
                self.inout_width_of(callee, pin)
            }
            MemberOf::Drive { inst, result } => {
                let r = self.op_results(inst);
                let v = r.start.checked_add(result).filter(|v| *v < r.end)?;
                Some(self.value_width(crate::ids::ValueId::new(v)))
            }
            MemberOf::Load { inst, pin } => {
                self.inst_callee(m, inst)?;
                let v = *self.op_args(inst).get(usize::try_from(pin).ok()?)?;
                Some(self.value_width(v))
            }
        }
    }

    /// The name of input `index` of module `callee`, in port order.
    pub(crate) fn input_name(&self, callee: WModuleId, index: u32) -> Option<&str> {
        let o = self.ports[callee.index()]
            .iter()
            .map(|p| OpId::new(*p))
            .filter(|p| self.is_alive(*p) && self.op_kind(*p) == OpKind::Input)
            .nth(usize::try_from(index).ok()?)?;
        let s = self.op_attr(o)[0];
        (s < self.strings.len()).then(|| self.str(StrId::new(s)))
    }

    /// The name of output `index` of module `callee`, in port order.
    pub(crate) fn output_name(&self, callee: WModuleId, index: u32) -> Option<&str> {
        let o = self.ports[callee.index()]
            .iter()
            .map(|p| OpId::new(*p))
            .filter(|p| self.is_alive(*p) && self.op_kind(*p) == OpKind::Output)
            .nth(usize::try_from(index).ok()?)?;
        let s = self.op_attr(o)[0];
        (s < self.strings.len()).then(|| self.str(StrId::new(s)))
    }

    /// The callee of `inst` when it is a live `inst` op of module `m`.
    pub(crate) fn inst_callee(&self, m: WModuleId, inst: OpId) -> Option<WModuleId> {
        if inst.raw() >= self.op_count()
            || !self.is_alive(inst)
            || self.op_kind(inst) != OpKind::Inst
            || self.op_module(inst) != m
        {
            return None;
        }
        let c = self.op_attr(inst)[0];
        (c < self.modules_alive.len()).then(|| WModuleId::new(c))
    }

    /// Adds an entry to the attach list of a module and returns its index. Only the references
    /// and the ranges are checked here; the width of the members, the drivers and the rest are
    /// the rules of the verifier.
    ///
    /// # Errors
    /// `WRD0003` on a golden value, `WRD0103` when the module does not exist or a member names
    /// a port, instance or pin that does not, `WRD0118` for a library module, `WRD0102` for an
    /// entry without a member, `WRD0101` for a range that is empty or outside its port or pin.
    pub fn add_attach(
        &mut self,
        m: WModuleId,
        name: &str,
        members: &[Member],
    ) -> Result<u32, Diagnostic> {
        self.check_editable()?;
        self.check_module(m)?;
        if self.is_library(m) {
            return Err(err(
                WRD0118,
                format!(
                    "library module {:?} takes no attach entry",
                    self.module_name(m)
                ),
            ));
        }
        if members.is_empty() {
            return Err(err(WRD0102, format!("attach entry {name:?} has no member")));
        }
        for mem in members {
            let Some(w) = self.member_target_width(m, mem.of) else {
                return Err(err(
                    WRD0103,
                    format!(
                        "attach entry {name:?} names {:?}, which is not there",
                        mem.of
                    ),
                ));
            };
            if mem.lo >= mem.hi || mem.hi > w {
                return Err(err(
                    WRD0101,
                    format!(
                        "attach entry {name:?}: bits {}..{} are not inside the {w} bits of {:?}",
                        mem.lo, mem.hi, mem.of
                    ),
                ));
            }
        }
        Ok(self.push_attach(m, name, members))
    }

    /// Adds the rows of an entry of the attach list and gives its index.
    pub(crate) fn push_attach(&mut self, m: WModuleId, name: &str, members: &[Member]) -> u32 {
        let n = self.intern(name);
        let start = self.wires.member_a.len();
        for mem in members {
            let (kind, a, b) = match mem.of {
                MemberOf::Port { port } => (MEMBER_PORT, port, 0),
                MemberOf::Pin { inst, pin } => (MEMBER_PIN, inst.raw(), pin),
                MemberOf::Drive { inst, result } => (MEMBER_DRIVE, inst.raw(), result),
                MemberOf::Load { inst, pin } => (MEMBER_LOAD, inst.raw(), pin),
            };
            self.wires.member_a.push([kind, a]);
            self.wires.member_b.push([b, mem.lo]);
            self.wires.member_hi.push(mem.hi);
        }
        let row = self.wires.entry_module.push(m.raw());
        self.wires.entry_name.push(n);
        self.wires
            .entry_members
            .push([start, u32::try_from(members.len()).unwrap_or(0)]);
        let by = Arc::make_mut(&mut self.wires.by_module);
        by[m.index()].entries.push(row);
        u32::try_from(by[m.index()].entries.len() - 1).unwrap_or(0)
    }

    /// The attach list of a module, in creation order.
    ///
    /// # Panics
    /// Panics when `m` is not a module of this value.
    #[must_use]
    pub fn attach_entries(&self, m: WModuleId) -> Vec<Attach<'_>> {
        self.wires.by_module[m.index()]
            .entries
            .iter()
            .map(|e| Attach {
                name: self.str(StrId::new(*self.wires.entry_name.get(*e))),
                members: self.wires.members(*e),
            })
            .collect()
    }

    /// Whether the wires of `other` equal those of `self`, names compared by content.
    pub(crate) fn wires_eq(&self, other: &WordIr) -> bool {
        self.wires.by_module.len() == other.wires.by_module.len()
            && (0..self.wires.by_module.len()).all(|i| {
                let m = WModuleId::new(u32::try_from(i).unwrap_or(0));
                self.inout_ports(m) == other.inout_ports(m)
                    && self.attach_entries(m) == other.attach_entries(m)
            })
    }

    /// The wires of the design below `top`, flattened: the attach lists of the instance tree
    /// merged through the `inout` ports of the modules between. Each result is one bit of a
    /// wire, and its ends are the leaves of the tree: the `inout` ports of `top`, the `inout`
    /// pins of cells (instances of library modules) and the output pins that drive a wire. An
    /// end is named from the top, an instance path with `.` and then the port or pin. Groups
    /// are sorted, so the order does not depend on the creation order.
    ///
    /// # Panics
    /// Panics when `top` is not a module of this value.
    #[must_use]
    pub fn flat_wires(&self, top: WModuleId) -> Vec<Vec<String>> {
        let mut uf = FlatNodes::default();
        self.flatten_all(top, &mut uf);
        uf.groups()
    }

    /// The flat wires of the design below `top` that have more than one driver: for each, the
    /// names of its drivers (as the leaves of [`WordIr::flat_wires`] name them), sorted. Each
    /// entry has at most one driver (`WRD0124`); two entries of different modules that a parent
    /// joins through `inout` ports can still make two on one flat wire.
    ///
    /// # Panics
    /// Panics when `top` is not a module of this value.
    #[must_use]
    pub fn flat_wire_drivers(&self, top: WModuleId) -> Vec<Vec<String>> {
        let mut uf = FlatNodes::default();
        self.flatten_all(top, &mut uf);
        uf.driver_groups()
    }

    /// Flattens `top` and the modules below it, one occurrence at a time, in the order of their
    /// first visit. There is no limit on the depth. An instance of a module that is on its own
    /// path adds nothing (the verifier reports it as `WRD0114`).
    fn flatten_all(&self, top: WModuleId, uf: &mut FlatNodes) {
        // The occurrences of the one walk, each flattened at its path from the top.
        let occ = occurrences(&self.hier(top));
        for (o, &m) in (0u32..).zip(occ.modules()) {
            let path = occ.joined(o, ".");
            self.flatten_into(m, &path, uf);
        }
    }

    /// The wires of one occurrence of module `m` at `path`.
    fn flatten_into(&self, m: WModuleId, path: &str, uf: &mut FlatNodes) {
        let ports = self.inout_ports(m);
        // The nodes of a member, bit by bit.
        let node = |mem: &Member, bit: u32| -> Option<(String, bool, bool)> {
            Some(match mem.of {
                MemberOf::Port { port } => {
                    let p = ports.get(usize::try_from(port).ok()?)?;
                    let leaf = path.is_empty();
                    (format!("{path}{}[{bit}]", p.name), leaf, false)
                }
                MemberOf::Pin { inst, pin } => {
                    let callee = self.inst_callee(m, inst)?;
                    let p = self
                        .inout_ports(callee)
                        .get(usize::try_from(pin).ok()?)?
                        .name;
                    let inst_name = self.str(StrId::new(self.op_attr(inst)[1]));
                    (
                        format!("{path}{inst_name}.{p}[{bit}]"),
                        self.is_library(callee),
                        false,
                    )
                }
                MemberOf::Drive { inst, result } => {
                    let callee = self.inst_callee(m, inst)?;
                    let name = self.output_name(callee, result)?;
                    let inst_name = self.str(StrId::new(self.op_attr(inst)[1]));
                    (format!("{path}{inst_name}.{name}[{bit}]"), true, true)
                }
                MemberOf::Load { inst, pin } => {
                    let callee = self.inst_callee(m, inst)?;
                    let name = self.input_name(callee, pin)?;
                    let inst_name = self.str(StrId::new(self.op_attr(inst)[1]));
                    (format!("{path}{inst_name}.{name}[{bit}]"), true, false)
                }
            })
        };
        for e in self.attach_entries(m) {
            let Some(first) = e.members.first() else {
                continue;
            };
            for bit in 0..first.width() {
                let mut keys = Vec::new();
                for mem in &e.members {
                    if bit < mem.width()
                        && let Some(k) = node(mem, mem.lo + bit)
                    {
                        keys.push(k);
                    }
                }
                let Some((k0, l0, d0)) = keys.first().cloned() else {
                    continue;
                };
                uf.add(&k0, l0, d0);
                for (k, leaf, drive) in keys.iter().skip(1) {
                    uf.add(k, *leaf, *drive);
                    uf.union(&k0, k);
                }
            }
        }
    }
}

/// Union-find over the bit nodes of a flattened wire.
#[derive(Default)]
struct FlatNodes {
    index: BTreeMap<String, usize>,
    names: Vec<(String, bool, bool)>,
    parent: Dsu<usize>,
}

impl FlatNodes {
    fn add(&mut self, name: &str, leaf: bool, drive: bool) -> usize {
        if let Some(i) = self.index.get(name) {
            return *i;
        }
        let i = self.names.len();
        self.index.insert(name.to_owned(), i);
        self.names.push((name.to_owned(), leaf, drive));
        self.parent.push();
        i
    }

    fn union(&mut self, a: &str, b: &str) {
        let (Some(a), Some(b)) = (self.index.get(a).copied(), self.index.get(b).copied()) else {
            return;
        };
        self.parent.union_keep(a, b);
    }

    /// The leaves of each set, sorted; a set with no leaf is dropped.
    fn groups(&mut self) -> Vec<Vec<String>> {
        let mut by_root: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for i in 0..self.names.len() {
            if self.names[i].1 {
                let r = self.parent.find(i);
                by_root.entry(r).or_default().push(self.names[i].0.clone());
            }
        }
        let mut out: Vec<Vec<String>> = by_root.into_values().collect();
        for g in &mut out {
            g.sort();
        }
        out.sort();
        out
    }

    /// The drivers of each set that has more than one, sorted.
    fn driver_groups(&mut self) -> Vec<Vec<String>> {
        let mut by_root: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        for i in 0..self.names.len() {
            if self.names[i].2 {
                let r = self.parent.find(i);
                by_root.entry(r).or_default().push(self.names[i].0.clone());
            }
        }
        let mut out: Vec<Vec<String>> = by_root.into_values().filter(|g| g.len() > 1).collect();
        for g in &mut out {
            g.sort();
        }
        out.sort();
        out
    }
}

/// The instance tree of a [`WordIr`] below one top, as a [`HierSource`]. An instance of a
/// library module, or of a module that does not exist, is a leaf.
pub struct WordHier<'a> {
    ir: &'a WordIr,
    top: WModuleId,
}

impl WordIr {
    /// The instance tree below `top`.
    #[must_use]
    pub fn hier(&self, top: WModuleId) -> WordHier<'_> {
        WordHier { ir: self, top }
    }
}

impl HierSource for WordHier<'_> {
    type Module = WModuleId;

    fn tops(&self) -> Vec<WModuleId> {
        vec![self.top]
    }

    fn instances(&self, m: WModuleId) -> Vec<(&str, Option<WModuleId>)> {
        let ir = self.ir;
        ir.ops_of(m)
            .into_iter()
            .filter(|&op| ir.op_kind(op) == OpKind::Inst)
            .map(|op| {
                let attr = ir.op_attr(op);
                let callee = WModuleId::new(attr[0]);
                let leaf = callee.raw() >= ir.modules_alive.len() || ir.is_library(callee);
                (ir.str(StrId::new(attr[1])), (!leaf).then_some(callee))
            })
            .collect()
    }
}
